use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{fmt, EnvFilter};

use crate::error::Result;

/// Initialize tracing: a daily-rolling log file in `log_dir`, filtered by the
/// `WPPOND_LOG` environment variable (default `info`).
///
/// The returned [`WorkerGuard`] must be held for the lifetime of the process,
/// otherwise buffered log lines may be dropped on exit.
pub fn init(log_dir: &Path) -> Result<WorkerGuard> {
    std::fs::create_dir_all(log_dir)?;
    let file_appender = tracing_appender::rolling::daily(log_dir, "wppond.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let filter = EnvFilter::try_from_env("WPPOND_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = fmt()
        .with_env_filter(filter)
        .with_writer(non_blocking)
        .with_ansi(false)
        .finish();

    // Ignore the error if a global subscriber was already installed (e.g. in tests).
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(guard)
}
