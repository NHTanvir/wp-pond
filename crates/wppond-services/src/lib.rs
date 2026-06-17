//! Per-site service configuration and lifecycle: render config, provision, and
//! drive MariaDB → php-cgi → nginx. PHP runs as `php-cgi.exe` FastCGI workers
//! (no php-fpm on Windows). Phase 0 contract; bodies land in Phase 1. Plan §5.
#![allow(dead_code, unused_variables)]

use std::path::PathBuf;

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

    pub async fn start(&self) -> Result<(), ServiceError> {
        todo!("provision -> render -> mariadb -> php-cgi -> nginx, health-gated (plan §5)")
    }

    pub async fn stop(&self) -> Result<(), ServiceError> {
        todo!("reverse graceful stop, then drop the Job handle (plan §5)")
    }
}

/// Config-file generators (rendered to per-site `conf/`).
pub mod config {
    use super::SiteSpec;

    /// Per-site nginx server block — FastCGI to php-cgi (not php-fpm).
    pub fn render_nginx_site(spec: &SiteSpec) -> String {
        todo!("plan §5")
    }

    /// php.ini for the php-cgi workers.
    pub fn render_php_ini(spec: &SiteSpec) -> String {
        todo!("plan §5")
    }

    /// my.cnf for the per-site MariaDB instance (named pipe + TCP on 127.0.0.1).
    pub fn render_my_cnf(spec: &SiteSpec) -> String {
        todo!("plan §5")
    }
}
