use std::path::PathBuf;

/// The error type shared across WP Pond core operations.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("config serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("path not found: {0}")]
    PathNotFound(PathBuf),
    #[error("could not resolve platform project directories")]
    NoProjectDirs,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;
