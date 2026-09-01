//! wppond — headless CLI over the WP Pond core libraries.

use anyhow::Result;
use clap::{Parser, Subcommand};
use wppond_core::{GlobalConfig, Paths};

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
        /// PHP version (e.g. 8.5.5, 8.4.20)
        #[arg(long, default_value = "8.5.5")]
        php: String,
        /// WordPress version (e.g. 6.8, 5.0, latest)
        #[arg(long, default_value = "latest")]
        wp: String,
        /// Site title
        #[arg(long, default_value = "My Site")]
        title: String,
        /// Admin username
        #[arg(long, default_value = "admin")]
        admin_user: String,
        /// Admin password
        #[arg(long, default_value = "password")]
        admin_pass: String,
        /// Admin email
        #[arg(long, default_value = "admin@example.local")]
        admin_email: String,
    },
    /// Delete a site record by name.
    Delete { name: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = Paths::discover()?;
    paths.ensure_all()?;
    let cfg = GlobalConfig::load(&paths.global_config())?;

    match cli.cmd {
        Cmd::Info => {
            println!("data dir    : {}", paths.data_dir().display());
            println!("config file : {}", paths.global_config().display());
            println!("database    : {}", paths.db_path().display());
            println!("default php : {}", cfg.default_php);
            println!("default db  : {}", cfg.default_mariadb);
            println!("router mode : {:?}", cfg.router_mode);
        }
        Cmd::List => {
            let db = wppond_store::Db::open(&paths.db_path())?;
            let sites = wppond_store::repo::sites::list_sites(&db)?;
            if sites.is_empty() {
                println!("(no sites yet)");
            }
            for s in sites {
                println!("{:<20} {:<26} {}", s.name, s.domain, s.status.as_str());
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
            cmd_create(
                &paths,
                &cfg,
                &name,
                &php,
                &wp,
                &title,
                &admin_user,
                &admin_pass,
                &admin_email,
            )
            .await?;
        }
        Cmd::Delete { name } => {
            let db = wppond_store::Db::open(&paths.db_path())?;
            let sites = wppond_store::repo::sites::list_sites(&db)?;
            let site = sites
                .into_iter()
                .find(|s| s.name == name)
                .ok_or_else(|| anyhow::anyhow!("site '{name}' not found"))?;
            wppond_store::repo::sites::delete_site(&db, site.id)?;
            println!("deleted site '{name}'");
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // mirrors the CLI's create flags one-for-one
async fn cmd_create(
    paths: &Paths,
    cfg: &GlobalConfig,
    name: &str,
    php: &str,
    wp: &str,
    title: &str,
    admin_user: &str,
    admin_pass: &str,
    admin_email: &str,
) -> Result<()> {
    use wppond_runtime::{normalize_php_version, Platform, RuntimeManager, Tool};
    use wppond_services::{Binaries, SiteRuntime, SiteSpec};
    use wppond_store::{repo, NewSite};
    use wppond_supervisor::Supervisor;
    use wppond_tls::{Ca, TlsPaths};

    // Normalize short versions like "5.6" → "5.6.40", "7.4" → "7.4.33".
    let php = normalize_php_version(php);

    let db = wppond_store::Db::open(&paths.db_path())?;

    // Reject duplicates by domain
    let domain = format!("{name}.local");
    if repo::sites::get_site_by_domain(&db, &domain)?.is_some() {
        anyhow::bail!(
            "domain '{domain}' already exists — delete it first with: wppond delete {name}"
        );
    }

    let (http, https) = repo::ports::allocate_ports(&db, cfg.http_port_base, cfg.https_port_base)
        .map_err(|_| anyhow::anyhow!("no free port available"))?;

    let new = NewSite {
        name: name.to_string(),
        domain: domain.clone(),
        path: paths.site_dir(name).to_string_lossy().into_owned(),
        php_version: php.to_string(),
        web_server: "nginx".into(),
        db_engine: "mariadb".into(),
        db_version: cfg.default_mariadb.clone(),
        db_name: name.to_string(),
        http_port: http,
        https_port: https,
        // Plain HTTP, like the app: nothing has to be trusted first. The
        // certificate is still issued, so HTTPS can be turned on later.
        https: false,
    };
    let site = repo::sites::create_site(&db, &new)?;
    println!("  site record created (id={})", site.id);

    // TLS cert
    let tls_paths = TlsPaths::new(paths.ca_dir());
    let ca = Ca::ensure_ca(&tls_paths)?;
    ca.issue_leaf(&tls_paths, &domain)?;
    println!("  TLS cert issued for {domain}");

    // Download runtimes
    let runtime = RuntimeManager::new(paths.data_dir().to_path_buf())?;
    let platform = Platform::current();

    println!("  PHP {php}…");
    runtime.ensure(Tool::Php, php, platform, |dl, tot| {
        if let Some(t) = tot {
            eprint!("\r    {:.1} / {:.1} MB", dl as f64 / 1e6, t as f64 / 1e6);
        }
    })?;
    eprintln!();
    println!("  MariaDB {}…", cfg.default_mariadb);
    runtime.ensure(Tool::MariaDb, &cfg.default_mariadb, platform, |dl, tot| {
        if let Some(t) = tot {
            eprint!("\r    {:.1} / {:.1} MB", dl as f64 / 1e6, t as f64 / 1e6);
        }
    })?;
    eprintln!();
    println!("  nginx {}…", cfg.default_nginx);
    runtime.ensure(Tool::Nginx, &cfg.default_nginx, platform, |dl, tot| {
        if let Some(t) = tot {
            eprint!("\r    {:.1} / {:.1} MB", dl as f64 / 1e6, t as f64 / 1e6);
        }
    })?;
    eprintln!();
    println!("  WP-CLI…");
    let wp_phar = runtime.ensure(Tool::WpCli, "2.12.0", platform, |dl, tot| {
        if let Some(t) = tot {
            eprint!("\r    {:.1} / {:.1} MB", dl as f64 / 1e6, t as f64 / 1e6);
        }
    })?;
    eprintln!();

    // Pre-download the WordPress archive into WP-CLI's local cache using our own
    // downloader (no PHP curl timeout). WP-CLI then finds the cached file and uses
    // it without making any network call during the provision step.
    let wp_cli_cache = std::env::var("WP_CLI_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            home.join(".wp-cli").join("cache")
        });
    let wp_core_cache = wp_cli_cache.join("core");
    std::fs::create_dir_all(&wp_core_cache)
        .map_err(|e| anyhow::anyhow!("create wp-cli cache dir: {e}"))?;
    // WP-CLI picks .zip when ZipArchive is available (PHP 8.x) and falls back to
    // .tar.gz when it isn't (PHP 5.6). Pre-cache both so WP-CLI never hits the
    // network regardless of PHP version.
    let mut wp_already_cached = true;
    for (ext, url_suffix) in &[("zip", ".zip"), ("tar.gz", ".tar.gz")] {
        let f = wp_core_cache.join(format!("wordpress-{wp}-en_US.{ext}"));
        if !f.exists() {
            wp_already_cached = false;
            println!("  WordPress {wp} ({ext}) (downloading)…");
            let url = format!("https://wordpress.org/wordpress-{wp}{url_suffix}");
            wppond_runtime::download::download_to(&url, &f, |dl, tot| {
                if let Some(t) = tot {
                    eprint!("\r    {:.1} / {:.1} MB", dl as f64 / 1e6, t as f64 / 1e6);
                }
            })
            .map_err(|e| anyhow::anyhow!("WordPress download failed: {e}"))?;
            eprintln!();
        }
    }
    if wp_already_cached {
        println!("  WordPress {wp} (cached)");
    }

    // Start services
    let mariadb_base = paths.mariadb_dir(&cfg.default_mariadb);
    // PHP 5.6/7.x on Linux is a package bundle: its binary sits inside the
    // install prefix and it must run against its own libraries.
    let php_layout = wppond_runtime::debbundle::php_layout(&paths.php_dir(php), php);
    let mut bins = Binaries::resolve(
        &paths.php_dir(php),
        &mariadb_base,
        "mariadb",
        &paths.nginx_dir(&cfg.default_nginx),
    );
    bins.php_cgi = php_layout.bin.clone();
    bins.php_lib_path = php_layout.lib_path.clone();
    bins.php_fcgi = php_layout.fcgi.clone();
    let spec = SiteSpec {
        slug: name.to_string(),
        domain: domain.clone(),
        site_root: paths.site_dir(name),
        php_version: php.to_string(),
        // The headless path always creates MariaDB sites; the engine is chosen
        // per site in the app.
        db_engine: "mariadb".into(),
        db_version: cfg.default_mariadb.clone(),
        db_name: name.to_string(),
        db_user: "wp".into(),
        db_pass: "wp".into(),
        http_port: http,
        mariadb_port: http.wrapping_add(2000),
        php_port: http.wrapping_add(1000),
        php_ext_dir: php_layout.ext_dir.clone(),
        php_fastcgi: php_layout.fcgi.is_some(),
        // The headless path always creates nginx sites; the web-server choice
        // is made per site in the app.
        web_server: "nginx".into(),
        https: false,
    };
    let supervisor = Supervisor::new();
    println!("  starting services…");
    SiteRuntime::new(spec.clone())
        .start(&supervisor, &bins)
        .await
        .map_err(|e| anyhow::anyhow!("services failed to start: {e}"))?;
    println!("  services running");

    // Normalize WP version — "latest" queries api.wordpress.org (may be blocked);
    // a specific version downloads directly from wordpress.org/wordpress-X.Y.Z.zip.
    let wp = wppond_provision::normalize_wp_version(wp);

    // Provision WordPress
    println!("  provisioning WordPress {wp}…");
    let prov = wppond_provision::Provisioner::new(
        php_layout.bin.clone(),
        wp_phar,
        paths.downloads_dir(),
        mariadb_base.join("bin"),
    )
    .with_php_lib_path(php_layout.lib_path.clone())
    .with_legacy_support(
        php,
        wppond_provision::legacy::cached_core(&wp_core_cache, wp),
    )
    .with_php_ini(
        php_layout
            .ext_dir
            .as_ref()
            .map(|_| paths.site_conf(name).join("php").join("php.ini")),
    );
    prov.create_site(&wppond_provision::SiteSpec {
        slug: name.to_string(),
        url: format!("http://{domain}"),
        site_path: paths.site_app(name),
        wp_version: wp.to_string(),
        locale: None,
        db_name: name.to_string(),
        db_user: "wp".into(),
        db_pass: "wp".into(),
        db_host: format!("127.0.0.1:{}", spec.mariadb_port),
        db_prefix: "wp_".into(),
        admin_user: admin_user.to_string(),
        admin_password: admin_pass.to_string(),
        admin_email: admin_email.to_string(),
        title: title.to_string(),
    })
    .await
    .map_err(|e| anyhow::anyhow!("WordPress provisioning failed: {e}"))?;

    println!();
    println!("  site URL  : http://{domain}");
    println!("  admin URL : http://{domain}/wp-admin");
    println!("  login     : {admin_user} / {admin_pass}");
    Ok(())
}
