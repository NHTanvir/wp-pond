//! The WP Pond engine: everything the desktop app does, minus the window.
//!
//! Exposed as a library so the same code paths the GUI calls can be driven
//! headlessly — by the CLI, and by anyone verifying that a version switch
//! actually works without clicking through a window.

pub mod access;
pub mod dto;
pub mod elevate;
pub mod error;
pub mod lock;
pub mod ops;
pub mod state;

pub use error::{CmdError, CmdResult};
pub use lock::{InstanceLock, LockError};
pub use state::{AppState, ProgressEvent};
