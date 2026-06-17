//! The front router. MVP is bundled nginx on 80/443; the engine depends only on
//! the [`Router`] trait so an in-process hyper/pingora router can swap in later.
//! Phase 0 contract; nginx impl in Phase 2. See plan §8.
#![allow(dead_code, unused_variables)]

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouterMode {
    /// nginx on 80/443, `*.local` → per-site backends, TLS terminated here.
    SiteDomains,
    /// Fallback when 80/443 are busy: `localhost:<port>`, HTTPS unavailable.
    LocalhostPort,
}

/// One active site the router must serve, sourced from the metadata store.
#[derive(Debug, Clone)]
pub struct SiteRoute {
    pub site_id: i64,
    pub server_name: String,
    pub upstream_host: String,
    pub upstream_http_port: u16,
    pub leaf_cert_path: PathBuf,
    pub leaf_key_path: PathBuf,
    pub localhost_http_port: u16,
}

#[derive(Debug, thiserror::Error)]
pub enum RouterError {
    #[error("ports 80/443 occupied")]
    PortsOccupied,
    #[error("nginx reload failed: {0}")]
    NginxReload(String),
    #[error("config generation failed: {0}")]
    ConfigGen(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// The swap-in seam. The engine holds `Box<dyn Router>` and never references a
/// concrete implementation.
#[async_trait::async_trait]
pub trait Router: Send + Sync {
    async fn start(&self, mode: RouterMode, routes: &[SiteRoute]) -> Result<RouterMode, RouterError>;
    async fn sync(&self, routes: &[SiteRoute]) -> Result<(), RouterError>;
    async fn stop(&self) -> Result<(), RouterError>;
    /// Hostnames that must resolve to loopback (handed to the hosts helper).
    fn required_hostnames(&self, routes: &[SiteRoute]) -> Vec<String>;
    fn site_url(&self, route: &SiteRoute, mode: RouterMode) -> String;
}

/// Render the front-router `nginx.conf` from the active routes.
pub fn render_router_conf(routes: &[SiteRoute]) -> Result<String, RouterError> {
    todo!("emit per-route :80 redirect + :443 ssl proxy blocks (plan §8)")
}

/// Bind-test 80 and 443; returns [`RouterMode::LocalhostPort`] if either is occupied.
pub async fn detect_router_mode() -> RouterMode {
    use std::net::TcpListener;
    let free_80 = TcpListener::bind(("127.0.0.1", 80)).is_ok();
    let free_443 = TcpListener::bind(("127.0.0.1", 443)).is_ok();
    if free_80 && free_443 {
        RouterMode::SiteDomains
    } else {
        RouterMode::LocalhostPort
    }
}
