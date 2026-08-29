//! The shared application state: one handle graph wiring every subsystem.

use anyhow::Result;
use wppond_core::{GlobalConfig, Paths};
use wppond_router::NginxRouter;
use wppond_runtime::RuntimeManager;
use wppond_store::Db;
use wppond_supervisor::Supervisor;
use wppond_tls::{Ca, TlsPaths};

pub struct AppState {
    pub paths: Paths,
    pub config: GlobalConfig,
    pub db: Db,
    pub runtime: RuntimeManager,
    pub supervisor: Supervisor,
    pub tls_paths: TlsPaths,
    pub ca: Ca,
    pub router: NginxRouter,
}

impl AppState {
    /// Resolve paths, open the store, ensure the local CA, and wire subsystems.
    pub fn init() -> Result<Self> {
        let paths = Paths::discover()?;
        paths.ensure_all()?;
        let config = GlobalConfig::load(&paths.global_config())?;
        if !paths.global_config().exists() {
            config.save(&paths.global_config())?;
        }
        let db = Db::open(&paths.db_path())?;
        let runtime = RuntimeManager::new(paths.data_dir().to_path_buf())?;
        let supervisor = Supervisor::new();
        let tls_paths = TlsPaths::new(paths.ca_dir());
        let ca = Ca::ensure_ca(&tls_paths)?;
        let nginx_exe = paths
            .nginx_dir(&config.default_nginx)
            .join(wppond_services::exe_name("nginx"));
        let router = NginxRouter::new(nginx_exe, paths.router_dir());
        Ok(Self {
            paths,
            config,
            db,
            runtime,
            supervisor,
            tls_paths,
            ca,
            router,
        })
    }
}
