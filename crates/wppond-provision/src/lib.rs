//! WordPress provisioning: drive the bundled WP-CLI phar with the bundled PHP
//! CLI against the bundled MariaDB. Every WP-CLI call runs with `XDEBUG_MODE=off`
//! to avoid nesting fatals. Phase 0 contract; impl in Phase 3. See plan §9.
#![allow(dead_code, unused_variables)]

use std::path::PathBuf;

pub const WP_LATEST_ZIP: &str = "https://wordpress.org/latest.zip";
pub const WP_VERSION_CHECK: &str = "https://api.wordpress.org/core/version-check/1.7/";
pub const WP_STABLE_CHECK: &str = "https://api.wordpress.org/core/stable-check/1.0/";
pub const WP_SALT_API: &str = "https://api.wordpress.org/secret-key/1.1/salt/";

/// Versioned core download — host is `wordpress.org` (not `downloads.wordpress.org`).
pub fn versioned_zip_url(ver: &str) -> String {
    format!("https://wordpress.org/wordpress-{ver}.zip")
}
pub fn versioned_sha1_url(ver: &str) -> String {
    format!("{}.sha1", versioned_zip_url(ver))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionStep {
    Download,
    Extract,
    Config,
    DbCreate,
    CoreInstall,
    MagicLoginPlugin,
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("download failed: {0}")]
    Download(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("wp-cli step {step:?} failed (exit {code}): {stderr}")]
    WpCli { step: ProvisionStep, code: i32, stderr: String },
    #[error("database unreachable at {0}")]
    DbUnreachable(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct SiteSpec {
    pub slug: String,
    pub url: String,
    pub site_path: PathBuf,
    pub wp_version: String,
    pub locale: Option<String>,
    pub db_name: String,
    pub db_user: String,
    pub db_pass: String,
    /// Must be `127.0.0.1:<port>`, never `localhost` (bundled MariaDB is TCP).
    pub db_host: String,
    pub db_prefix: String,
    pub admin_user: String,
    pub admin_password: String,
    pub admin_email: String,
    pub title: String,
}

/// Provisions a WordPress install using bundled binaries only.
pub struct Provisioner {
    php_bin: PathBuf,
    wp_phar: PathBuf,
    cache_dir: PathBuf,
}

impl Provisioner {
    pub fn new(php_bin: PathBuf, wp_phar: PathBuf, cache_dir: PathBuf) -> Self {
        Self { php_bin, wp_phar, cache_dir }
    }

    /// core download → config create → db create → core install (plan §9).
    pub async fn create_site(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        todo!("run the WP-CLI sequence with XDEBUG_MODE=off; rollback on failure (plan §9)")
    }

    /// Mint a single-use admin login URL via a dropped mu-plugin.
    pub async fn magic_login_url(&self, spec: &SiteSpec, user: &str) -> Result<String, ProvisionError> {
        todo!("plan §9")
    }
}
