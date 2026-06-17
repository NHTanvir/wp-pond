//! The operations behind the (eventual) Tauri commands — the real orchestration
//! over the subsystem crates. The thin `#[tauri::command]` wrappers will call
//! straight into these.

use wppond_services::{Binaries, SiteRuntime, SiteSpec};
use wppond_store::{repo, NewSite, Site, SiteStatus};

use crate::dto::{CreateSiteOpts, SiteDto};
use crate::error::{CmdError, CmdResult};
use crate::state::AppState;

pub fn list_sites(state: &AppState) -> CmdResult<Vec<SiteDto>> {
    Ok(repo::sites::list_sites(&state.db)?
        .iter()
        .map(SiteDto::from)
        .collect())
}

pub fn delete_site(state: &AppState, id: i64) -> CmdResult<()> {
    repo::sites::delete_site(&state.db, id)?;
    Ok(())
}

/// Create a site record and issue its leaf certificate. Downloading runtimes,
/// initializing the datadir, starting services, and WP provisioning happen in
/// `start_site`/provisioning, which require the bundled binaries.
pub async fn create_site(state: &AppState, opts: &CreateSiteOpts) -> CmdResult<SiteDto> {
    let name = sanitize_slug(&opts.name);
    if name.is_empty() {
        return Err(CmdError::Validation("invalid site name".into()));
    }
    let domain = opts.domain.clone().unwrap_or_else(|| format!("{name}.local"));
    if repo::sites::get_site_by_domain(&state.db, &domain)?.is_some() {
        return Err(CmdError::Conflict(format!("domain {domain} already exists")));
    }

    let (http, https) = repo::ports::allocate_ports(
        &state.db,
        state.config.http_port_base,
        state.config.https_port_base,
    )
    .map_err(|_| CmdError::PortBusy)?;

    let php_version = opts
        .php_version
        .clone()
        .unwrap_or_else(|| state.config.default_php.clone());
    let site_root = state.paths.site_dir(&name);
    let new = NewSite {
        name: name.clone(),
        domain: domain.clone(),
        path: site_root.to_string_lossy().into_owned(),
        php_version,
        web_server: "nginx".into(),
        db_version: state.config.default_mariadb.clone(),
        db_name: name.clone(),
        http_port: http,
        https_port: https,
    };
    let site = repo::sites::create_site(&state.db, &new)?;

    // Issue the per-site leaf certificate signed by the local CA.
    state.ca.issue_leaf(&state.tls_paths, &domain)?;

    Ok(SiteDto::from(&site))
}

pub async fn start_site(state: &AppState, id: i64) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    repo::sites::update_site_status(&state.db, id, SiteStatus::Starting)?;

    let bins = resolve_binaries(state, &site);
    let rt = SiteRuntime::new(build_site_spec(state, &site));
    if let Err(e) = rt.start(&state.supervisor, &bins).await {
        let _ = repo::sites::update_site_status(&state.db, id, SiteStatus::Error);
        return Err(e.into());
    }

    repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
    let updated = repo::sites::get_site(&state.db, id)?.unwrap();
    Ok(SiteDto::from(&updated))
}

pub async fn stop_site(state: &AppState, id: i64) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let rt = SiteRuntime::new(build_site_spec(state, &site));
    rt.stop(&state.supervisor).await?;
    repo::sites::update_site_status(&state.db, id, SiteStatus::Stopped)?;
    let updated = repo::sites::get_site(&state.db, id)?.unwrap();
    Ok(SiteDto::from(&updated))
}

fn resolve_binaries(state: &AppState, site: &Site) -> Binaries {
    let php = state.paths.php_dir(&site.php_version);
    let mariadb = state.paths.mariadb_dir(&site.db_version);
    let nginx = state.paths.nginx_dir(&state.config.default_nginx);
    Binaries {
        mariadbd: mariadb.join("bin").join("mariadbd.exe"),
        mariadb_install_db: mariadb.join("bin").join("mariadb-install-db.exe"),
        php_cgi: php.join("php-cgi.exe"),
        nginx: nginx.join("nginx.exe"),
    }
}

fn build_site_spec(state: &AppState, site: &Site) -> SiteSpec {
    SiteSpec {
        slug: site.name.clone(),
        domain: site.domain.clone(),
        site_root: state.paths.site_dir(&site.name),
        php_version: site.php_version.clone(),
        db_version: site.db_version.clone(),
        db_name: site.db_name.clone(),
        db_user: "wp".into(),
        db_pass: "wp".into(),
        http_port: site.http_port,
        mariadb_port: site.http_port.wrapping_add(2000),
        php_port: site.http_port.wrapping_add(1000),
    }
}

fn sanitize_slug(s: &str) -> String {
    let collapsed: String = s
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    collapsed.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_sanitized() {
        assert_eq!(sanitize_slug("My Site!"), "my-site");
        assert_eq!(sanitize_slug("  Hello_World  "), "hello-world");
        assert_eq!(sanitize_slug("a.b.c"), "a-b-c");
        assert_eq!(sanitize_slug("---"), "");
    }
}
