use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::error::{CoreError, Result};

/// Single source of truth for every path WP Pond touches on disk.
///
/// Resolved on Windows under `%APPDATA%\codexpert\wppond` (data/config) and
/// `%LOCALAPPDATA%\codexpert\wppond` (cache). See the plan, §1.
#[derive(Debug, Clone)]
pub struct Paths {
    data: PathBuf,
    config: PathBuf,
    cache: PathBuf,
}

impl Paths {
    /// Resolve platform directories via `ProjectDirs::from("io","codexpert","wppond")`.
    pub fn discover() -> Result<Self> {
        let dirs =
            ProjectDirs::from("io", "codexpert", "wppond").ok_or(CoreError::NoProjectDirs)?;
        Ok(Self {
            data: dirs.data_dir().to_path_buf(),
            config: dirs.config_dir().to_path_buf(),
            cache: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Construct with explicit roots — used by tests (see `WPPOND_HOSTS_PATH`-style overrides).
    pub fn with_roots(data: PathBuf, config: PathBuf, cache: PathBuf) -> Self {
        Self {
            data,
            config,
            cache,
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data
    }
    pub fn config_dir(&self) -> &Path {
        &self.config
    }
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    // --- runtimes cache (downloaded, checksummed binaries) ---
    pub fn runtimes_dir(&self) -> PathBuf {
        self.data.join("runtimes")
    }
    pub fn php_dir(&self, ver: &str) -> PathBuf {
        self.runtimes_dir().join("php").join(ver)
    }
    pub fn mariadb_dir(&self, ver: &str) -> PathBuf {
        self.runtimes_dir().join("mariadb").join(ver)
    }
    pub fn mysql_dir(&self, ver: &str) -> PathBuf {
        self.runtimes_dir().join("mysql").join(ver)
    }
    pub fn nginx_dir(&self, ver: &str) -> PathBuf {
        self.runtimes_dir().join("nginx").join(ver)
    }
    pub fn apache_dir(&self, ver: &str) -> PathBuf {
        self.runtimes_dir().join("apache").join(ver)
    }
    pub fn mailpit_dir(&self) -> PathBuf {
        self.runtimes_dir().join("mailpit")
    }
    pub fn wpcli_phar(&self) -> PathBuf {
        self.runtimes_dir().join("wp-cli").join("wp-cli.phar")
    }
    pub fn downloads_dir(&self) -> PathBuf {
        self.cache.join("downloads")
    }

    // --- per-site directories ---
    pub fn sites_dir(&self) -> PathBuf {
        self.data.join("sites")
    }
    pub fn site_dir(&self, name: &str) -> PathBuf {
        self.sites_dir().join(name)
    }
    pub fn site_app(&self, name: &str) -> PathBuf {
        self.site_dir(name).join("app")
    }
    pub fn site_db(&self, name: &str) -> PathBuf {
        self.site_dir(name).join("db")
    }
    pub fn site_conf(&self, name: &str) -> PathBuf {
        self.site_dir(name).join("conf")
    }
    pub fn site_certs(&self, name: &str) -> PathBuf {
        self.site_dir(name).join("certs")
    }
    pub fn site_logs(&self, name: &str) -> PathBuf {
        self.site_dir(name).join("logs")
    }

    // --- CA, router, db, config, logs ---
    pub fn ca_dir(&self) -> PathBuf {
        self.data.join("ca")
    }
    pub fn ca_cert(&self) -> PathBuf {
        self.ca_dir().join("rootCA.pem")
    }
    pub fn ca_key(&self) -> PathBuf {
        self.ca_dir().join("rootCA-key.pem")
    }
    pub fn router_dir(&self) -> PathBuf {
        self.data.join("run").join("router")
    }
    pub fn db_path(&self) -> PathBuf {
        self.data.join("wppond.sqlite3")
    }
    pub fn global_config(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    pub fn log_dir(&self) -> PathBuf {
        self.data.join("logs")
    }

    /// Create every fixed directory. Idempotent.
    pub fn ensure_all(&self) -> Result<()> {
        let dirs = [
            self.data.clone(),
            self.config.clone(),
            self.cache.clone(),
            self.runtimes_dir(),
            self.downloads_dir(),
            self.sites_dir(),
            self.ca_dir(),
            self.router_dir(),
            self.log_dir(),
        ];
        for d in &dirs {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_all_is_idempotent() {
        let base = std::env::temp_dir().join(format!("wppond-paths-{}", std::process::id()));
        let p = Paths::with_roots(base.join("data"), base.join("config"), base.join("cache"));
        p.ensure_all().unwrap();
        p.ensure_all().unwrap(); // second call must not error
        assert!(p.runtimes_dir().exists());
        assert!(p.ca_dir().exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
