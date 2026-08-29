use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;

/// How the front router exposes sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouterMode {
    /// nginx on 80/443 maps `*.local` to per-site backends with trusted TLS.
    #[default]
    SiteDomains,
    /// Fallback when 80/443 are occupied: `localhost:<port>` (HTTPS unavailable).
    Localhost,
}

/// The small, human-editable global configuration (TOML).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub router_mode: RouterMode,
    pub default_php: String,
    pub default_mariadb: String,
    pub default_nginx: String,
    pub mailpit_smtp_port: u16,
    pub mailpit_ui_port: u16,
    pub http_port_base: u16,
    pub https_port_base: u16,
}

/// nginx ships an official Windows binary for 1.30.2; on Linux we use the
/// statically linked builds, whose 1.30.x line starts at 1.30.3.
#[cfg(windows)]
pub const DEFAULT_NGINX: &str = "1.30.2";
#[cfg(not(windows))]
pub const DEFAULT_NGINX: &str = "1.30.4";

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            router_mode: RouterMode::SiteDomains,
            default_php: "8.5.5".into(),
            default_mariadb: "11.8.8".into(),
            default_nginx: DEFAULT_NGINX.into(),
            mailpit_smtp_port: 1025,
            mailpit_ui_port: 8025,
            http_port_base: 10000,
            https_port_base: 20000,
        }
    }
}

impl GlobalConfig {
    /// Load from TOML; return defaults if the file does not exist.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }

    /// Serialize to TOML, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrips_through_toml() {
        let c = GlobalConfig::default();
        let text = toml::to_string_pretty(&c).unwrap();
        let back: GlobalConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.default_php, c.default_php);
        assert_eq!(back.router_mode, c.router_mode);
        assert_eq!(back.https_port_base, c.https_port_base);
    }

    #[test]
    fn load_missing_file_yields_default() {
        let p = std::env::temp_dir().join("wppond-no-such-config-xyz.toml");
        let _ = std::fs::remove_file(&p);
        let c = GlobalConfig::load(&p).unwrap();
        assert_eq!(c.default_nginx, DEFAULT_NGINX);
    }
}
