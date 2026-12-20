//! The shared application state: one handle graph wiring every subsystem.

use anyhow::Result;
use wppond_core::{GlobalConfig, Paths};
use wppond_router::NginxRouter;
use wppond_runtime::RuntimeManager;
use wppond_store::Db;
use wppond_supervisor::Supervisor;
use wppond_tls::{Ca, TlsPaths};

/// How far along a long operation is.
///
/// Acquiring a runtime is the slow part of most commands — a PHP bundle is
/// ~80 packages, MySQL is 66 MB — and with no report of it the app looked
/// stuck for the duration even once it had stopped actually blocking.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    /// What is being done, in words: "Downloading", "Stopping", "Now running".
    /// A long operation is a sequence of these, so the window can say what is
    /// happening rather than showing one message and then nothing for a minute.
    pub action: String,
    /// What it is being done to: "PHP 7.3.31", or the site's name.
    pub label: String,
    /// 0-100, when the total is known.
    pub percent: Option<u8>,
    /// Whether this is the last event for this label.
    pub done: bool,
}

/// Where progress is sent. The GUI forwards to the webview, the CLI prints it,
/// and anything else may leave it unset.
type ProgressSink = Box<dyn Fn(ProgressEvent) + Send + Sync>;

pub struct AppState {
    pub paths: Paths,
    pub config: GlobalConfig,
    pub db: Db,
    pub runtime: RuntimeManager,
    pub supervisor: Supervisor,
    pub tls_paths: TlsPaths,
    pub ca: Ca,
    pub router: NginxRouter,
    progress: std::sync::RwLock<Option<ProgressSink>>,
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
        // The same cache the version pickers fill, so a release is installed
        // from the file name the picker found it under.
        let runtime = RuntimeManager::new(paths.data_dir().to_path_buf())?
            .with_cache_dir(paths.cache_dir().to_path_buf());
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
            progress: std::sync::RwLock::new(None),
        })
    }

    /// Send progress somewhere. Set once, at start-up, by whatever is driving.
    pub fn on_progress(&self, sink: impl Fn(ProgressEvent) + Send + Sync + 'static) {
        if let Ok(mut slot) = self.progress.write() {
            *slot = Some(Box::new(sink));
        }
    }

    /// Report progress, if anyone is listening.
    pub(crate) fn report(&self, event: ProgressEvent) {
        if let Ok(slot) = self.progress.read() {
            if let Some(sink) = slot.as_ref() {
                sink(event);
            }
        }
    }
}
