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

    /// Where an operation keeps intermediate files that hold site data.
    pub fn staging_dir(&self) -> PathBuf {
        self.cache.join("staging")
    }

    /// Create a fresh directory under [`Self::staging_dir`] for one operation.
    ///
    /// Not the system temp dir: on Linux `/tmp` is shared by every user, so a
    /// fixed name there can be pre-created as a symlink by someone else, and a
    /// file written with the default umask is readable by all of them. What
    /// goes in here is a whole site, database and wp-config included. The
    /// directory is created, never reused, so a path that already exists is an
    /// error rather than something to write into, and on Unix only the owner
    /// can enter it.
    pub fn new_staging_dir(&self, tag: &str) -> Result<PathBuf> {
        let parent = self.staging_dir();
        std::fs::create_dir_all(&parent)?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let dir = parent.join(format!("{tag}-{}-{nanos}", std::process::id()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        #[cfg(not(unix))]
        std::fs::create_dir(&dir)?;
        Ok(dir)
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

    #[test]
    fn staging_dirs_are_fresh_and_private() {
        let base = std::env::temp_dir().join(format!("wppond-staging-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let p = Paths::with_roots(base.join("data"), base.join("config"), base.join("cache"));

        let a = p.new_staging_dir("clone-1").unwrap();
        let b = p.new_staging_dir("clone-1").unwrap();
        assert_ne!(a, b, "two clones of one site must not share a directory");
        assert!(a.starts_with(p.staging_dir()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&a).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode, 0o700,
                "other users must not be able to read the site copy"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
