//! wppond-app — the WP Pond desktop application.
//!
//! Phase 0 scaffold: it resolves the on-disk layout, initializes logging, loads
//! (and first-run writes) the global config, and opens the metadata store. The
//! Tauri 2 GUI — `#[tauri::command]` handlers, the event bus, and the WebView —
//! is wired in Phase 3 (plan §10); `tauri.conf.json` and `ui/` are committed as
//! scaffolding for that work.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::Result;
use wppond_core::{GlobalConfig, Paths};

fn main() -> Result<()> {
    let paths = Paths::discover()?;
    paths.ensure_all()?;
    let _guard = wppond_core::logging::init(&paths.log_dir())?;

    let config_path = paths.global_config();
    let cfg = GlobalConfig::load(&config_path)?;
    if !config_path.exists() {
        cfg.save(&config_path)?; // materialize a default config on first run
    }

    let _db = wppond_store::Db::open(&paths.db_path())?;

    tracing::info!(data = %paths.data_dir().display(), "WP Pond environment initialized");
    println!(
        "WP Pond {} — environment initialized at {}",
        env!("CARGO_PKG_VERSION"),
        paths.data_dir().display()
    );
    println!("(the Tauri GUI is wired in Phase 3 — see the implementation plan, §10)");
    Ok(())
}
