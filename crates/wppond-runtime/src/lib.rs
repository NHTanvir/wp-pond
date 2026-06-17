//! Download-on-demand manager for the bundled runtimes (PHP, MariaDB, nginx,
//! WP-CLI, …): fetch → verify sha256 → extract → cache by version. See plan §3.
//!
//! Phase 0 defines the public contract; bodies are filled in Phase 1.
#![allow(dead_code, unused_variables)]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tool {
    Php,
    MariaDb,
    Nginx,
    WpCli,
    Mailpit,
    Adminer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    WindowsX64,
    MacArm64,
    MacX64,
    LinuxX64,
}

/// Single-file artifacts (`Raw*`) are copied into place rather than extracted.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum ArchiveKind {
    Zip,
    TarGz,
    RawExe,
    RawPhar,
    RawPhp,
}

/// A pinned, checksummed download spec (one row of the embedded manifest).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub tool: Tool,
    pub version: String,
    pub platform: Platform,
    pub url: String,
    pub sha256: String,
    pub size: Option<u64>,
    pub kind: ArchiveKind,
    pub strip_prefix: Option<String>,
    pub exe_rel: String,
    pub license_files: Vec<String>,
}

/// Progress events emitted while acquiring a runtime.
#[derive(Debug, Clone)]
pub enum Progress {
    Started { tool: Tool, version: String, total: Option<u64> },
    Bytes { tool: Tool, downloaded: u64, total: Option<u64> },
    Verifying { tool: Tool },
    Extracting { tool: Tool },
    Done { tool: Tool, path: PathBuf },
    Failed { tool: Tool, error: String },
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("checksum mismatch for {name}: expected {expected}, got {got}")]
    Checksum { name: String, expected: String, got: String },
    #[error("no manifest entry for {0:?} {1}")]
    NotFound(Tool, String),
    #[error("{0}")]
    Other(String),
}

/// Acquires and caches bundled runtimes under `<data>/runtimes/<tool>/<version>`.
pub struct RuntimeManager {
    data_root: PathBuf,
}

impl RuntimeManager {
    pub fn new(data_root: PathBuf) -> Result<Self, RuntimeError> {
        Ok(Self { data_root })
    }

    /// Ensure `tool@ver` is installed (idempotent via a `.complete` sentinel),
    /// returning the path to its primary executable.
    pub async fn ensure(
        &self,
        tool: Tool,
        ver: &str,
        platform: Platform,
    ) -> Result<PathBuf, RuntimeError> {
        todo!("download -> verify sha256 -> extract -> atomic rename into place (plan §3)")
    }

    /// Path to an already-installed tool, if present.
    pub fn resolve(&self, tool: Tool, ver: &str) -> Option<PathBuf> {
        None
    }
}

/// On Windows there is no php-fpm; the stack must use `php-cgi.exe` FastCGI.
pub enum PhpSapi {
    FpmUnix(PathBuf),
    CgiWindows(PathBuf),
}

pub fn select_php_sapi(install_dir: &Path, platform: Platform) -> Result<PhpSapi, RuntimeError> {
    match platform {
        Platform::WindowsX64 => Ok(PhpSapi::CgiWindows(install_dir.join("php-cgi.exe"))),
        _ => Ok(PhpSapi::FpmUnix(install_dir.join("sbin").join("php-fpm"))),
    }
}
