//! wppond — headless CLI over the WP Pond engine.
//!
//! Every command here calls the same `wppond_app::ops` the desktop app's
//! buttons call, rather than a parallel implementation of its own. That is the
//! point: a switch that works in one works in the other, and a switch can be
//! exercised without a window.

use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand};
use wppond_app::dto::CreateSiteOpts;
use wppond_app::{ops, AppState, InstanceLock};
use wppond_store::{repo, Site};

#[derive(Parser)]
#[command(
    name = "wppond",
    version,
    about = "WP Pond — local WordPress development (headless)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print resolved paths and effective config.
    Info,
    /// List sites recorded in the metadata store.
    List,
    /// Create a new WordPress site (downloads runtimes, provisions WP).
    Create {
        /// Site slug / name (becomes <name>.local)
        name: String,
        #[arg(long)]
        php: Option<String>,
        /// WordPress version, or "latest"
        #[arg(long, default_value = "latest")]
        wp: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value = "admin")]
        admin_user: String,
        #[arg(long, default_value = "password")]
        admin_pass: String,
        #[arg(long, default_value = "admin@example.local")]
        admin_email: String,
    },
    /// Start a site's services.
    Start { name: String },
    /// Stop a site's services.
    Stop { name: String },
    /// Delete a site.
    Delete { name: String },
    /// Change a site's PHP version.
    Php { name: String, version: String },
    /// Change a site's WordPress version.
    Wp { name: String, version: String },
    /// Change a site's database engine and version.
    Db {
        name: String,
        /// mariadb or mysql
        engine: String,
        version: String,
    },
    /// Change a site's web server (nginx or apache).
    Server { name: String, server: String },
    /// Install Adminer into a site's webroot and print its URL.
    Adminer { name: String },
    /// Move a site to a different domain (e.g. my-blog.test).
    Domain { name: String, domain: String },
    /// Turn HTTPS on or off for a site.
    Https {
        name: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Report why a site is or is not reachable.
    Access { name: String },
    /// Put the hosts entry and front proxy in place (needs elevation).
    FixAccess { name: String },
    /// Print a single-use wp-admin login URL.
    Login {
        name: String,
        /// Which administrator; the first one by default.
        user: Option<String>,
    },
    /// List saved blueprints, or save one.
    Blueprints {
        /// Save a blueprint with this name instead of listing.
        #[arg(long)]
        save: Option<String>,
        #[arg(long)]
        php: Option<String>,
        #[arg(long)]
        wp: Option<String>,
    },
    /// Write a site's files and database to a zip.
    Export { name: String, dest: String },
    /// Create a site from an exported zip.
    Import { zip: String, name: String },
    /// Report data left behind by earlier deletions, and optionally remove it.
    Prune {
        /// Actually delete. Without it, nothing is removed.
        #[arg(long)]
        yes: bool,
    },
    /// List the versions that can be installed.
    Versions {
        /// php, wp, mariadb, mysql
        #[arg(value_parser = ["php", "wp", "mariadb", "mysql"])]
        what: String,
        /// How many to show, newest first.
        #[arg(long, default_value = "20")]
        limit: usize,
    },
}

impl Cmd {
    /// Whether this command changes anything — a site, its services, or files.
    fn mutates(&self) -> bool {
        match self {
            // Reading only: safe alongside a running app.
            Cmd::Info | Cmd::List | Cmd::Access { .. } | Cmd::Versions { .. } => false,
            // Listing reads; saving writes one row and touches no service.
            Cmd::Blueprints { save, .. } => save.is_some(),
            Cmd::Prune { yes } => *yes,
            _ => true,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let state = AppState::init()?;
    let _guard = wppond_core::logging::init(&state.paths.log_dir()).ok();

    // Downloads are the slow part of most commands; say so rather than sitting
    // silent for a minute. Progress goes to stderr so stdout stays parseable,
    // and rewrites one line rather than scrolling.
    state.on_progress(|event| {
        use std::io::Write as _;
        let mut err = std::io::stderr();
        let what = if event.label.is_empty() {
            event.action.clone()
        } else {
            format!("{} {}", event.action, event.label)
        };
        if event.done {
            let _ = writeln!(err, "\r{:<62}", format!("  {what}"));
        } else {
            let shown = match event.percent {
                Some(p) => format!("  {what} {p}%"),
                None => format!("  {what}…"),
            };
            let _ = write!(err, "\r{shown:<62}");
            let _ = err.flush();
        }
    });

    // Anything that starts, stops or changes a site must be the only thing
    // doing so: the app and this command both drive the front proxy and
    // supervise the same services, and whichever acts second takes the ports
    // from the first. Reading is always allowed.
    let _lock = if cli.cmd.mutates() {
        match InstanceLock::acquire(&state.paths) {
            Ok(lock) => Some(lock),
            Err(e) => {
                state.supervisor.detach_all().await;
                return Err(anyhow!("{e}"));
            }
        }
    } else {
        None
    };

    let result = run(&state, cli.cmd).await;

    // Whatever this command started has to outlive it: a headless `start` that
    // stopped the site again the moment the process exited would be useless.
    // The GUI wants the opposite, which is why kill-on-drop is the default.
    state.supervisor.detach_all().await;
    state.router.detach().await;

    // Exit here instead of returning. On Windows tokio reads a child's pipes on
    // blocking-pool threads, and dropping the runtime waits for those threads —
    // which sit in ReadFile for as long as the detached services live. Returning
    // from main therefore never ended the process after a `create` or `start`.
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: {e:?}");
            1
        }
    };
    drop(_lock);
    drop(_guard);
    std::process::exit(code)
}

async fn run(state: &AppState, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Info => {
            println!("data dir    : {}", state.paths.data_dir().display());
            println!("config file : {}", state.paths.global_config().display());
            println!("database    : {}", state.paths.db_path().display());
            println!("default php : {}", state.config.default_php);
            println!("default db  : {}", state.config.default_mariadb);
            println!("router mode : {:?}", state.config.router_mode);
        }
        Cmd::List => {
            let sites = ops::list_sites(state)?;
            if sites.is_empty() {
                println!("(no sites yet)");
            }
            for s in sites {
                println!(
                    "{:<16} {:<22} {:<8} php {:<8} {} {:<9} {:<6} wp {}",
                    s.name,
                    s.domain,
                    s.status,
                    s.php_version,
                    if s.db_engine == "mysql" {
                        "mysql"
                    } else {
                        "mariadb"
                    },
                    s.db_version,
                    s.web_server,
                    s.wp_version
                );
            }
        }
        Cmd::Create {
            name,
            php,
            wp,
            title,
            admin_user,
            admin_pass,
            admin_email,
        } => {
            let opts = CreateSiteOpts {
                title: title.unwrap_or_else(|| name.clone()),
                name,
                domain: None,
                php_version: php,
                wp_version: Some(wp),
                admin_user,
                admin_password: admin_pass,
                admin_email,
            };
            let site = ops::create_site(state, &opts).await?;
            println!("created {} at {}", site.name, site.url);
            report_warnings(&site.warnings);
        }
        Cmd::Start { name } => {
            let site = ops::start_site(state, id_of(state, &name)?).await?;
            println!("{} is {} at {}", site.name, site.status, site.url);
            report_warnings(&site.warnings);
        }
        Cmd::Stop { name } => {
            let site = ops::stop_site(state, id_of(state, &name)?).await?;
            println!("{} is {}", site.name, site.status);
        }
        Cmd::Delete { name } => {
            let warnings = ops::delete_site(state, id_of(state, &name)?).await?;
            println!("deleted {name}");
            // The site is gone either way; these are about the sites that remain.
            report_warnings(&warnings);
        }
        Cmd::Php { name, version } => {
            let site = ops::change_php_version(state, id_of(state, &name)?, &version).await?;
            println!("{} now runs PHP {}", site.name, site.php_version);
        }
        Cmd::Wp { name, version } => {
            let site = ops::change_wp_version(state, id_of(state, &name)?, &version).await?;
            println!("{} now runs WordPress {}", site.name, site.wp_version);
        }
        Cmd::Db {
            name,
            engine,
            version,
        } => {
            let site = ops::change_database(state, id_of(state, &name)?, &engine, &version).await?;
            println!(
                "{} now runs {} {}",
                site.name, site.db_engine, site.db_version
            );
            report_warnings(&site.warnings);
        }
        Cmd::Server { name, server } => {
            let site = ops::change_web_server(state, id_of(state, &name)?, &server).await?;
            println!("{} is now served by {}", site.name, site.web_server);
            report_warnings(&site.warnings);
        }
        Cmd::Adminer { name } => {
            let url = ops::enable_adminer(state, id_of(state, &name)?).await?;
            println!("{url}");
        }
        Cmd::Domain { name, domain } => {
            let site = ops::change_domain(state, id_of(state, &name)?, &domain).await?;
            println!("{} is now at {}", site.name, site.url);
            report_warnings(&site.warnings);
        }
        Cmd::Https { name, state: on } => {
            let site = ops::set_site_https(state, id_of(state, &name)?, on == "on").await?;
            println!("{} is now at {}", site.name, site.url);
            report_warnings(&site.warnings);
        }
        Cmd::Access { name } => {
            let a = ops::site_access(state, id_of(state, &name)?).await?;
            println!("domain        : {}", a.domain);
            println!("started       : {}", yes(a.running));
            println!("hosts entry   : {}", yes(a.hosts_entry));
            println!("resolves      : {}", yes(a.resolves));
            println!("front proxy   : {}", yes(a.router_up));
            println!("site backend  : {}", yes(a.backend_up));
            println!("reachable     : {}", yes(a.ok));
            report_warnings(&a.messages);
        }
        Cmd::FixAccess { name } => {
            let a = ops::fix_site_access(state, id_of(state, &name)?).await?;
            println!("reachable     : {}", yes(a.ok));
            report_warnings(&a.messages);
        }
        Cmd::Login { name, user } => {
            let url = ops::wp_admin_login(state, id_of(state, &name)?, user.as_deref()).await?;
            println!("{url}");
        }
        Cmd::Blueprints { save, php, wp } => match save {
            Some(name) => {
                let php = php.ok_or_else(|| anyhow!("--php is required when saving"))?;
                let wp = wp.unwrap_or_else(|| "latest".into());
                let id = ops::create_blueprint(state, &name, &php, &wp)?;
                println!("saved blueprint {name} (id {id}): PHP {php}, WordPress {wp}");
            }
            None => {
                let list = ops::list_blueprints(state)?;
                if list.is_empty() {
                    println!("(no blueprints yet)");
                }
                for b in list {
                    println!(
                        "{:<28} PHP {:<10} WordPress {}",
                        b.name, b.php_version, b.wp_version
                    );
                }
            }
        },
        Cmd::Export { name, dest } => {
            let path = ops::export_site(state, id_of(state, &name)?, dest.into())?;
            println!("exported to {}", path.display());
        }
        Cmd::Import { zip, name } => {
            let site = ops::import_site(state, zip.into(), &name).await?;
            println!("imported {} at {}", site.name, site.url);
            report_warnings(&site.warnings);
        }
        Cmd::Prune { yes } => {
            let orphans = if yes {
                ops::prune_orphaned_data(state)?
            } else {
                ops::orphaned_data(state)?
            };
            if orphans.is_empty() {
                println!("nothing left behind");
            }
            let mut total = 0u64;
            for o in &orphans {
                total += o.bytes;
                println!(
                    "{} {:>8}  {}",
                    if yes { "removed" } else { "orphaned" },
                    human(o.bytes),
                    o.path
                );
            }
            if !orphans.is_empty() {
                println!(
                    "{} {} in {} item{}",
                    if yes { "reclaimed" } else { "reclaimable:" },
                    human(total),
                    orphans.len(),
                    if orphans.len() == 1 { "" } else { "s" }
                );
                if !yes {
                    println!("re-run with --yes to delete");
                }
            }
        }
        Cmd::Versions { what, limit } => {
            let list = match what.as_str() {
                "php" => ops::list_php_versions(state).await?,
                "wp" => ops::list_wp_versions(state).await?,
                engine => ops::list_db_versions(state, engine).await?,
            };
            println!("{} versions; newest first:", list.len());
            for v in list.iter().take(limit) {
                println!("  {v}");
            }
        }
    }
    Ok(())
}

/// Sizes for a person, not for a machine.
fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "NO"
    }
}

fn report_warnings(warnings: &[String]) {
    for w in warnings {
        eprintln!("warning: {w}");
    }
}

/// Look a site up by name, so commands take a name rather than a row id.
fn id_of(state: &AppState, name: &str) -> Result<i64> {
    let sites: Vec<Site> = repo::sites::list_sites(&state.db)?;
    sites
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.id)
        .ok_or_else(|| anyhow!("no site named '{name}' — `wppond list` shows what exists"))
}
