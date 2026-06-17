//! Per-site service configuration and lifecycle: render config, provision, and
//! drive MariaDB → php-cgi → nginx. PHP runs as `php-cgi.exe` FastCGI workers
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
    pub db_version: String,
    pub db_name: String,
    pub db_user: String,
    pub db_pass: String,
    /// Per-site backend port the front router proxies to.
    pub http_port: u16,
    pub mariadb_port: u16,
    pub php_port: u16,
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
pub struct SiteRuntime {
    pub spec: SiteSpec,
}

impl SiteRuntime {
    pub fn new(spec: SiteSpec) -> Self {
        Self { spec }
    }

    /// Write all per-site config files under `<site_root>/conf`.
    pub fn render_all_config(&self) -> Result<(), ServiceError> {
        let conf = self.spec.site_root.join("conf");
        std::fs::create_dir_all(conf.join("nginx"))?;
        std::fs::create_dir_all(conf.join("php"))?;
        std::fs::create_dir_all(conf.join("mariadb"))?;
        std::fs::write(
            conf.join("nginx").join("site.conf"),
            config::render_nginx_site(&self.spec),
        )?;
        std::fs::write(
            conf.join("php").join("php.ini"),
            config::render_php_ini(&self.spec),
        )?;
        std::fs::write(
            conf.join("php").join("xdebug.ini"),
            config::render_xdebug_ini(false),
        )?;
        std::fs::write(
            conf.join("mariadb").join("my.cnf"),
            config::render_my_cnf(&self.spec),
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
        self.render_all_config()?;
        for spec in build_service_specs(&self.spec, bins) {
            sup.start(spec)
                .await
                .map_err(|e| ServiceError::Other(e.to_string()))?;
        }
        Ok(())
    }

    /// Stop the site's services in reverse order.
    pub async fn stop(&self, sup: &wppond_supervisor::Supervisor) -> Result<(), ServiceError> {
        for kind in ["nginx", "php-cgi", "mariadb"] {
            let id = wppond_supervisor::ServiceId(format!("site:{}/{}", self.spec.slug, kind));
            let _ = sup.stop(&id).await;
        }
        Ok(())
    }
}

/// Resolved paths to the bundled service binaries for a site.
#[derive(Debug, Clone)]
pub struct Binaries {
    pub mariadbd: PathBuf,
    pub mariadb_install_db: PathBuf,
    pub php_cgi: PathBuf,
    pub nginx: PathBuf,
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
    let on_crash = || RestartPolicy::OnCrash {
        max_retries: 3,
        backoff: default_backoff(),
    };
    let disp = |p: &Path| p.to_string_lossy().replace('\\', "/");

    let mariadb = ServiceSpec {
        id: ServiceId(format!("site:{}/mariadb", spec.slug)),
        program: bins.mariadbd.clone(),
        args: vec![
            format!("--defaults-file={}", disp(&conf.join("mariadb/my.cnf"))),
            format!("--datadir={}", disp(&spec.site_root.join("db"))),
        ],
        cwd: spec.site_root.clone(),
        env: vec![],
        readiness: Readiness::TcpPort {
            host: loopback,
            port: spec.mariadb_port,
            timeout: Duration::from_secs(30),
        },
        restart: on_crash(),
        stop_timeout: Duration::from_secs(10),
    };

    let php = ServiceSpec {
        id: ServiceId(format!("site:{}/php-cgi", spec.slug)),
        program: bins.php_cgi.clone(),
        args: vec![
            "-b".into(),
            format!("127.0.0.1:{}", spec.php_port),
            "-c".into(),
            disp(&conf.join("php")),
        ],
        cwd: spec.site_root.clone(),
        env: vec![("PHP_FCGI_MAX_REQUESTS".into(), "0".into())],
        readiness: Readiness::TcpPort {
            host: loopback,
            port: spec.php_port,
            timeout: Duration::from_secs(15),
        },
        restart: on_crash(),
        stop_timeout: Duration::from_secs(5),
    };

    let nginx = ServiceSpec {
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
    };

    vec![mariadb, php, nginx]
}

/// nginx requires forward slashes in paths even on Windows.
pub(crate) fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Config-file generators (rendered to per-site `conf/`).
pub mod config {
    use super::{fwd, SiteSpec};

    /// Per-site nginx server block — FastCGI to a `php-cgi` worker (not php-fpm).
    pub fn render_nginx_site(spec: &SiteSpec) -> String {
        let app = fwd(&spec.site_root.join("app"));
        let logs = fwd(&spec.site_root.join("logs"));
        let mut s = String::new();
        s.push_str("# generated by WP Pond — do not edit\n");
        s.push_str("server {\n");
        s.push_str(&format!("    listen 127.0.0.1:{};\n", spec.http_port));
        s.push_str(&format!("    server_name {};\n", spec.domain));
        s.push_str(&format!("    root \"{app}\";\n"));
        s.push_str("    index index.php index.html;\n");
        s.push_str("    client_max_body_size 256M;\n\n");
        s.push_str(&format!("    access_log \"{logs}/nginx-access.log\";\n"));
        s.push_str(&format!("    error_log  \"{logs}/nginx-error.log\";\n\n"));
        s.push_str("    location / {\n");
        s.push_str("        try_files $uri $uri/ /index.php?$args;\n");
        s.push_str("    }\n\n");
        s.push_str("    location ~ \\.php$ {\n");
        s.push_str(&format!(
            "        fastcgi_pass   127.0.0.1:{};\n",
            spec.php_port
        ));
        s.push_str("        fastcgi_index  index.php;\n");
        s.push_str("        include        fastcgi_params;\n");
        s.push_str("        fastcgi_param  SCRIPT_FILENAME $document_root$fastcgi_script_name;\n");
        s.push_str("    }\n\n");
        s.push_str("    location ~ /\\.(?!well-known).* { deny all; }\n");
        s.push_str("}\n");
        s
    }

    /// php.ini for the php-cgi workers. Static-PHP builds compile extensions in,
    /// so no `extension=` lines are emitted (they would try to load shared modules).
    pub fn render_php_ini(spec: &SiteSpec) -> String {
        let mut s = String::new();
        s.push_str(&format!("; WP Pond php.ini for {}\n", spec.slug));
        s.push_str("; extensions (mysqli, mbstring, gd, curl, openssl, zip, exif, intl) are\n");
        s.push_str("; statically compiled into the bundled PHP and always enabled.\n");
        s.push_str("cgi.fix_pathinfo=1\n");
        s.push_str("cgi.force_redirect=0\n");
        s.push_str("upload_max_filesize=256M\n");
        s.push_str("post_max_size=256M\n");
        s.push_str("memory_limit=512M\n");
        s.push_str("max_execution_time=300\n");
        s.push_str("date.timezone=UTC\n");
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

    /// my.cnf for the per-site MariaDB instance (TCP on loopback + named pipe).
    pub fn render_my_cnf(spec: &SiteSpec) -> String {
        let datadir = fwd(&spec.site_root.join("db"));
        let mut s = String::new();
        s.push_str("[mysqld]\n");
        s.push_str(&format!("port={}\n", spec.mariadb_port));
        s.push_str(&format!("datadir=\"{datadir}\"\n"));
        s.push_str("bind-address=127.0.0.1\n");
        s.push_str("named_pipe=ON\n");
        s.push_str("lower_case_table_names=2\n");
        s.push_str("innodb_buffer_pool_size=256M\n");
        s.push_str("skip-name-resolve=ON\n");
        s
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
            php_version: "8.5.7".into(),
            db_version: "11.8.8".into(),
            db_name: "demo".into(),
            db_user: "wp".into(),
            db_pass: "secret".into(),
            http_port: 10000,
            mariadb_port: 13306,
            php_port: 19000,
        }
    }

    #[test]
    fn nginx_uses_fastcgi_with_forward_slashes() {
        let c = config::render_nginx_site(&spec());
        assert!(c.contains("fastcgi_pass   127.0.0.1:19000;"));
        assert!(c.contains("server_name demo.local;"));
        assert!(c.contains("D:/wppond/data/sites/demo/app")); // forward slashes
        assert!(!c.contains("D:\\wppond")); // the Windows root path was forward-slashed
        assert!(!c.contains("php-fpm"));
    }

    #[test]
    fn php_ini_has_no_extension_lines() {
        let c = config::render_php_ini(&spec());
        assert!(c.contains("cgi.fix_pathinfo=1"));
        assert!(!c.contains("extension="));
    }

    #[test]
    fn my_cnf_binds_loopback_with_named_pipe() {
        let c = config::render_my_cnf(&spec());
        assert!(c.contains("port=13306"));
        assert!(c.contains("bind-address=127.0.0.1"));
        assert!(c.contains("named_pipe=ON"));
        assert!(c.contains("D:/wppond/data/sites/demo/db"));
    }

    #[test]
    fn xdebug_off_by_default() {
        assert!(!config::render_xdebug_ini(false).contains("zend_extension"));
        assert!(config::render_xdebug_ini(true).contains("xdebug.mode=debug"));
    }

    #[test]
    fn service_specs_target_correct_ports_and_binaries() {
        let bins = Binaries {
            mariadbd: PathBuf::from("mariadbd.exe"),
            mariadb_install_db: PathBuf::from("mariadb-install-db.exe"),
            php_cgi: PathBuf::from("php-cgi.exe"),
            nginx: PathBuf::from("nginx.exe"),
        };
        let specs = build_service_specs(&spec(), &bins);
        assert_eq!(specs.len(), 3);
        // php-cgi binds its FastCGI port
        let php = specs.iter().find(|s| s.id.0.ends_with("/php-cgi")).unwrap();
        assert!(php.args.iter().any(|a| a == "127.0.0.1:19000"));
        assert_eq!(php.program, PathBuf::from("php-cgi.exe"));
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
