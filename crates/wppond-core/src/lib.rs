//! WP Pond shared foundation.
//!
//! Owns the cross-cutting concerns every other crate builds on: the on-disk
//! [`Paths`] layout, the human-editable [`GlobalConfig`], the [`CoreError`]
//! type, and [`logging`] initialization. See the implementation plan, §1.

pub mod config;
pub mod error;
pub mod logging;
pub mod paths;

pub use config::{GlobalConfig, RouterMode};
pub use error::{CoreError, Result};
pub use paths::Paths;
