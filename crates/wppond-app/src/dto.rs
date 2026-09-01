//! Data-transfer objects serialized to the frontend (camelCase).

use serde::{Deserialize, Serialize};
use wppond_store::Site;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteDto {
    pub id: i64,
    pub name: String,
    pub domain: String,
    pub php_version: String,
    pub db_engine: String,
    pub db_version: String,
    pub web_server: String,
    pub status: String,
    pub url: String,
    pub admin_url: String,
    pub https: bool,
    pub xdebug_enabled: bool,
    pub created_at: String,
    pub wp_version: String,
    /// Anything that stands between this site and its URL working — a missing
    /// hosts entry, a front proxy that could not bind 443. Empty is the happy
    /// path; the UI shows these as a banner rather than a toast that vanishes.
    pub warnings: Vec<String>,
}

impl From<&Site> for SiteDto {
    fn from(s: &Site) -> Self {
        let scheme = if s.https { "https" } else { "http" };
        let url = format!("{scheme}://{}", s.domain);
        SiteDto {
            id: s.id,
            name: s.name.clone(),
            domain: s.domain.clone(),
            php_version: s.php_version.clone(),
            db_engine: s.db_engine.clone(),
            db_version: s.db_version.clone(),
            web_server: s.web_server.clone(),
            status: s.status.as_str().to_string(),
            admin_url: format!("{url}/wp-admin"),
            url,
            https: s.https,
            xdebug_enabled: s.xdebug_enabled,
            created_at: s.created_at.clone(),
            wp_version: "\u{2014}".to_string(),
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSiteOpts {
    pub name: String,
    pub domain: Option<String>,
    pub php_version: Option<String>,
    pub wp_version: Option<String>,
    pub title: String,
    pub admin_user: String,
    pub admin_password: String,
    pub admin_email: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use wppond_store::SiteStatus;

    fn site() -> Site {
        Site {
            id: 7,
            name: "demo".into(),
            domain: "demo.local".into(),
            path: "x".into(),
            php_version: "8.5.5".into(),
            web_server: "nginx".into(),
            db_engine: "mariadb".into(),
            db_version: "11.8.8".into(),
            db_name: "demo".into(),
            http_port: 10000,
            https_port: 20000,
            https: false,
            status: SiteStatus::Running,
            xdebug_enabled: false,
            created_at: "2026-06-14T00:00:00Z".into(),
            updated_at: "2026-06-14T00:00:00Z".into(),
        }
    }

    #[test]
    fn dto_maps_urls_and_status() {
        // A site is http until its owner turns https on.
        let d = SiteDto::from(&site());
        assert_eq!(d.url, "http://demo.local");
        assert_eq!(d.admin_url, "http://demo.local/wp-admin");
        assert_eq!(d.status, "running");
        assert!(!d.https);

        let mut with_tls = site();
        with_tls.https = true;
        let d = SiteDto::from(&with_tls);
        assert_eq!(d.url, "https://demo.local");
        assert!(d.https);
        assert_eq!(d.db_version, "11.8.8");
        assert_eq!(d.web_server, "nginx");
        assert!(!d.xdebug_enabled);
    }
}
