//! Per-site service configuration and lifecycle: render config, provision, and
//! drive MariaDB → php-cgi → nginx. PHP runs as `php.exe` in FastCGI mode (-b)
//! (no php-fpm on Windows). Config generation is implemented; lifecycle
//! orchestration lands with the supervisor (Phase 1). See plan §5.
#![allow(dead_code, unused_variables)]

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    MariaDb,
    PhpCgi,
    Nginx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Stopped,
    Starting,
    Running,
    Unhealthy,
    Failed,
}

#[derive(Debug, Clone)]
pub struct SiteSpec {
    pub slug: String,
    pub domain: String,
    pub site_root: PathBuf,
    pub php_version: String,
    /// `mariadb` or `mysql`.
    pub db_engine: String,
    pub db_version: String,
    pub db_name: String,
    pub db_user: String,
    pub db_pass: String,
    /// Per-site backend port the front router proxies to.
    pub http_port: u16,
    pub mariadb_port: u16,
    pub php_port: u16,
    /// Where this site's own Mailpit accepts mail, and where its inbox is read.
    ///
    /// Per site, not shared: two sites capturing into one inbox means neither
    /// developer can tell whose mail they are looking at, and stopping the
    /// catcher for one site would silently stop it for every other.
    pub mailpit_smtp_port: u16,
    pub mailpit_ui_port: u16,
    /// Extension directory for a package-based PHP (5.6/7.x on Linux), whose
    /// extensions are loadable `.so` files rather than compiled in.
    pub php_ext_dir: Option<PathBuf>,
    /// Serve over FastCGI rather than proxying to PHP's built-in web server,
    /// which does not exist before PHP 5.4.
    pub php_fastcgi: bool,
    /// Which web server serves this site: `nginx` or `apache`.
    pub web_server: String,
    /// Served over HTTPS. Decides the forwarded scheme the site is told about,
    /// which is what WordPress builds its URLs from.
    pub https: bool,
}

/// Whether a site's `db_engine` value selects Oracle MySQL.
///
/// MariaDB is the default and the fallback: an unrecognised value should serve
/// the site, not fail it.
pub fn is_mysql(db_engine: &str) -> bool {
    db_engine.eq_ignore_ascii_case("mysql")
}

/// Whether a site's `web_server` value selects Apache.
pub fn is_apache(web_server: &str) -> bool {
    web_server.eq_ignore_ascii_case("apache") || web_server.eq_ignore_ascii_case("httpd")
}

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("provisioning failed for {0:?}: {1}")]
    Provision(ServiceKind, String),
    #[error("{0:?} did not become healthy")]
    HealthTimeout(ServiceKind),
    #[error("{0}")]
    Other(String),
}

/// One bundled service (MariaDB, php-cgi, or nginx) for a single site.
#[async_trait::async_trait]
pub trait Service: Send + Sync {
    fn kind(&self) -> ServiceKind;
    fn render_config(&self) -> Result<(), ServiceError>;
    async fn provision(&self) -> Result<(), ServiceError>;
    async fn health_check(&self) -> Result<(), ServiceError>;
}

/// The three-service runtime for a single site.
/// Every service a site can be running, as the id suffix and pid-file stem
/// `build_service_specs` gives it.
///
/// One list, used by both sides. `stop` used to carry a second table of its own
/// with Mailpit missing from it, so stopping a site left its mail catcher
/// running and still reported success: on Windows the open `mailpit.db` then
/// made `delete_site` fail, and on any platform the orphan kept the UI port
/// that `allocate_ports` hands to the next new site.
const SITE_SERVICES: &[(&str, &str)] = &[
    ("nginx", "nginx"),
    ("apache", "apache"),
    ("php-cgi", "php"),
    ("mariadb", "mariadb"),
    ("mailpit", "mailpit"),
];

pub struct SiteRuntime {
    pub spec: SiteSpec,
}

impl SiteRuntime {
    pub fn new(spec: SiteSpec) -> Self {
        Self { spec }
    }

    /// Write all per-site config files under `<site_root>/conf` and `<site_root>/app`.
    pub fn render_all_config(&self, bins: &Binaries) -> Result<(), ServiceError> {
        let conf = self.spec.site_root.join("conf");
        let app = self.spec.site_root.join("app");
        std::fs::create_dir_all(conf.join("nginx"))?;
        std::fs::create_dir_all(conf.join("php"))?;
        std::fs::create_dir_all(conf.join("mariadb"))?;
        std::fs::create_dir_all(&app)?;
        // nginx opens its access/error log files on start; the dir must exist first.
        std::fs::create_dir_all(self.spec.site_root.join("logs"))?;
        // nginx (run with `-p <site_root>`) creates its default temp dirs as
        // `<site_root>/temp/<client_body|proxy|fastcgi|...>_temp`. Windows
        // CreateDirectory() only makes the leaf, so the `temp/` parent must exist
        // first or nginx aborts with "CreateDirectory ... failed (3)".
        std::fs::create_dir_all(self.spec.site_root.join("temp"))?;
        // Where each service records its pid, so a later run can reap it.
        std::fs::create_dir_all(self.spec.site_root.join("run"))?;
        std::fs::write(
            conf.join("nginx").join("site.conf"),
            config::render_nginx_site(&self.spec),
        )?;
        // Both are written whichever is selected, so switching servers does not
        // depend on a stale file having been regenerated first.
        if let Some(ap) = &bins.apache {
            std::fs::create_dir_all(conf.join("apache"))?;
            std::fs::write(
                conf.join("apache").join("httpd.conf"),
                config::render_apache_site(&self.spec, ap),
            )?;
        }
        let php_install_dir = bins.php_cgi.parent();
        std::fs::write(
            conf.join("php").join("php.ini"),
            config::render_php_ini(&self.spec, php_install_dir, bins.mailpit.as_deref()),
        )?;
        std::fs::write(
            conf.join("php").join("xdebug.ini"),
            config::render_xdebug_ini(false),
        )?;
        std::fs::write(
            conf.join("mariadb").join("my.cnf"),
            config::render_my_cnf(&self.spec),
        )?;
        // WordPress URL-routing script for PHP's built-in server.
        std::fs::write(
            app.join("router.php"),
            config::render_wp_router(self.spec.https),
        )?;
        Ok(())
    }

    /// Whether the MariaDB data directory still needs `mariadb-install-db`.
    pub fn needs_datadir_init(&self) -> bool {
        !self.spec.site_root.join("db").join("mysql").exists()
    }

    /// Render config, then start MariaDB → php-cgi → nginx via the supervisor,
    /// health-gated in order. Requires the bundled binaries to be installed.
    pub async fn start(
        &self,
        sup: &wppond_supervisor::Supervisor,
        bins: &Binaries,
    ) -> Result<(), ServiceError> {
        self.render_all_config(bins)?;
        if self.needs_datadir_init() {
            self.init_datadir(bins).await?;
        }
        for spec in build_service_specs(&self.spec, bins) {
            sup.start(spec)
                .await
                .map_err(|e| ServiceError::Other(e.to_string()))?;
        }
        // After MariaDB is running, create the site DB and WordPress user.
        self.provision_database(bins).await?;
        Ok(())
    }

    /// Bootstrap a fresh data directory for whichever engine the site uses.
    ///
    /// MariaDB has a dedicated program for this; MySQL does it with the server
    /// itself. Both are given the config the server will later run with, so the
    /// directory is initialised for the same port, socket and settings.
    async fn init_datadir(&self, bins: &Binaries) -> Result<(), ServiceError> {
        let datadir = self.spec.site_root.join("db");
        // Remove any partial state from a previous failed init attempt.
        if datadir.exists() {
            std::fs::remove_dir_all(&datadir)?;
        }
        std::fs::create_dir_all(&datadir)?;
        let conf = self
            .spec
            .site_root
            .join("conf")
            .join("mariadb")
            .join("my.cnf");

        let mut cmd = tokio::process::Command::new(&bins.db_install);
        if is_mysql(&self.spec.db_engine) {
            // `--initialize-insecure` creates root@localhost with no password,
            // reachable over the socket, which is how provisioning connects.
            cmd.arg(format!("--defaults-file={}", fwd(&conf)));
            if let Some(basedir) = bins.db_server.parent().and_then(|p| p.parent()) {
                cmd.arg(format!("--basedir={}", fwd(basedir)));
            }
            cmd.arg("--initialize-insecure");
        } else {
            // The bundled MariaDB 11.8 Windows `mariadb-install-db.exe` accepts
            // ONLY `--datadir` — it rejects `--no-defaults` and
            // `--auth-root-authentication-method` (verified live: "unknown
            // option"). basedir is auto-detected there from the exe location.
            cmd.arg(format!("--datadir={}", fwd(&datadir)));
            #[cfg(not(windows))]
            if let Some(basedir) = bins.db_install.parent().and_then(|p| p.parent()) {
                // The Linux script lives in scripts/, not next to the server, so
                // it cannot infer the install root and must be told.
                cmd.arg(format!("--basedir={}", fwd(basedir)));
                cmd.arg("--auth-root-authentication-method=normal");
            }
        }
        if let Some(libs) = &bins.db_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd
            .output()
            .await
            .map_err(|e| ServiceError::Other(format!("database init: {e}")))?;
        if !out.status.success() {
            return Err(ServiceError::Other(format!(
                "initialising the {} data directory failed: {}{}",
                self.spec.db_engine,
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim(),
            )));
        }
        Ok(())
    }

    /// Connect to the running server and create the site database + user.
    ///
    /// MariaDB is reached over TCP as root, which its installer authorises from
    /// 127.0.0.1. MySQL's installer authorises root only for `localhost`, and a
    /// TCP connection from 127.0.0.1 does not match that, so it is reached over
    /// its unix socket instead.
    async fn provision_database(&self, bins: &Binaries) -> Result<(), ServiceError> {
        let mysql = is_mysql(&self.spec.db_engine);
        // MySQL 8.4 no longer enables mysql_native_password by default, and the
        // mysqlnd in PHP 5.6/7.x cannot speak caching_sha2_password at all, so
        // the site user is created with the plugin every PHP can authenticate
        // against. MariaDB has no such distinction.
        let auth = if mysql {
            " IDENTIFIED WITH mysql_native_password BY 'PASS'".replace("PASS", &self.spec.db_pass)
        } else {
            format!(" IDENTIFIED BY '{}'", self.spec.db_pass)
        };
        let sql = format!(
            "CREATE DATABASE IF NOT EXISTS `{db}` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;\
             CREATE USER IF NOT EXISTS '{user}'@'%'{auth};\
             GRANT ALL PRIVILEGES ON `{db}`.* TO '{user}'@'%';\
             FLUSH PRIVILEGES;",
            db = self.spec.db_name,
            user = self.spec.db_user,
        );
        self.run_db_client(bins, &["--user=root".to_string()], Some(&sql))
            .await
            .map_err(|e| ServiceError::Other(format!("database provisioning failed: {e}")))?;
        Ok(())
    }

    /// Run the bundled client against this site's server, optionally with SQL.
    ///
    /// `stdin_sql` is passed through stdin rather than `--execute` when it is a
    /// script: a dump is far larger than a command line can carry.
    pub async fn run_db_client(
        &self,
        bins: &Binaries,
        extra: &[String],
        sql: Option<&str>,
    ) -> Result<String, String> {
        let mut cmd = tokio::process::Command::new(&bins.db_client);
        self.db_connect_args(&mut cmd);
        cmd.args(extra);
        if let Some(text) = sql {
            cmd.arg("--execute").arg(text);
        }
        if let Some(libs) = &bins.db_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().await.map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    /// Write every database in this site's schema to `dest` as SQL.
    ///
    /// This is how a site moves between engines: MariaDB and MySQL data
    /// directories are not interchangeable, so the only safe path between them
    /// is the one their own tools agree on.
    pub async fn dump_database(
        &self,
        bins: &Binaries,
        dest: &std::path::Path,
    ) -> Result<(), ServiceError> {
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::File::create(dest)?;
        let mut cmd = tokio::process::Command::new(&bins.db_dump);
        self.db_connect_args(&mut cmd);
        cmd.args([
            "--user=root".to_string(),
            // Without this a restore into a schema that already has tables
            // fails halfway; with it the dump is self-contained.
            "--add-drop-table".to_string(),
            // A consistent snapshot without locking the site out meanwhile.
            "--single-transaction".to_string(),
            "--databases".to_string(),
            self.spec.db_name.clone(),
        ])
        .stdout(std::process::Stdio::from(file))
        .stderr(std::process::Stdio::piped());
        if let Some(libs) = &bins.db_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        // Spawned rather than `output()`: that convenience method *replaces*
        // whatever stdio was configured with pipes of its own, so the dump went
        // into a buffer nobody read and the file stayed empty.
        let (status, stderr) = run_with_stdio(cmd)
            .await
            .map_err(|e| ServiceError::Other(format!("database dump: {e}")))?;
        if !status.success() {
            return Err(ServiceError::Other(format!(
                "dumping {} failed: {}",
                self.spec.db_name,
                stderr.trim()
            )));
        }
        // An empty dump would restore an empty site over a working one.
        if std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0) == 0 {
            return Err(ServiceError::Other(format!(
                "dumping {} produced nothing",
                self.spec.db_name
            )));
        }
        Ok(())
    }

    /// Load an SQL file into the site's database.
    pub async fn restore_database(
        &self,
        bins: &Binaries,
        src: &std::path::Path,
    ) -> Result<(), ServiceError> {
        let file = std::fs::File::open(src)?;
        let mut cmd = tokio::process::Command::new(&bins.db_client);
        self.db_connect_args(&mut cmd);
        cmd.arg("--user=root")
            .stdin(std::process::Stdio::from(file))
            .stderr(std::process::Stdio::piped());
        if let Some(libs) = &bins.db_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        // As with the dump: `output()` would have replaced this stdin with an
        // empty pipe, and the restore would have "succeeded" having read nothing.
        let (status, stderr) = run_with_stdio(cmd)
            .await
            .map_err(|e| ServiceError::Other(format!("database restore: {e}")))?;
        if !status.success() {
            return Err(ServiceError::Other(format!(
                "restoring {} failed: {}",
                self.spec.db_name,
                stderr.trim()
            )));
        }
        Ok(())
    }

    /// How to reach this site's server: MySQL's installer authorises root for
    /// `localhost` only, which a TCP connection from 127.0.0.1 does not match,
    /// so it is reached over its socket; MariaDB authorises 127.0.0.1 directly.
    fn db_connect_args(&self, cmd: &mut tokio::process::Command) {
        if is_mysql(&self.spec.db_engine) {
            cmd.arg("--protocol=SOCKET")
                .arg(format!("--socket={}", fwd(&db_socket(&self.spec))));
        } else {
            cmd.arg("--host=127.0.0.1")
                .arg(format!("--port={}", self.spec.mariadb_port));
        }
    }

    /// Stop the site's services in reverse order.
    ///
    /// The supervisor only knows about processes *this* run started, so the pid
    /// files are swept too: after the app is restarted, that is the only way
    /// "Stop site" can reach services from the previous session instead of
    /// silently leaving them holding the site's ports.
    pub async fn stop(&self, sup: &wppond_supervisor::Supervisor) -> Result<(), ServiceError> {
        for &(id_kind, pid_kind) in SITE_SERVICES {
            let id = wppond_supervisor::ServiceId(format!("site:{}/{}", self.spec.slug, id_kind));
            let _ = sup.stop(&id).await;
            wppond_supervisor::reap_stale(
                &self
                    .spec
                    .site_root
                    .join("run")
                    .join(format!("{pid_kind}.pid")),
            )
            .await;
        }
        Ok(())
    }
}

/// Where a bundled Apache keeps the pieces its config must name. Filled in by
/// the caller from the runtime layout; `None` when Apache is not installed.
#[derive(Debug, Clone)]
pub struct ApacheBins {
    pub bin: PathBuf,
    pub modules_dir: PathBuf,
    pub mime_types: PathBuf,
    /// httpd insists on a `ServerRoot` that exists, even with every other path
    /// in the config absolute.
    pub server_root: PathBuf,
    /// `LD_LIBRARY_PATH`: the bundle runs against its own libraries.
    pub lib_path: Option<String>,
}

/// Resolved paths to the bundled service binaries for a site.
#[derive(Debug, Clone)]
pub struct Binaries {
    /// The database server: `mariadbd` or `mysqld`.
    pub db_server: PathBuf,
    /// The tool that bootstraps a fresh data directory.
    pub db_install: PathBuf,
    /// The command-line client, for provisioning the site's database.
    pub db_client: PathBuf,
    /// The dump tool, used when moving a site between engines.
    pub db_dump: PathBuf,
    /// `LD_LIBRARY_PATH` for a database that ships or needs its own libraries —
    /// MySQL's Linux build links `libaio.so.1`, which current distributions no
    /// longer provide.
    pub db_lib_path: Option<String>,
    pub php_cgi: PathBuf,
    pub nginx: PathBuf,
    /// `LD_LIBRARY_PATH` for a package-based PHP, which runs against the
    /// libraries bundled with it rather than the host's.
    pub php_lib_path: Option<String>,
    /// FastCGI binary, set only for PHP older than 5.4, which has no built-in
    /// web server. When present it is served over FastCGI instead of `php -S`.
    pub php_fcgi: Option<PathBuf>,
    /// The bundled Apache, when this site is set to use it.
    pub apache: Option<ApacheBins>,
    /// The bundled Mailpit, when it has been downloaded. Absent means the site
    /// runs without mail capture rather than failing to start.
    pub mailpit: Option<PathBuf>,
}

impl Binaries {
    /// Resolve the bundled binaries from their runtime install roots, applying
    /// the per-platform layout so callers do not hardcode `.exe`.
    ///
    /// The database programs are looked up by every name they have carried:
    /// MariaDB renamed them in 10.5, and MySQL never used the new names at all.
    pub fn resolve(php_dir: &Path, db_dir: &Path, db_engine: &str, nginx_dir: &Path) -> Self {
        Binaries {
            db_server: db_tool(db_dir, &["mariadbd", "mysqld"]),
            db_install: db_install_path(db_dir, db_engine),
            db_client: db_tool(db_dir, &["mariadb", "mysql"]),
            db_dump: db_tool(db_dir, &["mariadb-dump", "mysqldump"]),
            db_lib_path: None,
            php_cgi: php_dir.join(exe_name("php")),
            nginx: nginx_dir.join(exe_name("nginx")),
            php_lib_path: None,
            php_fcgi: None,
            apache: None,
            mailpit: None,
        }
    }
}

/// Append the platform's executable suffix (`.exe` on Windows, nothing elsewhere).
pub fn exe_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// The first candidate that exists, or the first one named (so a failure
/// message points at the path that was expected).
fn first_existing(candidates: &[PathBuf]) -> PathBuf {
    candidates
        .iter()
        .find(|p| p.exists())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

/// Resolve a database tool by trying each name it is published under.
///
/// MariaDB renamed its binaries in 10.5 (`mysqld` → `mariadbd`, `mysql` →
/// `mariadb`) and only kept compatibility symlinks going forward, so a 10.4
/// bintar has the old names only — and MySQL uses those old names exclusively.
pub fn db_tool(db_dir: &Path, names: &[&str]) -> PathBuf {
    let candidates: Vec<PathBuf> = names
        .iter()
        .flat_map(|n| {
            [
                db_dir.join("bin").join(exe_name(n)),
                db_dir.join("scripts").join(exe_name(n)),
                db_dir.join("scripts").join(n),
            ]
        })
        .collect();
    first_existing(&candidates)
}

/// What bootstraps a fresh data directory.
///
/// MySQL has no separate program: the server does it itself with
/// `--initialize-insecure`. MariaDB ships one, and where it lives moves between
/// distributions — the Windows package puts `mariadb-install-db.exe` in `bin/`,
/// while the Linux bintar ships `scripts/mariadb-install-db`, a shell script
/// that needs an explicit `--basedir` because it does not sit next to the server.
pub fn db_install_path(db_dir: &Path, db_engine: &str) -> PathBuf {
    if is_mysql(db_engine) {
        return db_tool(db_dir, &["mysqld"]);
    }
    if cfg!(windows) {
        first_existing(&[
            db_dir.join("bin").join("mariadb-install-db.exe"),
            db_dir.join("bin").join("mysql_install_db.exe"),
        ])
    } else {
        first_existing(&[
            db_dir.join("scripts").join("mariadb-install-db"),
            db_dir.join("scripts").join("mysql_install_db"),
        ])
    }
}

/// The unix socket the site's database listens on.
///
/// Both engines open one whether or not anything uses it, and both default to a
/// shared path under `/tmp`, so without an explicit per-site socket the second
/// site to start collides with the first. MySQL additionally refuses to start
/// if the path exceeds 107 bytes, which a deeply nested site directory can, so
/// an over-long path falls back to a short one keyed by the site.
pub fn db_socket(spec: &SiteSpec) -> PathBuf {
    let preferred = spec.site_root.join("run").join("db.sock");
    if preferred.as_os_str().len() <= 100 {
        return preferred;
    }
    std::env::temp_dir().join(format!("wppond-{}-{}.sock", spec.slug, spec.mariadb_port))
}

fn default_backoff() -> wppond_supervisor::Backoff {
    use std::time::Duration;
    wppond_supervisor::Backoff {
        initial: Duration::from_millis(500),
        max: Duration::from_secs(10),
        factor: 2.0,
        reset_after: Duration::from_secs(30),
    }
}

/// Build the three supervisor service specs for a site (MariaDB, php-cgi, nginx).
pub fn build_service_specs(
    spec: &SiteSpec,
    bins: &Binaries,
) -> Vec<wppond_supervisor::ServiceSpec> {
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::Duration;
    use wppond_supervisor::{Readiness, RestartPolicy, ServiceId, ServiceSpec};

    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let conf = spec.site_root.join("conf");
    let pid_file = |kind: &str| Some(spec.site_root.join("run").join(format!("{kind}.pid")));
    let on_crash = || RestartPolicy::OnCrash {
        max_retries: 3,
        backoff: default_backoff(),
    };
    let disp = |p: &Path| p.to_string_lossy().replace('\\', "/");

    let mut db_args = vec![
        format!("--defaults-file={}", disp(&conf.join("mariadb/my.cnf"))),
        format!("--datadir={}", disp(&spec.site_root.join("db"))),
    ];
    if is_mysql(&spec.db_engine) {
        // MySQL will not find its error messages and character sets without
        // being told where it was unpacked.
        if let Some(basedir) = bins.db_server.parent().and_then(|p| p.parent()) {
            db_args.push(format!("--basedir={}", disp(basedir)));
        }
    }
    let mariadb = ServiceSpec {
        id: ServiceId(format!("site:{}/mariadb", spec.slug)),
        program: bins.db_server.clone(),
        args: db_args,
        cwd: spec.site_root.clone(),
        env: match &bins.db_lib_path {
            Some(p) => vec![("LD_LIBRARY_PATH".to_string(), p.clone())],
            None => vec![],
        },
        readiness: Readiness::TcpPort {
            host: loopback,
            port: spec.mariadb_port,
            timeout: Duration::from_secs(30),
        },
        restart: on_crash(),
        stop_timeout: Duration::from_secs(10),
        pid_file: pid_file("mariadb"),
    };

    // static-php-cli Windows builds are CLI-only (no -b FastCGI flag).
    // Use PHP's built-in web server mode: `php -S addr:port -t webroot router.php`
    let app_dir = spec.site_root.join("app");
    let router_php = app_dir.join("router.php");
    // PHP before 5.4 has no built-in web server, so it is run as a FastCGI
    // responder and nginx speaks FastCGI to it instead of proxying HTTP.
    let php_args = match &bins.php_fcgi {
        Some(_) => vec![
            "-c".into(),
            disp(&conf.join("php")),
            "-b".into(),
            format!("127.0.0.1:{}", spec.php_port),
        ],
        None => vec![
            // -c must precede the router script: PHP stops parsing its own
            // options at the first positional argument, so anything after
            // router.php is passed to the script and the ini is silently
            // ignored — taking upload limits, memory_limit and timezone with it.
            "-c".into(),
            disp(&conf.join("php")),
            "-S".into(),
            format!("127.0.0.1:{}", spec.php_port),
            "-t".into(),
            disp(&app_dir),
            disp(&router_php),
        ],
    };
    let php = ServiceSpec {
        id: ServiceId(format!("site:{}/php-cgi", spec.slug)),
        program: bins
            .php_fcgi
            .clone()
            .unwrap_or_else(|| bins.php_cgi.clone()),
        args: php_args,
        cwd: spec.site_root.clone(),
        env: {
            let mut e = match &bins.php_lib_path {
                Some(p) => vec![("LD_LIBRARY_PATH".to_string(), p.clone())],
                None => vec![],
            };
            if bins.php_fcgi.is_some() {
                // Without a child count php-cgi serves one request at a time,
                // and PHP_FCGI_MAX_REQUESTS would otherwise retire the worker
                // mid-session after 500 requests.
                e.push(("PHP_FCGI_CHILDREN".to_string(), "4".to_string()));
                e.push(("PHP_FCGI_MAX_REQUESTS".to_string(), "0".to_string()));
            }
            e
        },
        readiness: Readiness::TcpPort {
            host: loopback,
            port: spec.php_port,
            timeout: Duration::from_secs(15),
        },
        restart: on_crash(),
        stop_timeout: Duration::from_secs(5),
        pid_file: pid_file("php"),
    };

    // The web server is whichever one the site is set to. Apache runs in the
    // foreground (-DFOREGROUND) for the same reason nginx gets `daemon off`:
    // a detached master escapes the supervisor's process group.
    let web = match (&bins.apache, is_apache(&spec.web_server)) {
        (Some(ap), true) => ServiceSpec {
            id: ServiceId(format!("site:{}/apache", spec.slug)),
            program: ap.bin.clone(),
            args: vec![
                "-f".into(),
                disp(&conf.join("apache/httpd.conf")),
                "-DFOREGROUND".into(),
            ],
            cwd: spec.site_root.clone(),
            env: match &ap.lib_path {
                Some(p) => vec![("LD_LIBRARY_PATH".to_string(), p.clone())],
                None => vec![],
            },
            readiness: Readiness::TcpPort {
                host: loopback,
                port: spec.http_port,
                timeout: Duration::from_secs(15),
            },
            restart: on_crash(),
            stop_timeout: Duration::from_secs(5),
            pid_file: pid_file("apache"),
        },
        _ => ServiceSpec {
            id: ServiceId(format!("site:{}/nginx", spec.slug)),
            program: bins.nginx.clone(),
            args: vec![
                "-p".into(),
                disp(&spec.site_root),
                "-c".into(),
                disp(&conf.join("nginx/site.conf")),
            ],
            cwd: spec.site_root.clone(),
            env: vec![],
            readiness: Readiness::TcpPort {
                host: loopback,
                port: spec.http_port,
                timeout: Duration::from_secs(15),
            },
            restart: on_crash(),
            stop_timeout: Duration::from_secs(5),
            pid_file: pid_file("nginx"),
        },
    };

    // Mailpit is this site's own, on this site's own ports, with its own store
    // — so one site's inbox is one site's mail, and stopping a site stops only
    // its catcher. It binds loopback like everything else here: a mail UI
    // reachable from the network is not something a local dev tool should
    // open, and on Windows binding a wildcard address raises the firewall
    // prompt on first run.
    let mut specs = vec![mariadb, php, web];
    if let Some(bin) = &bins.mailpit {
        specs.push(ServiceSpec {
            id: ServiceId(format!("site:{}/mailpit", spec.slug)),
            program: bin.clone(),
            args: vec![
                "--smtp".into(),
                format!("127.0.0.1:{}", spec.mailpit_smtp_port),
                "--listen".into(),
                format!("127.0.0.1:{}", spec.mailpit_ui_port),
                // Kept with the site, so its inbox survives a restart and goes
                // away with the site rather than outliving it in a shared store.
                "--database".into(),
                disp(&spec.site_root.join("mailpit.db")),
                // The check phones home to GitHub on every start; a local dev
                // tool has no business making that request.
                "--disable-version-check".into(),
            ],
            cwd: spec.site_root.clone(),
            env: vec![],
            readiness: Readiness::TcpPort {
                host: loopback,
                port: spec.mailpit_ui_port,
                timeout: Duration::from_secs(15),
            },
            restart: on_crash(),
            stop_timeout: Duration::from_secs(5),
            pid_file: pid_file("mailpit"),
        });
    }
    specs
}

/// Run a command whose stdio is already configured, returning its status and
/// whatever it wrote to stderr.
///
/// `Command::output()` cannot be used for these: it overrides stdout *and*
/// stdin with pipes of its own, which silently defeats a redirect to a file.
async fn run_with_stdio(
    mut cmd: tokio::process::Command,
) -> std::io::Result<(std::process::ExitStatus, String)> {
    use tokio::io::AsyncReadExt as _;
    let mut child = cmd.spawn()?;
    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut stderr).await;
    }
    let status = child.wait().await?;
    Ok((status, stderr))
}

/// nginx requires forward slashes in paths even on Windows.
pub(crate) fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Config-file generators (rendered to per-site `conf/`).
pub mod config {
    use super::{fwd, SiteSpec};

    /// The scheme the site is reached over, as the proxy header value.
    fn scheme(spec: &SiteSpec) -> &'static str {
        if spec.https {
            "https"
        } else {
            "http"
        }
    }

    /// Per-site nginx server block — reverse-proxies to PHP built-in server.
    /// static-php-cli Windows builds are CLI-only so we use `php -S` + proxy_pass.
    pub fn render_nginx_site(spec: &SiteSpec) -> String {
        let logs = fwd(&spec.site_root.join("logs"));
        let mut s = String::new();
        s.push_str("# generated by WP Pond — do not edit\n");
        // `daemon off;` keeps the master in the foreground so the Job Object owns it
        // (no detached master escaping tree-kill on app exit). A complete config also
        // needs the global `events {}` and an `http {}` wrapper around `server {}`.
        s.push_str("daemon off;\n");
        s.push_str("worker_processes 1;\n");
        s.push_str(&format!("error_log \"{logs}/nginx-error.log\";\n"));
        s.push_str("pid nginx.pid;\n");
        s.push_str("events { worker_connections 1024; }\n");
        s.push_str("http {\n");
        s.push_str("    default_type application/octet-stream;\n");
        s.push_str("    sendfile on;\n");
        s.push_str(&format!("    access_log \"{logs}/nginx-access.log\";\n"));
        s.push_str("    server {\n");
        s.push_str(&format!("        listen 127.0.0.1:{};\n", spec.http_port));
        s.push_str(&format!("        server_name {};\n", spec.domain));
        s.push_str("        client_max_body_size 256M;\n");
        if spec.php_fastcgi {
            // PHP before 5.4 has no built-in server, so nginx serves the files
            // itself and speaks FastCGI for .php. The bundled nginx is a bare
            // binary with no conf/fastcgi_params, so each parameter is written
            // out here rather than included.
            let app = fwd(&spec.site_root.join("app"));
            s.push_str(&format!("        root \"{app}\";\n"));
            s.push_str("        index index.php;\n");
            s.push_str("        location / {\n");
            s.push_str("            try_files $uri $uri/ /index.php?$args;\n");
            s.push_str("        }\n");
            s.push_str("        location ~ \\.php$ {\n");
            s.push_str(&format!(
                "            fastcgi_pass 127.0.0.1:{};\n",
                spec.php_port
            ));
            s.push_str("            fastcgi_index index.php;\n");
            // WordPress builds its URLs from HTTPS; on an http site the
            // variable must be absent, not "off", or some plugins still see it
            // as set.
            if spec.https {
                s.push_str("            fastcgi_param HTTPS on;\n");
            }
            for (k, v) in [
                ("SCRIPT_FILENAME", "$document_root$fastcgi_script_name"),
                ("SCRIPT_NAME", "$fastcgi_script_name"),
                ("QUERY_STRING", "$query_string"),
                ("REQUEST_METHOD", "$request_method"),
                ("CONTENT_TYPE", "$content_type"),
                ("CONTENT_LENGTH", "$content_length"),
                ("REQUEST_URI", "$request_uri"),
                ("DOCUMENT_URI", "$document_uri"),
                ("DOCUMENT_ROOT", "$document_root"),
                ("SERVER_PROTOCOL", "$server_protocol"),
                ("GATEWAY_INTERFACE", "CGI/1.1"),
                ("SERVER_SOFTWARE", "nginx"),
                ("REMOTE_ADDR", "$remote_addr"),
                ("REMOTE_PORT", "$remote_port"),
                ("SERVER_ADDR", "$server_addr"),
                ("SERVER_PORT", "$server_port"),
                ("SERVER_NAME", "$server_name"),
                ("REDIRECT_STATUS", "200"),
            ] {
                s.push_str(&format!("            fastcgi_param {k} {v};\n"));
            }
            s.push_str("            fastcgi_read_timeout 300s;\n");
            s.push_str("        }\n");
        } else {
            s.push_str("        location / {\n");
            s.push_str(&format!(
                "            proxy_pass http://127.0.0.1:{};\n",
                spec.php_port
            ));
            s.push_str("            proxy_set_header Host $host;\n");
            s.push_str("            proxy_set_header X-Real-IP $remote_addr;\n");
            s.push_str(&format!(
                "            proxy_set_header X-Forwarded-Proto {};\n",
                scheme(spec)
            ));
            s.push_str("            proxy_connect_timeout 10s;\n");
            s.push_str("            proxy_read_timeout    300s;\n");
            s.push_str("        }\n");
        }
        s.push_str("    }\n");
        s.push_str("}\n");
        s
    }

    /// Modules the generated Apache config loads.
    ///
    /// Every name here is a *loadable* module in the bundle. The ones httpd
    /// compiles in (`log_config`, `unixd`, `version`, `watchdog`, `logio`,
    /// `so`) must be left out: `LoadModule` on a built-in is a fatal syntax
    /// error, not a warning, and the server refuses to start.
    pub const APACHE_MODULES: &[(&str, &str)] = &[
        ("mpm_event_module", "mod_mpm_event.so"),
        ("authz_core_module", "mod_authz_core.so"),
        ("authz_host_module", "mod_authz_host.so"),
        ("mime_module", "mod_mime.so"),
        ("dir_module", "mod_dir.so"),
        ("alias_module", "mod_alias.so"),
        ("env_module", "mod_env.so"),
        ("headers_module", "mod_headers.so"),
        ("setenvif_module", "mod_setenvif.so"),
        ("rewrite_module", "mod_rewrite.so"),
        ("filter_module", "mod_filter.so"),
        ("deflate_module", "mod_deflate.so"),
        ("expires_module", "mod_expires.so"),
        ("proxy_module", "mod_proxy.so"),
        ("proxy_http_module", "mod_proxy_http.so"),
        ("proxy_fcgi_module", "mod_proxy_fcgi.so"),
    ];

    /// Per-site Apache config — the counterpart to [`render_nginx_site`].
    ///
    /// Apache serves the webroot itself (so `.htaccess` governs static files,
    /// which is the visible reason to choose it) and hands PHP to the same
    /// backend nginx would use. The proxy rules live in the server context, not
    /// in a `<Directory>` block, on purpose: a `.htaccess` replaces
    /// per-directory rewrite rules wholesale, and WordPress writes one the
    /// moment permalinks are saved — which would silently take PHP execution
    /// with it and start serving source files.
    pub fn render_apache_site(spec: &SiteSpec, ap: &super::ApacheBins) -> String {
        let app = fwd(&spec.site_root.join("app"));
        let logs = fwd(&spec.site_root.join("logs"));
        let run = fwd(&spec.site_root.join("run"));
        let mut s = String::new();
        s.push_str("# generated by WP Pond — do not edit\n");
        s.push_str(&format!("ServerRoot \"{}\"\n", fwd(&ap.server_root)));
        s.push_str(&format!("ServerName {}\n", spec.domain));
        s.push_str(&format!("Listen 127.0.0.1:{}\n", spec.http_port));
        s.push_str(&format!("PidFile \"{run}/httpd.pid\"\n"));
        s.push_str(&format!("DefaultRuntimeDir \"{run}\"\n"));
        s.push_str(&format!("ErrorLog \"{logs}/apache-error.log\"\n"));
        s.push_str(&format!("CustomLog \"{logs}/apache-access.log\" common\n"));
        s.push_str("LogLevel warn\n");
        for (name, file) in APACHE_MODULES {
            // A module the bundle does not ship would abort startup.
            if ap.modules_dir.join(file).exists() {
                s.push_str(&format!(
                    "LoadModule {name} \"{}/{file}\"\n",
                    fwd(&ap.modules_dir)
                ));
            }
        }
        s.push_str(&format!("TypesConfig \"{}\"\n", fwd(&ap.mime_types)));
        s.push_str(&format!("DocumentRoot \"{app}\"\n"));
        s.push_str("DirectoryIndex index.php index.html\n");
        s.push_str("LimitRequestBody 268435456\n");
        s.push_str(&format!("<Directory \"{app}\">\n"));
        s.push_str("    Options FollowSymLinks\n");
        // The point of running Apache: the site's own .htaccess is authoritative.
        s.push_str("    AllowOverride All\n");
        s.push_str("    Require all granted\n");
        s.push_str("</Directory>\n");
        s.push_str(&format!(
            "RequestHeader set X-Forwarded-Proto \"{}\"\n",
            scheme(spec)
        ));
        s.push_str("ProxyPreserveHost On\n");
        s.push_str("ProxyTimeout 300\n");
        s.push_str("RewriteEngine On\n");
        if spec.php_fastcgi {
            // Pre-5.4 PHP has no built-in server: rewrite anything that is not
            // a real file onto index.php, then hand every .php to php-cgi over
            // FastCGI, which addresses scripts by filesystem path.
            s.push_str("RewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-f\n");
            s.push_str("RewriteRule ^ /index.php [DPI]\n");
            s.push_str(&format!(
                "RewriteRule ^/?(.*\\.php(/.*)?)$ fcgi://127.0.0.1:{}{app}/$1 [P,L]\n",
                spec.php_port
            ));
        } else {
            s.push_str(&format!(
                "RewriteRule \\.php(/|$) http://127.0.0.1:{}%{{REQUEST_URI}} [P,L]\n",
                spec.php_port
            ));
            // Permalinks and directory indexes: the PHP server's router decides,
            // and %{REQUEST_URI} keeps the original path so WordPress does not
            // issue a canonical redirect back to the URL it was already asked for.
            //
            // The condition tests DOCUMENT_ROOT + REQUEST_URI, not
            // REQUEST_FILENAME: these rules run in the server context, where the
            // URI has not been mapped to a path yet and REQUEST_FILENAME is
            // still the URI — so a `!-f` test on it is true for *every* request,
            // and Apache would proxy the static files it is here to serve.
            s.push_str("RewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-f\n");
            s.push_str(&format!(
                "RewriteRule ^ http://127.0.0.1:{}%{{REQUEST_URI}} [P,L]\n",
                spec.php_port
            ));
        }
        s
    }

    /// WordPress URL-routing script for `php -S` (built-in web server).
    /// Serves static files directly; falls through to index.php for everything else.
    pub fn render_wp_router(https: bool) -> String {
        // The site is served through a proxy, but PHP's built-in server has no
        // notion of that, so `is_ssl()` is false unless the router says
        // otherwise — and WordPress then builds `http://` URLs and issues
        // canonical redirects that drop out of https. On an http site the flag
        // must be absent instead, or every URL comes back https and the browser
        // is redirected to a port nothing is listening on.
        //
        // Handing a `.php` request straight back to the built-in server (`return
        // false`) skips this file entirely, taking the flag with it, so those
        // requests are executed here. That means fixing up the three server
        // variables WordPress reads for the current script; they otherwise still
        // describe the router itself.
        let force_https = if https {
            concat!(
                "$_SERVER['HTTPS'] = 'on';\n",
                "$_SERVER['HTTP_X_FORWARDED_PROTO'] = 'https';\n",
                "$_SERVER['SERVER_PORT'] = 443;",
            )
        } else {
            concat!(
                "unset($_SERVER['HTTPS']);\n",
                "$_SERVER['HTTP_X_FORWARDED_PROTO'] = 'http';",
            )
        };
        format!(
            r#"<?php
// WP Pond router for PHP's built-in server — URL routing plus scheme detection.
$path = parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH);
$file = __DIR__ . $path;
{force_https}

if ($path !== '/' && file_exists($file)) {{
    // A directory has its own front controller — /wp-admin/ is a real directory
    // with a real index.php — and must not fall through to the site's, which
    // would answer every admin URL with the blog's home page.
    if (is_dir($file)) {{
        $index = rtrim($file, '/') . '/index.php';
        if (file_exists($index)) {{
            // Served at /wp-admin, relative admin links resolve to the site root.
            if (substr($path, -1) !== '/') {{
                $query = parse_url($_SERVER['REQUEST_URI'], PHP_URL_QUERY);
                header('Location: ' . $path . '/' . ($query ? '?' . $query : ''), true, 301);
                return true;
            }}
            $rel = rtrim($path, '/') . '/index.php';
            $_SERVER['SCRIPT_FILENAME'] = $index;
            $_SERVER['SCRIPT_NAME'] = $rel;
            $_SERVER['PHP_SELF'] = $rel;
            chdir(dirname($index));
            require $index;
            return true;
        }}
    }} else if (substr($file, -4) === '.php') {{
        $_SERVER['SCRIPT_FILENAME'] = $file;
        $_SERVER['SCRIPT_NAME'] = $path;
        $_SERVER['PHP_SELF'] = $path;
        chdir(dirname($file));
        require $file;
        return true;
    }} else {{
        return false; // static asset: let the built-in server serve it
    }}
}}

$_SERVER['SCRIPT_FILENAME'] = __DIR__ . '/index.php';
$_SERVER['SCRIPT_NAME'] = '/index.php';
$_SERVER['PHP_SELF'] = '/index.php';
chdir(__DIR__);
require __DIR__ . '/index.php';
"#
        )
    }

    /// Extensions WordPress uses, in load order: pdo before its driver, and
    /// openssl/curl before anything that fetches over HTTPS.
    const WINDOWS_EXTENSIONS: &[&str] = &[
        "php_openssl.dll",
        "php_curl.dll",
        "php_mbstring.dll",
        // WordPress before 3.9 can only talk to ext/mysql (5.x builds only).
        "php_mysql.dll",
        "php_mysqli.dll",
        "php_pdo.dll",
        "php_pdo_mysql.dll",
        "php_gd2.dll",
        "php_gd.dll",
        "php_zip.dll",
        "php_fileinfo.dll",
        "php_exif.dll",
        "php_intl.dll",
        "php_sodium.dll",
    ];

    /// Whether `ext` is a php.net Windows extension directory with a database
    /// driver in it.
    fn windows_ext_present(ext: &std::path::Path) -> bool {
        ext.join("php_mysqli.dll").exists() || ext.join("php_mysql.dll").exists()
    }

    /// php.ini for the site's PHP process.
    ///
    /// Three shapes: a Linux package bundle (`.so` files in `php_ext_dir`), an
    /// official php.net Windows build (DLLs in `<install>/ext`, any version),
    /// or a static build with everything compiled in.
    pub fn render_php_ini(
        spec: &SiteSpec,
        php_install_dir: Option<&std::path::Path>,
        mailpit: Option<&std::path::Path>,
    ) -> String {
        let mut s = String::new();
        s.push_str(&format!("; WP Pond php.ini for {}\n", spec.slug));
        if let Some(ext_dir) = &spec.php_ext_dir {
            // Package-based PHP (5.6/7.x on Linux): extensions are loadable .so
            // files. Order matters — mysqlnd backs mysqli/pdo_mysql, and pdo
            // must be present before its drivers.
            s.push_str(&format!("extension_dir = \"{}\"\n", fwd(ext_dir)));
            for ext in &[
                // WP-CLI ships as a .phar and WordPress requires JSON, so
                // these two are what make provisioning work at all.
                "phar.so",
                "json.so",
                "mysqlnd.so",
                // WordPress before 3.9 talks to ext/mysql, which PHP 7 removed;
                // it is the only driver those releases can use.
                "mysql.so",
                "mysqli.so",
                "pdo.so",
                "pdo_mysql.so",
                "mbstring.so",
                "ctype.so",
                "iconv.so",
                "tokenizer.so",
                "curl.so",
                "gd.so",
                "xml.so",
                "dom.so",
                "simplexml.so",
                "xmlreader.so",
                "xmlwriter.so",
                "zip.so",
                "exif.so",
                "fileinfo.so",
                "sockets.so",
                "ftp.so",
                "intl.so",
                "bcmath.so",
            ] {
                // Only enable what this bundle actually shipped; a missing
                // extension is a startup warning on every request otherwise.
                if ext_dir.join(ext).exists() {
                    s.push_str(&format!("extension={ext}\n"));
                }
            }
            // OPcache is a Zend extension; loading it with `extension=` warns
            // on every startup and leaves it disabled.
            if ext_dir.join("opcache.so").exists() {
                s.push_str("zend_extension=opcache.so\n");
            }
        } else if let Some(ext_dir) = php_install_dir
            .map(|d| d.join("ext"))
            .filter(|e| windows_ext_present(e))
        {
            // Official php.net Windows build, any version: extensions are DLLs
            // in ext/. Which ones exist varies by release — gd is php_gd2.dll
            // before 8.0 and php_gd.dll after, pdo is built in from 8.0, ext/mysql
            // exists only in 5.x — so only DLLs actually present are named. A
            // line for a missing one is a startup warning on every request, and
            // WP-CLI prints it into output that provisioning parses.
            s.push_str(&format!("extension_dir = \"{}\"\n", fwd(&ext_dir)));
            for dll in WINDOWS_EXTENSIONS {
                if ext_dir.join(dll).exists() {
                    s.push_str(&format!("extension={dll}\n"));
                }
            }
        } else {
            s.push_str("; extensions statically compiled into the bundled PHP.\n");
        }
        s.push_str("cgi.fix_pathinfo=1\n");
        s.push_str("cgi.force_redirect=0\n");
        s.push_str("upload_max_filesize=256M\n");
        s.push_str("post_max_size=256M\n");
        s.push_str("memory_limit=512M\n");
        s.push_str("max_execution_time=300\n");
        s.push_str("date.timezone=UTC\n");
        s.push_str(&render_mail_ini(spec, mailpit));
        s
    }

    /// Point PHP's `mail()` at this site's own Mailpit.
    ///
    /// Without this the catcher catches nothing: PHP falls back to its built-in
    /// defaults — `/usr/sbin/sendmail` and `localhost:25` — so WordPress either
    /// hands mail to a host binary WP Pond does not ship (and cannot assume is
    /// installed) or to a port nothing is listening on. Either way the message
    /// leaves no trace and the inbox stays empty.
    ///
    /// Both settings are written because the platforms disagree about which one
    /// they read: PHP on Windows has no `sendmail` and talks SMTP itself, using
    /// `SMTP`/`smtp_port`, while everywhere else those two are ignored and
    /// `sendmail_path` is what runs. Mailpit ships a `sendmail` replacement for
    /// exactly this, so no MTA is needed on either.
    fn render_mail_ini(spec: &SiteSpec, mailpit: Option<&std::path::Path>) -> String {
        let mut s = String::from("\n; Mail is captured by this site's own Mailpit.\n");
        s.push_str("SMTP=127.0.0.1\n");
        s.push_str(&format!("smtp_port={}\n", spec.mailpit_smtp_port));
        s.push_str(&format!("sendmail_from=wordpress@{}\n", spec.domain));
        match mailpit {
            // The whole command is one quoted ini value, with the program
            // quoted again inside it. PHP's ini parser ends a value at the
            // closing double quote and drops the separator before whatever
            // follows, so `"<path>" sendmail` arrives as `<path>sendmail` and
            // every message fails with exit 127. The inner single quotes are
            // for the shell PHP hands the line to, since an install path may
            // contain spaces.
            Some(bin) => s.push_str(&format!(
                "sendmail_path=\"'{}' sendmail -S 127.0.0.1:{} -t\"\n",
                fwd(bin),
                spec.mailpit_smtp_port
            )),
            // Mailpit has not been downloaded yet. Saying nothing here leaves
            // PHP's `/usr/sbin/sendmail` default in place, which is the host
            // dependency this exists to avoid, so mail is dropped instead —
            // visibly, in the site's own log.
            None => s.push_str(&format!(
                "sendmail_path=\"\" ; Mailpit not installed for {}\n",
                spec.slug
            )),
        }
        s
    }

    /// Separate Xdebug ini, referenced by php-cgi. Disabled by default.
    pub fn render_xdebug_ini(enabled: bool) -> String {
        if !enabled {
            return "; Xdebug disabled\n".to_string();
        }
        let mut s = String::new();
        s.push_str("zend_extension=xdebug\n");
        s.push_str("xdebug.mode=debug,develop\n");
        s.push_str("xdebug.start_with_request=trigger\n");
        s.push_str("xdebug.client_port=9003\n");
        s
    }

    /// my.cnf for the site's database server.
    ///
    /// The two engines disagree about enough of this to be worth spelling out:
    /// an option the running server does not recognise is fatal, not a warning,
    /// so nothing here may be emitted unconditionally.
    pub fn render_my_cnf(spec: &SiteSpec) -> String {
        let datadir = fwd(&spec.site_root.join("db"));
        let run = fwd(&spec.site_root.join("run"));
        let logs = fwd(&spec.site_root.join("logs"));
        let mysql = super::is_mysql(&spec.db_engine);
        let mut s = String::new();
        s.push_str("[mysqld]\n");
        s.push_str(&format!("port={}\n", spec.mariadb_port));
        s.push_str(&format!("datadir=\"{datadir}\"\n"));
        s.push_str("bind-address=127.0.0.1\n");
        // Both engines open a socket whether or not anything uses it, and both
        // default to a shared path under /tmp, so two sites would collide.
        s.push_str(&format!("socket=\"{}\"\n", fwd(&super::db_socket(spec))));
        s.push_str(&format!("pid-file=\"{run}/db.pid\"\n"));
        s.push_str("innodb_buffer_pool_size=256M\n");

        if mysql {
            s.push_str(&format!("log-error=\"{logs}/mysql-error.log\"\n"));
            // X Protocol would take port 33060 from whichever site starts first.
            s.push_str("mysqlx=OFF\n");
            s.push_str("lower_case_table_names=0\n");
            // How the site user is allowed to authenticate. 8.4 dropped
            // default_authentication_plugin and gates the old plugin behind its
            // own switch instead; emitting the wrong one aborts startup.
            let (maj, min) = mysql_series(&spec.db_version);
            if (maj, min) >= (8, 4) {
                s.push_str("mysql_native_password=ON\n");
            } else {
                s.push_str("default_authentication_plugin=mysql_native_password\n");
            }
            // skip-name-resolve is deliberately absent: MySQL's initializer
            // authorises root for `localhost` only, and provisioning reaches it
            // over the socket, so nothing needs the reverse lookup suppressed.
        } else {
            // named_pipe is a Windows-only transport; mariadbd aborts with
            // "unknown variable" if it appears on Linux. lower_case_table_names=2
            // (store as given, compare case-insensitively) likewise requires a
            // case-insensitive filesystem — on Linux it must be 0, or the server
            // silently downgrades it and warns on every start.
            if cfg!(windows) {
                s.push_str("named_pipe=ON\n");
                s.push_str("lower_case_table_names=2\n");
            } else {
                s.push_str("lower_case_table_names=0\n");
            }
            s.push_str("skip-name-resolve=ON\n");
        }
        s
    }

    /// The `major.minor` series of a MySQL version, which decides which
    /// authentication options the server accepts.
    fn mysql_series(version: &str) -> (u32, u32) {
        let mut it = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        (it.next().unwrap_or(8), it.next().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SiteSpec {
        SiteSpec {
            slug: "demo".into(),
            domain: "demo.local".into(),
            site_root: PathBuf::from("D:\\wppond\\data\\sites\\demo"),
            php_version: "8.5.5".into(),
            db_engine: "mariadb".into(),
            db_version: "11.8.8".into(),
            db_name: "demo".into(),
            db_user: "wp".into(),
            db_pass: "secret".into(),
            http_port: 10000,
            mariadb_port: 13306,
            php_port: 19000,
            mailpit_smtp_port: 13000,
            mailpit_ui_port: 14000,
            php_ext_dir: None,
            php_fastcgi: false,
            web_server: "nginx".into(),
            https: true,
        }
    }

    #[test]
    fn nginx_proxies_to_php_builtin_server() {
        let c = config::render_nginx_site(&spec());
        assert!(c.contains("proxy_pass http://127.0.0.1:19000;"));
        assert!(c.contains("server_name demo.local;"));
        assert!(c.contains("X-Forwarded-Proto https"));
        assert!(!c.contains("fastcgi_pass"));
        assert!(!c.contains("php-fpm"));
    }

    #[test]
    fn php_ini_has_no_extension_lines() {
        // spec() uses php_version "8.5.5" → static build → no extension= lines
        let c = config::render_php_ini(&spec(), None, None);
        assert!(c.contains("cgi.fix_pathinfo=1"));
        assert!(!c.contains("extension="));
    }

    #[test]
    fn php_net_8x_build_on_windows_loads_its_present_dlls() {
        // Every 8.x used to be assumed static, so an official php.net 8.x got
        // no extension lines at all: no mysqli, and WordPress could not reach
        // its database.
        let dir = std::env::temp_dir().join(format!("wppond-phpini-{}", std::process::id()));
        let ext = dir.join("ext");
        std::fs::create_dir_all(&ext).unwrap();
        for dll in [
            "php_mysqli.dll",
            "php_pdo_mysql.dll",
            "php_gd.dll",
            "php_openssl.dll",
        ] {
            std::fs::write(ext.join(dll), b"").unwrap();
        }
        let mut s = spec();
        s.php_version = "8.5.12".into();
        let c = config::render_php_ini(&s, Some(&dir), None);
        assert!(c.contains("extension_dir"), "{c}");
        for dll in [
            "php_mysqli.dll",
            "php_pdo_mysql.dll",
            "php_gd.dll",
            "php_openssl.dll",
        ] {
            assert!(
                c.contains(&format!("extension={dll}\n")),
                "{dll} missing:\n{c}"
            );
        }
        // Absent from 8.x builds; naming them is a startup warning per request.
        assert!(!c.contains("php_gd2.dll"), "{c}");
        assert!(!c.contains("php_pdo.dll"), "{c}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn php_mail_is_pointed_at_this_site_s_own_mailpit() {
        // Both settings, because the platforms read different ones: Windows PHP
        // speaks SMTP itself and ignores sendmail_path; everywhere else it is
        // the only one that does anything.
        let bin = PathBuf::from("/runtimes/mailpit/1.28.0/mailpit");
        let c = config::render_php_ini(&spec(), None, Some(&bin));
        assert!(c.contains("SMTP=127.0.0.1"));
        assert!(c.contains("smtp_port=13000"));
        assert!(c.contains(
            "sendmail_path=\"'/runtimes/mailpit/1.28.0/mailpit' sendmail -S 127.0.0.1:13000 -t\""
        ));
        // Never PHP's default, which hands mail to a host binary WP Pond does
        // not ship and cannot assume exists.
        assert!(!c.contains("/usr/sbin/sendmail"));
    }

    #[test]
    fn without_mailpit_mail_is_dropped_rather_than_handed_to_the_host() {
        let c = config::render_php_ini(&spec(), None, None);
        assert!(c.contains("sendmail_path=\"\""));
        assert!(!c.contains("/usr/sbin/sendmail"));
    }

    #[test]
    fn mailpit_is_a_per_site_service_on_this_site_s_ports() {
        let mut bins = bins_for_test();
        bins.mailpit = Some(PathBuf::from("/runtimes/mailpit/1.28.0/mailpit"));
        let specs = build_service_specs(&spec(), &bins);
        let mp = specs
            .iter()
            .find(|s| s.id.0 == "site:demo/mailpit")
            .expect("the site should supervise its own Mailpit");
        // Loopback, not a wildcard: a mail UI open to the network is not
        // something a local dev tool should do, and on Windows a wildcard bind
        // raises the firewall prompt.
        assert!(mp.args.contains(&"127.0.0.1:13000".to_string()));
        assert!(mp.args.contains(&"127.0.0.1:14000".to_string()));
        // Its store travels with the site, so one inbox is one site's mail.
        assert!(mp.args.iter().any(|a| a.ends_with("mailpit.db")));
    }

    #[test]
    fn a_site_without_mailpit_installed_still_starts() {
        let specs = build_service_specs(&spec(), &bins_for_test());
        assert!(!specs.iter().any(|s| s.id.0.ends_with("/mailpit")));
        assert!(specs.iter().any(|s| s.id.0 == "site:demo/nginx"));
    }

    #[test]
    fn every_service_a_site_starts_is_also_stopped() {
        let mut bins = bins_for_test();
        bins.mailpit = Some(PathBuf::from("/runtimes/mailpit/1.28.0/mailpit"));
        let spec = spec();
        let specs = build_service_specs(&spec, &bins);
        // Mailpit is the one that was missing; assert it is really in this set,
        // or the test would pass by checking nothing.
        assert!(specs.iter().any(|s| s.id.0.ends_with("/mailpit")));

        let prefix = format!("site:{}/", spec.slug);
        for started in &specs {
            let id_kind = started.id.0.strip_prefix(&prefix).expect("site-scoped id");
            let pid_kind = started
                .pid_file
                .as_ref()
                .expect("every site service has a pid file")
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_string();
            assert!(
                SITE_SERVICES.contains(&(id_kind, pid_kind.as_str())),
                "`{}` (pid file {pid_kind}.pid) is started but never swept by stop()",
                started.id.0
            );
        }
    }

    fn bins_for_test() -> Binaries {
        Binaries {
            db_server: PathBuf::from("mariadbd"),
            db_install: PathBuf::from("mariadb-install-db"),
            db_client: PathBuf::from("mariadb"),
            db_dump: PathBuf::from("mariadb-dump"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php"),
            nginx: PathBuf::from("nginx"),
            php_lib_path: None,
            php_fcgi: None,
            apache: None,
            mailpit: None,
        }
    }

    #[test]
    fn php_ini_flag_precedes_the_router_script() {
        let spec = spec();
        let bins = Binaries {
            db_server: PathBuf::from("mariadbd"),
            db_install: PathBuf::from("mariadb-install-db"),
            db_client: PathBuf::from("mariadb"),
            db_dump: PathBuf::from("mariadb-dump"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php"),
            nginx: PathBuf::from("nginx"),
            php_lib_path: None,
            php_fcgi: None,
            apache: None,
            mailpit: None,
        };
        let specs = build_service_specs(&spec, &bins);
        let php = specs
            .iter()
            .find(|s| s.id.0.ends_with("/php-cgi"))
            .expect("php service");
        let c = php.args.iter().position(|a| a == "-c").expect("-c passed");
        let script = php
            .args
            .iter()
            .position(|a| a.ends_with("router.php"))
            .expect("router script passed");
        // PHP stops parsing options at the first positional argument.
        assert!(c < script, "-c must come before the script: {:?}", php.args);
    }

    #[test]
    fn pre_5_4_php_is_served_over_fastcgi() {
        let mut spec = spec();
        spec.php_fastcgi = true;
        let bins = Binaries {
            db_server: PathBuf::from("mariadbd"),
            db_install: PathBuf::from("mariadb-install-db"),
            db_client: PathBuf::from("mariadb"),
            db_dump: PathBuf::from("mariadb-dump"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php"),
            nginx: PathBuf::from("nginx"),
            php_lib_path: None,
            php_fcgi: Some(PathBuf::from("php-cgi")),
            apache: None,
            mailpit: None,
        };
        let specs = build_service_specs(&spec, &bins);
        let php = specs
            .iter()
            .find(|s| s.id.0.ends_with("/php-cgi"))
            .expect("php service");
        // -b is the FastCGI responder flag; -S would be the built-in server,
        // which does not exist before 5.4.
        assert!(php.args.iter().any(|a| a == "-b"), "{:?}", php.args);
        assert!(!php.args.iter().any(|a| a == "-S"), "{:?}", php.args);
        assert_eq!(php.program, PathBuf::from("php-cgi"));

        let conf = config::render_nginx_site(&spec);
        assert!(conf.contains("fastcgi_pass 127.0.0.1:19000;"));
        // The bundled nginx has no conf/fastcgi_params to include.
        assert!(conf.contains("fastcgi_param SCRIPT_FILENAME"));
        assert!(!conf.contains("proxy_pass"));
    }

    #[test]
    fn the_router_forces_https_for_php_requests_too() {
        let r = config::render_wp_router(true);
        // The https flags must be set before the static-file bail-out, or a
        // direct .php request is served without them.
        let flags = r.find("$_SERVER['HTTPS']").expect("https flag");
        let bail = r.find("return false").expect("static bail-out");
        assert!(flags < bail, "https must be forced before the early return");
        // A .php file is executed here, with the script variables corrected.
        assert!(r.contains("require $file;"));
        // A directory gets its own index.php: /wp-admin/ is a directory, and
        // falling through to the site's front controller answered every admin
        // URL with the blog's home page.
        assert!(r.contains("is_dir($file)"));
        assert!(r.contains("require $index;"));
        for var in ["SCRIPT_FILENAME", "SCRIPT_NAME", "PHP_SELF"] {
            assert!(
                r.contains(var),
                "{var} must be corrected for the target script"
            );
        }
    }

    #[test]
    fn the_router_redirects_a_directory_to_its_trailing_slash() {
        let r = config::render_wp_router(false);
        // At /wp-admin the admin's relative menu links resolve to the front page.
        let redirect = r.find("header('Location: '").expect("slash redirect");
        let run = r.find("require $index;").expect("directory index");
        assert!(
            redirect < run,
            "the redirect must come before the index runs"
        );
        assert!(r.contains("301"));
    }

    #[test]
    fn apache_config_proxies_php_and_serves_the_rest_itself() {
        let mut spec = spec();
        spec.web_server = "apache".into();
        let ap = ApacheBins {
            bin: PathBuf::from("/r/apache/usr/sbin/apache2"),
            modules_dir: PathBuf::from("/r/apache/usr/lib/apache2/modules"),
            mime_types: PathBuf::from("/r/apache/etc/mime.types"),
            server_root: PathBuf::from("/r/apache"),
            lib_path: Some("/r/apache/usr/lib/x86_64-linux-gnu".into()),
        };
        let c = config::render_apache_site(&spec, &ap);
        assert!(c.contains("Listen 127.0.0.1:10000"));
        assert!(c.contains("ServerName demo.local"));
        // .htaccess authority is the reason to pick Apache at all.
        assert!(c.contains("AllowOverride All"));
        // PHP goes to the site's PHP backend; everything else Apache serves.
        assert!(c.contains("http://127.0.0.1:19000%{REQUEST_URI} [P,L]"));
        // Must test the mapped path, not REQUEST_FILENAME, which in server
        // context is still the URI — every static file would be proxied.
        assert!(c.contains("RewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-f"));
        assert!(!c.contains("RewriteCond %{REQUEST_FILENAME}"));
        // A module httpd compiles in must never be loaded.
        assert!(!c.contains("log_config_module"));
        assert!(!c.contains("unixd_module"));
    }

    #[test]
    fn the_site_runs_apache_only_when_it_is_selected_and_installed() {
        let bins = |apache: Option<ApacheBins>| Binaries {
            db_server: PathBuf::from("mariadbd"),
            db_install: PathBuf::from("mariadb-install-db"),
            db_client: PathBuf::from("mariadb"),
            db_dump: PathBuf::from("mariadb-dump"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php"),
            nginx: PathBuf::from("nginx"),
            php_lib_path: None,
            php_fcgi: None,
            apache,
            mailpit: None,
        };
        let ap = ApacheBins {
            bin: PathBuf::from("/r/apache/usr/sbin/apache2"),
            modules_dir: PathBuf::from("/r/apache/usr/lib/apache2/modules"),
            mime_types: PathBuf::from("/r/apache/etc/mime.types"),
            server_root: PathBuf::from("/r/apache"),
            lib_path: None,
        };

        let mut apache_site = spec();
        apache_site.web_server = "apache".into();
        let specs = build_service_specs(&apache_site, &bins(Some(ap.clone())));
        assert!(specs.iter().any(|s| s.id.0.ends_with("/apache")));
        assert!(!specs.iter().any(|s| s.id.0.ends_with("/nginx")));

        // Selected but not installed: nginx keeps the site up rather than
        // failing to start at all.
        let specs = build_service_specs(&apache_site, &bins(None));
        assert!(specs.iter().any(|s| s.id.0.ends_with("/nginx")));

        // Not selected: Apache being installed changes nothing.
        let specs = build_service_specs(&spec(), &bins(Some(ap)));
        assert!(specs.iter().any(|s| s.id.0.ends_with("/nginx")));
    }

    #[test]
    fn my_cnf_binds_loopback() {
        let c = config::render_my_cnf(&spec());
        assert!(c.contains("port=13306"));
        assert!(c.contains("bind-address=127.0.0.1"));
        assert!(c.contains("D:/wppond/data/sites/demo/db"));
    }

    #[test]
    fn my_cnf_for_mysql_differs_where_the_engines_do() {
        let mut spec = spec();
        spec.db_engine = "mysql".into();
        spec.db_version = "8.4.6".into();
        let c = config::render_my_cnf(&spec);
        // X Protocol would take 33060 from whichever site started first.
        assert!(c.contains("mysqlx=OFF"));
        // 8.4 gates the old auth plugin behind its own switch...
        assert!(c.contains("mysql_native_password=ON"));
        assert!(!c.contains("default_authentication_plugin"));
        // ...and MySQL rejects MariaDB-only options outright.
        assert!(!c.contains("named_pipe"));
        // Provisioning reaches root over the socket, which needs name
        // resolution left alone.
        assert!(!c.contains("skip-name-resolve"));
        assert!(c.contains("socket="));

        // 8.0 spells the same intent the other way round.
        spec.db_version = "8.0.43".into();
        let c = config::render_my_cnf(&spec);
        assert!(c.contains("default_authentication_plugin=mysql_native_password"));
        assert!(!c.contains("mysql_native_password=ON"));
    }

    #[test]
    fn my_cnf_omits_windows_only_settings_off_windows() {
        let c = config::render_my_cnf(&spec());
        if cfg!(windows) {
            assert!(c.contains("named_pipe=ON"));
            assert!(c.contains("lower_case_table_names=2"));
        } else {
            // mariadbd aborts on an unknown variable, and lower_case_table_names=2
            // is invalid on a case-sensitive filesystem.
            assert!(!c.contains("named_pipe"));
            assert!(c.contains("lower_case_table_names=0"));
        }
    }

    #[test]
    fn xdebug_off_by_default() {
        assert!(!config::render_xdebug_ini(false).contains("zend_extension"));
        assert!(config::render_xdebug_ini(true).contains("xdebug.mode=debug"));
    }

    #[test]
    fn db_tools_fall_back_to_the_mysql_era_names() {
        let dir = std::env::temp_dir().join(format!("wppond-mdbnames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("scripts")).unwrap();

        // A 10.4-era layout: only the old names exist.
        std::fs::write(dir.join("bin").join(exe_name("mysqld")), b"x").unwrap();
        std::fs::write(dir.join("scripts").join("mysql_install_db"), b"x").unwrap();
        assert!(db_tool(&dir, &["mariadbd", "mysqld"]).ends_with(exe_name("mysqld")));
        if !cfg!(windows) {
            assert!(db_install_path(&dir, "mariadb").ends_with("mysql_install_db"));
        }
        // MySQL initialises its own data directory, so the server is the tool.
        assert!(db_install_path(&dir, "mysql").ends_with(exe_name("mysqld")));

        // Once the modern name is there it wins.
        std::fs::write(dir.join("bin").join(exe_name("mariadbd")), b"x").unwrap();
        assert!(db_tool(&dir, &["mariadbd", "mysqld"]).ends_with(exe_name("mariadbd")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_service_records_its_own_pid_file() {
        let bins = Binaries {
            db_server: PathBuf::from("mariadbd"),
            db_install: PathBuf::from("mariadb-install-db"),
            db_client: PathBuf::from("mariadb"),
            db_dump: PathBuf::from("mariadb-dump"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php"),
            nginx: PathBuf::from("nginx"),
            php_lib_path: None,
            php_fcgi: None,
            apache: None,
            mailpit: None,
        };
        let specs = build_service_specs(&spec(), &bins);
        let files: Vec<String> = specs
            .iter()
            .map(|s| {
                s.pid_file
                    .as_ref()
                    .expect("every service needs a pid file")
                    .display()
                    .to_string()
            })
            .collect();
        // Shared paths would make one service reap another on start.
        let mut unique = files.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), files.len(), "{files:?}");
        assert!(files.iter().all(|f| f.contains("run")), "{files:?}");
    }

    #[test]
    fn service_specs_target_correct_ports_and_binaries() {
        let bins = Binaries {
            php_lib_path: None,
            php_fcgi: None,
            apache: None,
            mailpit: None,
            db_server: PathBuf::from("mariadbd.exe"),
            db_install: PathBuf::from("mariadb-install-db.exe"),
            db_client: PathBuf::from("mariadb.exe"),
            db_dump: PathBuf::from("mariadb-dump.exe"),
            db_lib_path: None,
            php_cgi: PathBuf::from("php.exe"),
            nginx: PathBuf::from("nginx.exe"),
        };
        let specs = build_service_specs(&spec(), &bins);
        assert_eq!(specs.len(), 3);
        // php-cgi binds its FastCGI port
        let php = specs.iter().find(|s| s.id.0.ends_with("/php-cgi")).unwrap();
        assert!(php.args.iter().any(|a| a == "127.0.0.1:19000"));
        assert_eq!(php.program, PathBuf::from("php.exe"));
        // nginx points at the rendered per-site conf
        let nginx = specs.iter().find(|s| s.id.0.ends_with("/nginx")).unwrap();
        assert!(nginx
            .args
            .iter()
            .any(|a| a.contains("conf/nginx/site.conf")));
        // mariadb uses its my.cnf
        let db = specs.iter().find(|s| s.id.0.ends_with("/mariadb")).unwrap();
        assert!(db.args.iter().any(|a| a.contains("my.cnf")));
    }
}
