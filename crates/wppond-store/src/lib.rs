//! WP Pond metadata store.
//!
//! Per-site state lives in SQLite (rusqlite, bundled SQLite 3.x) because it is
//! relational, machine-mutated, and queried; the small human-edited global
//! config is TOML in [`wppond_core`]. See the plan, §2.

pub mod db;
pub mod error;
pub mod migrations;
pub mod models;
pub mod repo;

pub use db::Db;
pub use error::{Result, StoreError};
pub use models::{Blueprint, NewSite, Service, Site, SiteStatus};
