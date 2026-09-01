use serde::{Deserialize, Serialize};

/// Lifecycle status of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SiteStatus {
    Stopped,
    Starting,
    Running,
    Error,
}

impl SiteStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SiteStatus::Stopped => "stopped",
            SiteStatus::Starting => "starting",
            SiteStatus::Running => "running",
            SiteStatus::Error => "error",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "starting" => SiteStatus::Starting,
            "running" => SiteStatus::Running,
            "error" => SiteStatus::Error,
            _ => SiteStatus::Stopped,
        }
    }
}

/// A persisted site row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Site {
    pub id: i64,
    pub name: String,
    pub domain: String,
    pub path: String,
    pub php_version: String,
    pub web_server: String,
    /// `mariadb` or `mysql`.
    pub db_engine: String,
    pub db_version: String,
    pub db_name: String,
    pub http_port: u16,
    pub https_port: u16,
    /// Served over HTTPS. Off for a new site: nothing should have to be trusted
    /// before a site will load at all.
    pub https: bool,
    pub status: SiteStatus,
    pub xdebug_enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Fields required to insert a new site (id/status/timestamps are assigned by the DB).
#[derive(Debug, Clone)]
pub struct NewSite {
    pub name: String,
    pub domain: String,
    pub path: String,
    pub php_version: String,
    pub web_server: String,
    pub db_engine: String,
    pub db_version: String,
    pub db_name: String,
    pub http_port: u16,
    pub https_port: u16,
    pub https: bool,
}

/// A supervised service belonging to a site.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub id: i64,
    pub site_id: i64,
    pub kind: String,
    pub pid: Option<u32>,
    pub port: Option<u16>,
    pub status: String,
}

/// A reusable site template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blueprint {
    pub id: i64,
    pub name: String,
    pub php_version: String,
    pub wp_version: String,
    pub plugins_json: String,
    pub settings_json: String,
}
