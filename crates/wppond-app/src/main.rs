//! wppond-app — the WP Pond desktop application.
//!
//! This binary wires every subsystem into [`state::AppState`] and exposes the
//! operations in [`ops`] (create/list/start/stop sites). The Tauri 2 WebView
//! shell — thin `#[tauri::command]` wrappers over `ops`, the event bus, and the
//! window — is layered on top in the GUI build (plan §10); for now the binary
//! is a headless runner so the whole engine compiles and is testable.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dto;
mod error;
mod ops;
mod state;

use anyhow::Result;

fn main() -> Result<()> {
    let state = state::AppState::init()?;
    let _guard = wppond_core::logging::init(&state.paths.log_dir())?;
    tracing::info!(data = %state.paths.data_dir().display(), "WP Pond engine initialized");

    match std::env::args().nth(1).as_deref() {
        Some("list") => {
            for s in ops::list_sites(&state)? {
                println!("{:<20} {:<26} {}", s.name, s.domain, s.status);
            }
        }
        _ => {
            println!(
                "WP Pond {} — engine initialized at {}",
                env!("CARGO_PKG_VERSION"),
                state.paths.data_dir().display()
            );
            println!("(the Tauri GUI shell is layered on this engine — see plan §10)");
        }
    }
    Ok(())
}
