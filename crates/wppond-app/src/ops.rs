//! The operations behind the (eventual) Tauri commands — the real orchestration
//! over the subsystem crates. The thin `#[tauri::command]` wrappers will call
//! straight into these.

use wppond_services::{Binaries, SiteRuntime, SiteSpec};
use wppond_store::{repo, NewSite, Site, SiteStatus};

use crate::access::{self, SiteAccess};
use crate::dto::{CreateSiteOpts, SiteDto};
use crate::error::{CmdError, CmdResult};
use crate::state::AppState;

/// Run blocking work — a download, an archive extraction — without stalling the
/// async runtime.
///
/// The runtime crate is synchronous on purpose (no async HTTP stack), so calling
/// it directly from a command holds a runtime worker for as long as the download
/// takes. With every Tauri command sharing those workers, moving WordPress
/// between versions or fetching a PHP release froze the window until it
/// finished. `block_in_place` hands this worker's other tasks to a sibling
/// thread for the duration.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}

/// Acquire a bundled runtime, off the async path.
fn ensure_tool(
    state: &AppState,
    tool: wppond_runtime::Tool,
    version: &str,
) -> CmdResult<std::path::PathBuf> {
    let label = format!("{} {version}", tool_name(tool));
    // Whether anything was actually fetched. A runtime is acquired on every
    // start, and almost every one of those is a cache hit that does no work —
    // announcing "Downloaded nginx 1.30.4" each time a site starts described a
    // download that never happened, and made a cached start look like it was
    // pulling the whole runtime down again.
    let downloaded = std::sync::atomic::AtomicBool::new(false);
    let result = blocking(|| {
        let mut report = throttled_progress(state, &label);
        state.runtime.ensure(
            tool,
            version,
            wppond_runtime::Platform::current(),
            |done, total| {
                downloaded.store(true, std::sync::atomic::Ordering::Relaxed);
                report(done, total);
            },
        )
    });
    if downloaded.load(std::sync::atomic::Ordering::Relaxed) {
        state.report(crate::state::ProgressEvent {
            action: "Downloaded".into(),
            label,
            percent: None,
            done: true,
        });
    }
    Ok(result?)
}

/// Report one stage of a long operation.
///
/// Switching a version is a sequence of slow steps — fetching a runtime,
/// stopping services, migrating data, starting again — and only the first of
/// them used to be visible. Everything after it looked like nothing happening,
/// and then the operation was suddenly over. Stages carry no percentage: an
/// invented one is worse than none.
fn step(state: &AppState, action: &str, label: impl Into<String>) {
    state.report(crate::state::ProgressEvent {
        action: action.to_string(),
        label: label.into(),
        percent: None,
        done: false,
    });
}

/// The closing event of a long operation: what the site is now running. The
/// window stops showing progress and says this instead.
fn step_done(state: &AppState, action: &str, label: impl Into<String>) {
    state.report(crate::state::ProgressEvent {
        action: action.to_string(),
        label: label.into(),
        percent: None,
        done: true,
    });
}

fn tool_name(tool: wppond_runtime::Tool) -> &'static str {
    match tool {
        wppond_runtime::Tool::Php => "PHP",
        wppond_runtime::Tool::MariaDb => "MariaDB",
        wppond_runtime::Tool::MySql => "MySQL",
        wppond_runtime::Tool::Nginx => "nginx",
        wppond_runtime::Tool::Apache => "Apache",
        wppond_runtime::Tool::WpCli => "WP-CLI",
        wppond_runtime::Tool::Mailpit => "Mailpit",
        wppond_runtime::Tool::Adminer => "Adminer",
    }
}

/// Turn a per-chunk callback into something worth showing.
///
/// The downloader reports every 16 KB, which is thousands of events for one
/// runtime; forwarding them all would cost more than the download. Only a
/// changed whole percent gets through, and at most one event per 100ms.
fn throttled_progress<'a>(
    state: &'a AppState,
    label: &'a str,
) -> impl FnMut(u64, Option<u64>) + 'a {
    let mut last_percent = u8::MAX;
    let mut last_sent = std::time::Instant::now() - std::time::Duration::from_secs(1);
    move |done, total| {
        let percent = total
            .filter(|t| *t > 0)
            .map(|t| ((done.min(t) * 100) / t) as u8);
        let changed = percent.map(|p| p != last_percent).unwrap_or(true);
        if !changed || last_sent.elapsed() < std::time::Duration::from_millis(100) {
            return;
        }
        if let Some(p) = percent {
            last_percent = p;
        }
        last_sent = std::time::Instant::now();
        state.report(crate::state::ProgressEvent {
            action: "Downloading".into(),
            label: label.to_string(),
            percent,
            done: false,
        });
    }
}

pub fn list_sites(state: &AppState) -> CmdResult<Vec<SiteDto>> {
    Ok(repo::sites::list_sites(&state.db)?
        .iter()
        .map(|s| {
            let mut dto = SiteDto::from(s);
            dto.wp_version = read_wp_version(&state.paths.site_app(&s.name));
            dto
        })
        .collect())
}

fn read_wp_version(site_app: &std::path::Path) -> String {
    let content = match std::fs::read_to_string(site_app.join("wp-includes").join("version.php")) {
        Ok(c) => c,
        Err(_) => return "\u{2014}".to_string(),
    };
    content
        .lines()
        .find_map(|line| {
            let line = line.trim();
            if !line.starts_with("$wp_version") {
                return None;
            }
            let s = line.find('\'')?;
            let rest = &line[s + 1..];
            let e = rest.find('\'')?;
            Some(rest[..e].to_string())
        })
        .unwrap_or_else(|| "\u{2014}".to_string())
}

/// Build the full set of front-router routes from every site in the store. The
/// router regenerates its whole config from this slice, so it must always carry
/// **all** sites — passing only one would drop the rest from routing.
pub(crate) fn all_routes(state: &AppState) -> CmdResult<Vec<wppond_router::SiteRoute>> {
    Ok(repo::sites::list_sites(&state.db)?
        .iter()
        .map(|s| {
            let cert = state.tls_paths.leaf_cert(&s.domain);
            let key = state.tls_paths.leaf_key(&s.domain);
            // A site set to HTTPS whose leaf has gone — the CA regenerated, the
            // data directory moved, the file pruned — is otherwise quietly
            // served over http while the app keeps advertising its https URL.
            // Re-issuing is what the user would have asked for, and it is
            // cheap: a keypair and one signature. If it fails the route stays
            // degraded and the front proxy answers that address with a page
            // saying so, rather than letting another site answer it.
            if s.https && !(cert.exists() && key.exists()) {
                if let Err(e) = state.ca.issue_leaf(&state.tls_paths, &s.domain) {
                    tracing::warn!(
                        "{}: certificate is missing and could not be re-issued: {e}",
                        s.domain
                    );
                }
            }
            wppond_router::SiteRoute {
                site_id: s.id,
                server_name: s.domain.clone(),
                upstream_host: "127.0.0.1".into(),
                upstream_http_port: s.http_port,
                leaf_cert_path: cert,
                leaf_key_path: key,
                localhost_http_port: s.http_port,
                https: s.https,
            }
        })
        .collect())
}

/// Regenerate the front-router config from all sites and reload nginx.
///
/// A router failure must not fail the site lifecycle op — the site is still
/// reachable through its own per-site nginx — but it is no longer swallowed
/// either: the reasons come back as warnings for the UI to show.
async fn sync_router(state: &AppState) -> Vec<String> {
    let warnings = access::sync_router(state, false).await;
    for w in &warnings {
        tracing::warn!("router: {w}");
    }
    warnings
}

/// Delete a site: its services, its files, its certificate and its row.
///
/// The files are removed *before* the row, and a failure to remove them keeps
/// the row: deleting the record first is what left hundreds of megabytes per
/// site stranded in `sites/`, invisible to the app because nothing referenced
/// them any more.
///
/// Returns whatever regenerating the front proxy could not do. The deletion
/// itself has succeeded by then, but the remaining sites may have just lost
/// their route, and that is the caller's to show rather than ours to log away.
pub async fn delete_site(state: &AppState, id: i64) -> CmdResult<Vec<String>> {
    if let Some(site) = repo::sites::get_site(&state.db, id)? {
        // Stop first, or the database's own files are still open when they go.
        let rt = SiteRuntime::new(build_site_spec(state, &site));
        let _ = rt.stop(&state.supervisor).await;
        remove_site_files(state, &site.name, &site.domain)?;
        access::remove_hosts_entry(id).await;
    }
    repo::sites::delete_site(&state.db, id)?;
    // Regenerate the router config from the remaining sites and remove the route.
    Ok(sync_router(state).await)
}

/// Remove one site's directory and leaf certificate.
///
/// Each path is checked to be inside the tree it belongs to before anything is
/// removed. A site name reaches this from a database row, and a recursive
/// delete is not something to point at a path on trust.
fn remove_site_files(state: &AppState, name: &str, domain: &str) -> CmdResult<()> {
    let site_dir = state.paths.site_dir(name);
    if !is_inside(&state.paths.sites_dir(), &site_dir) {
        return Err(CmdError::Validation(format!(
            "{} is not inside the sites directory; refusing to delete it",
            site_dir.display()
        )));
    }
    remove_dir_with_retry(&site_dir)?;

    // The per-site certificate directory holds only this domain's leaf.
    if let Some(cert_dir) = state.tls_paths.leaf_cert(domain).parent() {
        if is_inside(&state.paths.ca_dir(), cert_dir) {
            remove_dir_with_retry(cert_dir)?;
        }
    }
    Ok(())
}

/// Whether `child` is a path strictly inside `parent`.
fn is_inside(parent: &std::path::Path, child: &std::path::Path) -> bool {
    child != parent && child.starts_with(parent) && child.file_name().is_some()
}

/// Remove a directory tree, retrying briefly.
///
/// A service that has just been stopped can still hold a handle for a moment —
/// routinely on Windows, occasionally anywhere — and failing the delete on the
/// first attempt would leave the files behind for good.
fn remove_dir_with_retry(dir: &std::path::Path) -> CmdResult<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut last = None;
    for attempt in 0..5 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(200 * (attempt + 1)));
            }
        }
    }
    Err(CmdError::Internal(format!(
        "could not remove {}: {}",
        dir.display(),
        last.map(|e| e.to_string()).unwrap_or_default()
    )))
}

/// Data on disk that no site refers to any more.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrphanedData {
    pub path: String,
    /// What it is: `site` or `certificate`.
    pub kind: String,
    pub bytes: u64,
}

/// Find site directories and certificates left behind by earlier deletions.
///
/// Deleting a site used to remove only its row, so these accumulate at a few
/// hundred megabytes each with nothing in the app aware of them.
pub fn orphaned_data(state: &AppState) -> CmdResult<Vec<OrphanedData>> {
    let sites = repo::sites::list_sites(&state.db)?;
    let known_names: Vec<String> = sites.iter().map(|s| s.name.clone()).collect();
    let known_domains: Vec<String> = sites.iter().map(|s| s.domain.clone()).collect();

    let mut found = Vec::new();
    for (dir, kind, known) in [
        (state.paths.sites_dir(), "site", &known_names),
        (
            state.paths.ca_dir().join("sites"),
            "certificate",
            &known_domains,
        ),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if known.contains(&name) {
                continue;
            }
            found.push(OrphanedData {
                bytes: dir_size(&path),
                path: path.display().to_string(),
                kind: kind.to_string(),
            });
        }
    }
    found.sort_by_key(|o| std::cmp::Reverse(o.bytes));
    Ok(found)
}

/// Remove everything [`orphaned_data`] reports, returning what went.
pub fn prune_orphaned_data(state: &AppState) -> CmdResult<Vec<OrphanedData>> {
    let orphans = orphaned_data(state)?;
    let sites_dir = state.paths.sites_dir();
    let ca_dir = state.paths.ca_dir();
    for o in &orphans {
        let path = std::path::PathBuf::from(&o.path);
        // Re-check containment here rather than trusting the list: this is a
        // recursive delete, and the caller may have held the list a while.
        if !is_inside(&sites_dir, &path) && !is_inside(&ca_dir, &path) {
            return Err(CmdError::Validation(format!(
                "{} is outside WP Pond's data directory; refusing to delete it",
                path.display()
            )));
        }
        remove_dir_with_retry(&path)?;
    }
    Ok(orphans)
}

fn dir_size(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Toggle Xdebug for a site: persist the flag and rewrite its `xdebug.ini`.
/// (Restarting php-cgi to apply it happens on the next start.)
pub fn set_xdebug(state: &AppState, id: i64, on: bool) -> CmdResult<()> {
    repo::sites::set_xdebug(&state.db, id, on)?;
    if let Some(site) = repo::sites::get_site(&state.db, id)? {
        let ini = state
            .paths
            .site_conf(&site.name)
            .join("php")
            .join("xdebug.ini");
        if let Some(p) = ini.parent() {
            std::fs::create_dir_all(p).map_err(|e| CmdError::Internal(e.to_string()))?;
        }
        std::fs::write(&ini, wppond_services::config::render_xdebug_ini(on))
            .map_err(|e| CmdError::Internal(e.to_string()))?;
    }
    Ok(())
}

pub fn list_blueprints(state: &AppState) -> CmdResult<Vec<wppond_store::Blueprint>> {
    Ok(repo::blueprints::list_blueprints(&state.db)?)
}

pub fn create_blueprint(
    state: &AppState,
    name: &str,
    php_version: &str,
    wp_version: &str,
) -> CmdResult<i64> {
    Ok(repo::blueprints::create_blueprint(
        &state.db,
        name,
        php_version,
        wp_version,
        "[]",
        "{}",
    )?)
}

/// Export a site's full directory (files + DB datadir) to a zip.
/// What an exported site was configured as.
///
/// The archive holds a site's files and its database directory, and none of that
/// says which PHP ran it, which engine wrote the data directory, or what the
/// database inside it is called. Without recording it, importing produced a row
/// describing a different site than the one on disk — MariaDB pointed at a MySQL
/// data directory, looking for a database named after the new site.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SiteManifest {
    name: String,
    domain: String,
    php_version: String,
    web_server: String,
    db_engine: String,
    db_version: String,
    db_name: String,
    https: bool,
}

/// The manifest's name inside a site directory.
const MANIFEST_FILE: &str = "wppond-site.json";

pub fn export_site(
    state: &AppState,
    id: i64,
    dest_zip: std::path::PathBuf,
) -> CmdResult<std::path::PathBuf> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let root = state.paths.site_dir(&site.name);

    let manifest = SiteManifest {
        name: site.name.clone(),
        domain: site.domain.clone(),
        php_version: site.php_version.clone(),
        web_server: site.web_server.clone(),
        db_engine: site.db_engine.clone(),
        db_version: site.db_version.clone(),
        db_name: site.db_name.clone(),
        https: site.https,
    };
    let manifest_path = root.join(MANIFEST_FILE);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).map_err(|e| CmdError::Internal(e.to_string()))?,
    )
    .map_err(|e| CmdError::Internal(e.to_string()))?;

    let zipped = wppond_runtime::archive::zip_dir(&root, &dest_zip)
        .map_err(|e| CmdError::Internal(e.to_string()));
    // The manifest belongs in the archive, not in a live site.
    let _ = std::fs::remove_file(&manifest_path);
    zipped?;
    Ok(dest_zip)
}

/// Import a site from an exported zip under a new name (allocates ports, issues a cert).
/// Create a site from an exported archive.
///
/// The row is rebuilt from the manifest the export wrote, not from the global
/// defaults: the files on disk were written by a particular PHP, engine and
/// engine version, and describing them as anything else produces a site that
/// cannot start. Two things in the site itself also have to be moved — the
/// database port, which is derived from the newly allocated ports, and the URL
/// WordPress has recorded, which is still the domain it was exported from.
pub async fn import_site(
    state: &AppState,
    zip_path: std::path::PathBuf,
    name: &str,
) -> CmdResult<SiteDto> {
    let name = sanitize_slug(name);
    if name.is_empty() {
        return Err(CmdError::Validation("invalid site name".into()));
    }
    let domain = format!("{name}.local");
    if repo::sites::get_site_by_domain(&state.db, &domain)?.is_some() {
        return Err(CmdError::Conflict(format!(
            "domain {domain} already exists"
        )));
    }
    let (http, https_port) = repo::ports::allocate_ports(
        &state.db,
        state.config.http_port_base,
        state.config.https_port_base,
    )
    .map_err(|_| CmdError::PortBusy)?;

    let site_root = state.paths.site_dir(&name);
    wppond_runtime::extract::extract_zip(&zip_path, &site_root, None)
        .map_err(|e| CmdError::Internal(e.to_string()))?;

    // The manifest decides which PHP and which database engine this site is
    // pointed at, so failing to read it is not a detail: MariaDB aimed at a
    // MySQL data directory fails later with an opaque service error, and a
    // database named after the exported site is one WordPress cannot connect
    // to. Both `.ok()` calls used to discard the reason and the import then
    // claimed to know something it did not.
    let mut warnings = Vec::new();
    // The MariaDB this machine can run, not the configured one: on 32-bit
    // Windows the configured default has no package at all.
    let fallback_db = default_db_version(state);
    let defaults = format!(
        "PHP {}, MariaDB {fallback_db}, and the database named after this site",
        state.config.default_php
    );
    let manifest: Option<SiteManifest> =
        match std::fs::read_to_string(site_root.join(MANIFEST_FILE)) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(m) => Some(m),
                Err(e) => {
                    warnings.push(format!(
                    "{MANIFEST_FILE} in the archive could not be understood ({e}), so this site \
                     was described with the defaults ({defaults}) — check them before starting it"
                ));
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                warnings.push(format!(
                "the archive does not say which PHP and database wrote it (no {MANIFEST_FILE}: \
                 it predates manifests, or the directory was zipped by hand), so the defaults \
                 were used ({defaults}) — check them before starting it"
            ));
                None
            }
            Err(e) => {
                warnings.push(format!(
                    "{MANIFEST_FILE} could not be read ({e}), so this site was described with the \
                 defaults ({defaults}) — check them before starting it"
                ));
                None
            }
        };
    let _ = std::fs::remove_file(site_root.join(MANIFEST_FILE));

    let new = NewSite {
        name: name.clone(),
        domain: domain.clone(),
        path: site_root.to_string_lossy().into_owned(),
        php_version: manifest
            .as_ref()
            .map(|m| m.php_version.clone())
            .unwrap_or_else(|| state.config.default_php.clone()),
        web_server: manifest
            .as_ref()
            .map(|m| m.web_server.clone())
            .unwrap_or_else(|| "nginx".into()),
        db_engine: manifest
            .as_ref()
            .map(|m| m.db_engine.clone())
            .unwrap_or_else(|| "mariadb".into()),
        db_version: manifest
            .as_ref()
            .map(|m| m.db_version.clone())
            .unwrap_or(fallback_db),
        // The database inside the imported data directory keeps its own name.
        db_name: manifest
            .as_ref()
            .map(|m| m.db_name.clone())
            .unwrap_or_else(|| name.clone()),
        http_port: http,
        https_port,
        https: manifest.as_ref().map(|m| m.https).unwrap_or(false),
    };
    let site = repo::sites::create_site(&state.db, &new)?;
    state.ca.issue_leaf(&state.tls_paths, &domain)?;

    // wp-config still names the port the exported site's database listened on.
    if let Err(e) = rewrite_wp_db_host(state, &site) {
        warnings.push(format!(
            "wp-config.php still names the old database port: {e}"
        ));
    }

    // Bring it up and move the URL to this site's own domain, or every request
    // redirects to the site it came from.
    match start_site(state, site.id).await {
        Ok(started) => {
            warnings.extend(started.warnings);
            let updated = repo::sites::get_site(&state.db, site.id)?
                .ok_or_else(|| CmdError::NotFound(format!("site {} was removed", site.id)))?;
            if !rewrite_wp_url_constants(state, &updated)? {
                if let Err(e) = update_wp_url_options(state, &updated).await {
                    warnings.push(format!(
                        "WordPress still has {}'s URL recorded: {e}",
                        manifest
                            .as_ref()
                            .map(|m| m.domain.clone())
                            .unwrap_or_default()
                    ));
                }
            }
        }
        Err(e) => warnings.push(format!("imported, but it did not start: {e}")),
    }

    let final_site = repo::sites::get_site(&state.db, site.id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {} was removed", site.id)))?;
    let mut dto = dto_for(state, &final_site);
    dto.warnings = warnings;
    Ok(dto)
}

/// Point wp-config's `DB_HOST` at this site's own database port.
fn rewrite_wp_db_host(state: &AppState, site: &Site) -> CmdResult<()> {
    let config = state.paths.site_app(&site.name).join("wp-config.php");
    let Ok(text) = std::fs::read_to_string(&config) else {
        return Ok(());
    };
    let host = format!("127.0.0.1:{}", site.http_port.wrapping_add(2000));
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim_start().starts_with("define('DB_HOST'")
            || line.trim_start().starts_with("define( 'DB_HOST'")
        {
            out.push_str(&format!("define('DB_HOST', '{host}');\n"));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    std::fs::write(&config, out).map_err(|e| CmdError::Internal(e.to_string()))?;
    Ok(())
}

/// Clone a site: export it to a temp zip, then import under `new_name`.
///
/// The archive used to go to `wppond-clone-{id}.zip` in the system temp dir.
/// That name is predictable, so on a shared Linux machine another user could
/// plant a symlink there first and have the export written through it, or swap
/// the file between export and import; the zip was also created world-readable
/// and was left behind whenever the import failed. It now lives in a directory
/// of its own that only this user can enter, and is removed either way.
pub async fn clone_site(state: &AppState, id: i64, new_name: &str) -> CmdResult<SiteDto> {
    let staging = state.paths.new_staging_dir(&format!("clone-{id}"))?;
    let archive = staging.join("site.zip");
    let cloned = match export_site(state, id, archive.clone()) {
        Ok(_) => import_site(state, archive, new_name).await,
        Err(e) => Err(e),
    };
    let cleaned = std::fs::remove_dir_all(&staging);
    let mut dto = cloned?;
    if let Err(e) = cleaned {
        dto.warnings.push(format!(
            "the temporary copy of the site at {} could not be removed ({e}); it holds the \
             whole site, database included, so delete it",
            staging.display()
        ));
    }
    Ok(dto)
}

/// The Mailpit release WP Pond bundles.
pub const MAILPIT_VERSION: &str = "1.28.0";

/// Open this site's own mail catcher, fetching and starting it if needed.
///
/// Mailpit used to be a single global service on one fixed port pair, shared by
/// every site. That meant one inbox holding everybody's mail with no way to
/// tell whose was whose, and a Stop button that silently stopped mail capture
/// for every other site at the same time. It is now part of a site, like its
/// database and its web server: its own ports, its own store, started and
/// stopped with the site.
pub async fn open_mailpit(state: &AppState, id: i64) -> CmdResult<String> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    // Mailpit has published no 32-bit Windows build since 1.2.1, and that
    // release predates the flags this app passes it (`--db-file`, no
    // `--database`, no version-check switch), so there is nothing to offer a
    // win32 host. Say that here: every other part of the site works, and the
    // alternative is a manifest lookup failure the user cannot act on.
    if wppond_runtime::Platform::current() == wppond_runtime::Platform::WindowsX86 {
        return Err(CmdError::Validation(
            "mail capture is not available on 32-bit Windows: Mailpit publishes no 32-bit \
             build. The site itself runs normally; mail WordPress sends is not captured."
                .into(),
        ));
    }
    // Downloaded on demand, before the site is inspected: whether Mailpit is
    // installed decides both whether the service can run and what php.ini says
    // about where mail goes.
    ensure_tool(state, wppond_runtime::Tool::Mailpit, MAILPIT_VERSION)?;
    let url = format!(
        "http://127.0.0.1:{}",
        build_site_spec(state, &site).mailpit_ui_port
    );

    if site.status != SiteStatus::Running {
        start_site(state, id).await?;
        return Ok(url);
    }

    // The site is up. If its Mailpit is not answering, this is the first time
    // the runtime has existed for it: the service was not in the set the site
    // started with, and its php.ini still has no route to it. Both are fixed by
    // rendering the config again and restarting.
    let spec = build_site_spec(state, &site);
    if !port_accepting(spec.mailpit_ui_port).await {
        step(state, "Starting mail capture for", &site.name);
        let bins = resolve_binaries(state, &site);
        let rt = SiteRuntime::new(spec);
        rt.render_all_config(&bins)
            .map_err(|e| CmdError::Service(e.to_string()))?;
        rt.stop(&state.supervisor).await?;
        rt.start(&state.supervisor, &bins).await?;
        step_done(state, "Now capturing mail for", &site.name);
    }
    Ok(url)
}

/// Stop just this site's mail catcher, leaving the site serving.
pub async fn stop_mailpit(state: &AppState, id: i64) -> CmdResult<()> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    state
        .supervisor
        .stop(&wppond_supervisor::ServiceId(format!(
            "site:{}/mailpit",
            site.name
        )))
        .await
        .map_err(|e| CmdError::Service(e.to_string()))?;
    Ok(())
}

/// Whether something is accepting on a loopback port right now.
async fn port_accepting(port: u16) -> bool {
    tokio::time::timeout(
        std::time::Duration::from_millis(700),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false)
}

/// Install Adminer into a site's webroot, already signed in to that site's own
/// database, and return the URL that opens it.
///
/// Shipping Adminer's own file as `adminer.php` put a login form in front of a
/// database the app already holds the credentials for — the user was asked for
/// a server, a username and a password that WP Pond itself chose, and getting
/// any of them wrong was the likely outcome. Two files are written instead: the
/// upstream script under its own name, and a small wrapper that supplies the
/// credentials and is what the browser opens.
pub async fn enable_adminer(state: &AppState, site_id: i64) -> CmdResult<String> {
    let site = repo::sites::get_site(&state.db, site_id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {site_id}")))?;
    let adminer = ensure_tool(state, wppond_runtime::Tool::Adminer, "5.4.2")?;
    let app = state.paths.site_app(&site.name);
    std::fs::create_dir_all(&app).map_err(|e| CmdError::Internal(e.to_string()))?;
    std::fs::copy(&adminer, app.join(ADMINER_ENGINE))
        .map_err(|e| CmdError::Internal(e.to_string()))?;
    let spec = build_site_spec(state, &site);
    std::fs::write(
        app.join("adminer.php"),
        render_adminer_wrapper(&format!("127.0.0.1:{}", spec.mariadb_port), &spec),
    )
    .map_err(|e| CmdError::Internal(e.to_string()))?;
    // The scheme has to be the site's own. An http site has no 443 server block
    // in the front proxy at all, so an `https://` link here does not load a
    // broken page — nothing is listening, and the browser cannot connect.
    Ok(format!("{}/adminer.php", site_url(&site)))
}

/// Upstream Adminer, under a name the wrapper includes rather than the one the
/// browser opens.
const ADMINER_ENGINE: &str = "adminer-engine.php";

/// The wrapper that signs Adminer in to one site's database.
///
/// Adminer hands its instance to a global `adminer_object()` when one exists,
/// which is where the credentials are supplied. That alone still shows the
/// login form, because Adminer decides it is signed in from the request rather
/// than from the object — so the first request also arrives carrying the same
/// `auth` fields the form would have posted. After that Adminer redirects to
/// its own URL and keeps the account in the session.
fn render_adminer_wrapper(db_host: &str, spec: &wppond_services::SiteSpec) -> String {
    // Single-quoted PHP takes only these two escapes, and every value here is
    // a port, a slug or a literal — but escaping is what makes that true of
    // the output rather than of the inputs.
    let php = |s: &str| s.replace('\\', "\\\\").replace('\'', "\\'");
    format!(
        r#"<?php
// Generated by WP Pond — do not edit. Adminer, already signed in to this site.
$wppond = array(
    'driver'   => 'server',
    'server'   => '{server}',
    'username' => '{user}',
    'password' => '{pass}',
    'db'       => '{db}',
);

// The subclass is declared inside the function because `Adminer\Adminer` is
// defined by the engine file, which is included at the bottom — after this
// file is parsed, but before the function is ever called.
function adminer_object() {{
    class WpPondAdminer extends \Adminer\Adminer {{
        function credentials() {{
            global $wppond;
            return array($wppond['server'], $wppond['username'], $wppond['password']);
        }}
        function database() {{
            global $wppond;
            return $wppond['db'];
        }}
        function login($login, $password) {{
            return true;
        }}
        function permanentLogin($create = false) {{
            return 'wppond';
        }}
    }}
    return new WpPondAdminer;
}}

// Sign in on the first request exactly as the login form would. Once Adminer
// has redirected to its own URL the query string names the account, so this
// does not run again and the user stays wherever they navigated to.
if (!isset($_GET['username'])) {{
    $_POST['auth'] = $wppond;
}}

include __DIR__ . '/{engine}';
"#,
        server = php(db_host),
        user = php(&spec.db_user),
        pass = php(&spec.db_pass),
        db = php(&spec.db_name),
        engine = ADMINER_ENGINE,
    )
}

/// Create a site record and issue its leaf certificate. Downloading runtimes,
/// initializing the datadir, starting services, and WP provisioning happen in
/// `start_site`/provisioning, which require the bundled binaries.
pub async fn create_site(state: &AppState, opts: &CreateSiteOpts) -> CmdResult<SiteDto> {
    let name = sanitize_slug(&opts.name);
    if name.is_empty() {
        return Err(CmdError::Validation("invalid site name".into()));
    }
    let domain = match opts
        .domain
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        Some(d) => sanitize_domain(d)?,
        None => format!("{name}.local"),
    };
    if repo::sites::get_site_by_domain(&state.db, &domain)?.is_some() {
        return Err(CmdError::Conflict(format!(
            "domain {domain} already exists"
        )));
    }

    let (http, https) = repo::ports::allocate_ports(
        &state.db,
        state.config.http_port_base,
        state.config.https_port_base,
    )
    .map_err(|_| CmdError::PortBusy)?;

    let php_version = wppond_runtime::resolve_php_version(
        opts.php_version
            .as_deref()
            .unwrap_or(&state.config.default_php),
        wppond_runtime::Platform::current(),
    );
    let site_root = state.paths.site_dir(&name);
    let new = NewSite {
        name: name.clone(),
        domain: domain.clone(),
        path: site_root.to_string_lossy().into_owned(),
        php_version,
        web_server: "nginx".into(),
        db_engine: "mariadb".into(),
        db_version: default_db_version(state),
        db_name: name.clone(),
        http_port: http,
        https_port: https,
        // New sites are plain HTTP: nothing should have to be trusted before a
        // site will load. HTTPS is turned on per site, when the user wants it.
        https: false,
    };
    let site = repo::sites::create_site(&state.db, &new)?;

    // Every step past this point can fail on something outside the app's
    // control — a network drop during the runtime acquisition, a database that
    // will not start — and each one used to return through `?` with the row
    // already inserted, its ports allocated and a partial directory on disk.
    // The UI then listed the wreck as an ordinary stopped site, and the same
    // name could not be used again without finding and deleting it by hand.
    match build_new_site(state, opts, &site, &name, &domain).await {
        Ok(dto) => Ok(dto),
        Err(original) => Err(discard_half_built_site(state, &site, original).await),
    }
}

/// Everything a new site needs beyond its row: certificate, runtimes, services,
/// WordPress, and its route. Separated from `create_site` so a failure anywhere
/// in it has one place to be undone.
async fn build_new_site(
    state: &AppState,
    opts: &CreateSiteOpts,
    site: &Site,
    name: &str,
    domain: &str,
) -> CmdResult<SiteDto> {
    // 1. Issue the per-site leaf certificate signed by the local CA.
    state.ca.issue_leaf(&state.tls_paths, domain)?;

    // 2. Acquire the bundled runtimes (download-on-demand, cached by version).
    let platform = wppond_runtime::Platform::current();
    ensure_tool(state, wppond_runtime::Tool::Php, &site.php_version)?;
    ensure_tool(state, wppond_runtime::Tool::MariaDb, &site.db_version)?;
    ensure_tool(
        state,
        wppond_runtime::Tool::Nginx,
        &state.config.default_nginx,
    )?;
    let wp_phar =
        state
            .runtime
            .ensure(wppond_runtime::Tool::WpCli, "2.12.0", platform, |_, _| {})?;

    // Normalize WP version early so the pre-download and provisioning use the same value.
    let wp_version = resolve_wp_version(state, opts.wp_version.as_deref().unwrap_or("latest"));
    let wp_core_cache = precache_wordpress(state, &wp_version)?;

    // 3. Render config and start MariaDB -> php-cgi -> nginx.
    let bins = resolve_binaries(state, site);
    let svc = build_site_spec(state, site);
    SiteRuntime::new(svc.clone())
        .start(&state.supervisor, &bins)
        .await?;

    // 4. Provision WordPress via the bundled WP-CLI.
    let prov = provisioner_for(state, site, wp_phar, &wp_version, &wp_core_cache);
    prov.create_site(&wppond_provision::SiteSpec {
        slug: name.to_string(),
        // The scheme WordPress records here is the one it builds every URL and
        // redirect from, so it has to be the site's own — a site served over
        // http that thinks it is https redirects wp-admin to a port nothing
        // listens on.
        url: site_url(site),
        site_path: state.paths.site_app(name),
        wp_version,
        locale: None,
        db_name: site.db_name.clone(),
        db_user: "wp".into(),
        db_pass: "wp".into(),
        db_host: format!("127.0.0.1:{}", svc.mariadb_port),
        db_prefix: "wp_".into(),
        admin_user: opts.admin_user.clone(),
        admin_password: opts.admin_password.clone(),
        admin_email: opts.admin_email.clone(),
        title: opts.title.clone(),
    })
    .await?;

    // 5. Register routes for ALL sites with the front router, and map the domain
    //    to loopback. Neither is fatal — the site exists and its own nginx is
    //    up — but whatever is missing comes back with the site so the UI can
    //    say so instead of pointing the user at a URL that cannot resolve.
    repo::sites::update_site_status(&state.db, site.id, SiteStatus::Running)?;
    let updated = repo::sites::get_site(&state.db, site.id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {} was removed", site.id)))?;
    let mut warnings = access::ensure(state, &updated).await;
    if let Some(tld) = hsts_preloaded_tld(&updated.domain) {
        warnings.push(hsts_warning(tld, &updated));
    }
    let mut dto = SiteDto::from(&updated);
    dto.wp_version = read_wp_version(&state.paths.site_app(&updated.name));
    dto.warnings = warnings;
    Ok(dto)
}

/// Undo a create that failed partway through, and return the error that caused
/// it — enriched when the cleanup itself could not finish, because then there
/// is something left behind that only the user can deal with.
///
/// No hosts entry is removed here: it is written in the last step, after
/// everything that can fail, and asking for administrator rights while clearing
/// up a failure would be an ambush.
async fn discard_half_built_site(state: &AppState, site: &Site, original: CmdError) -> CmdError {
    step(state, "Cleaning up", &site.name);
    // Whatever managed to start is holding the site's files open, which on
    // Windows is by itself enough to make the directory removal below fail.
    let rt = SiteRuntime::new(build_site_spec(state, site));
    let _ = rt.stop(&state.supervisor).await;

    let mut leftovers = Vec::new();
    if let Err(e) = remove_site_files(state, &site.name, &site.domain) {
        leftovers.push(format!("{} could not be removed ({e})", site.path));
    }
    // The row goes last: freeing it is what makes the name, the domain and the
    // ports usable again on a retry.
    if let Err(e) = repo::sites::delete_site(&state.db, site.id) {
        leftovers.push(format!("its record could not be removed ({e})"));
    }
    if leftovers.is_empty() {
        return original;
    }
    CmdError::Internal(format!(
        "{original}. Clearing up afterwards did not finish: {}. “{}” has to be \
         removed before that name can be used again",
        leftovers.join("; "),
        site.name
    ))
}

/// What to tell a user whose domain the browser will force to HTTPS.
fn hsts_warning(tld: &str, site: &Site) -> String {
    if site.https {
        format!("browsers force HTTPS on .{tld} domains — this site has HTTPS on, so it will load")
    } else {
        format!(
            "browsers force HTTPS on .{tld} domains, and this site is served over HTTP, so it \
             will not load — turn HTTPS on for it, or use a .local or .test domain"
        )
    }
}

/// WP-CLI's own download cache, which honours `WP_CLI_CACHE_DIR`.
fn wp_cli_core_cache() -> std::path::PathBuf {
    std::env::var("WP_CLI_CACHE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            home.join(".wp-cli").join("cache")
        })
        .join("core")
}

/// Fetch a WordPress release into WP-CLI's cache before WP-CLI needs it, and
/// return the cache directory.
///
/// WP-CLI would download it itself, but through PHP's curl inside a `.phar`,
/// where a slow mirror shows up as an opaque timeout. Both archive formats are
/// cached: PHP 8 unpacks the zip, while older builds without ZipArchive need the
/// tarball.
fn precache_wordpress(state: &AppState, wp_version: &str) -> CmdResult<std::path::PathBuf> {
    let cache = wp_cli_core_cache();
    std::fs::create_dir_all(&cache).map_err(|e| CmdError::Internal(e.to_string()))?;

    // One archive, not both. WP-CLI's core cache is keyed by this exact file
    // name and wants the tarball, and the Rust unpacker reads either format —
    // so the zip was fetched, ~25 MB, and then never read by anything. What
    // the user saw was the same release downloading twice, one progress bar
    // after another, for no reason. The zip is tried only if the tarball
    // cannot be had at all.
    let mut failures = Vec::new();
    let mut absent = 0;
    for ext in ["tar.gz", "zip"] {
        let f = cache.join(format!("wordpress-{wp_version}-en_US.{ext}"));
        if f.exists() {
            return Ok(cache);
        }
        let url = format!("https://wordpress.org/wordpress-{wp_version}.{ext}");
        let label = format!("WordPress {wp_version}");
        let fetched = blocking(|| {
            let report = throttled_progress(state, &label);
            wppond_runtime::download::download_to(&url, &f, report)
        });
        match fetched {
            Ok(()) => {
                state.report(crate::state::ProgressEvent {
                    action: "Downloaded".into(),
                    label,
                    percent: None,
                    done: true,
                });
                return Ok(cache);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&f);
                if matches!(e, wppond_runtime::RuntimeError::Absent { .. }) {
                    absent += 1;
                }
                failures.push(format!("{ext}: {e}"));
            }
        }
    }
    // A version that does not exist upstream is a user-facing mistake, not an
    // internal failure — and when wordpress.org has it in neither format, the
    // useful thing to say is which release it does have, not the two URLs.
    if absent == failures.len() {
        let nearest = wppond_provision::versions::wordpress_versions(
            state.paths.cache_dir(),
            wppond_runtime::versions::DEFAULT_TTL,
        )
        .ok()
        .and_then(|list| wppond_runtime::versions::nearest_version(&list, wp_version));
        return Err(CmdError::Validation(match nearest {
            Some(v) => format!(
                "WordPress {wp_version} is not published on wordpress.org. \
                 The nearest release that is available is {v}."
            ),
            None => format!("WordPress {wp_version} is not published on wordpress.org."),
        }));
    }
    Err(CmdError::Validation(format!(
        "WordPress {wp_version} could not be downloaded ({})",
        failures.join("; ")
    )))
}

/// Turn a user-supplied WordPress version into an explicit release.
///
/// "latest" is resolved through the live release index rather than a constant
/// compiled into the build — a pinned "latest" silently installs an old release
/// forever. The constant remains the offline fallback.
fn resolve_wp_version(state: &AppState, requested: &str) -> String {
    if !matches!(requested.trim(), "latest" | "") {
        return requested.trim().to_string();
    }
    wppond_provision::versions::latest_version(
        state.paths.cache_dir(),
        wppond_runtime::versions::DEFAULT_TTL,
    )
    .unwrap_or_else(|| wppond_provision::WP_PINNED_LATEST.to_string())
}

/// The provisioning spec for a site that already exists.
///
/// The admin fields are only read when installing WordPress for the first time;
/// for anything done to an existing install they are ignored, so they are left
/// empty rather than carrying stale credentials around.
fn provision_spec(state: &AppState, site: &Site, wp_version: &str) -> wppond_provision::SiteSpec {
    wppond_provision::SiteSpec {
        slug: site.name.clone(),
        url: site_url(site),
        site_path: state.paths.site_app(&site.name),
        wp_version: wp_version.to_string(),
        locale: None,
        db_name: site.db_name.clone(),
        db_user: "wp".into(),
        db_pass: "wp".into(),
        db_host: format!("127.0.0.1:{}", site.http_port.wrapping_add(2000)),
        db_prefix: "wp_".into(),
        admin_user: String::new(),
        admin_password: String::new(),
        admin_email: String::new(),
        title: String::new(),
    }
}

/// A provisioner bound to one site's PHP, WP-CLI and database.
fn provisioner_for(
    state: &AppState,
    site: &Site,
    wp_phar: std::path::PathBuf,
    wp_version: &str,
    core_cache: &std::path::Path,
) -> wppond_provision::Provisioner {
    let layout = php_layout(state, site);
    // Windows builds load their extensions from DLLs too; without the site's
    // ini WP-CLI falls back to whatever php.ini sits beside php.exe, which
    // names fewer extensions than the site itself runs with.
    let php_ini_needed =
        layout.ext_dir.is_some() || wppond_runtime::Platform::current().is_windows();
    wppond_provision::Provisioner::new(
        layout.bin,
        wp_phar,
        state.paths.downloads_dir(),
        db_dir(state, site).join("bin"),
    )
    .with_php_lib_path(layout.lib_path)
    .with_legacy_support(
        &site.php_version,
        wppond_provision::legacy::cached_core(core_cache, wp_version),
    )
    .with_php_ini(php_ini_needed.then(|| {
        state
            .paths
            .site_conf(&site.name)
            .join("php")
            .join("php.ini")
    }))
}

/// What is standing between this site and its URL loading.
pub async fn site_access(state: &AppState, id: i64) -> CmdResult<SiteAccess> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let access = access::inspect(&site).await;

    // A running site whose front proxy is silent is nearly always a proxy that
    // was reaped with a previous run or died on its own — and regenerating its
    // config costs nothing and needs no privilege once nginx holds the port
    // capability. Doing it here means the user never sees an error inviting
    // them to authenticate for something the app can put right by itself.
    if access.running && !access.router_up && !access.needs_port_grant {
        if access::sync_router(state, false).await.is_empty() {
            return Ok(access::inspect(&site).await);
        }
        return Ok(access);
    }
    Ok(access)
}

/// Put the hosts entry and the front proxy in place, elevating if needed.
pub async fn fix_site_access(state: &AppState, id: i64) -> CmdResult<SiteAccess> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    access::repair(state, &site).await
}

pub async fn start_site(state: &AppState, id: i64) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    step(state, "Starting", &site.name);
    repo::sites::update_site_status(&state.db, id, SiteStatus::Starting)?;
    // A site names the runtimes it needs; they are not necessarily present.
    // The cache can be cleared, a site can arrive by import from a machine with
    // a different set, and a version can be chosen and then never started.
    // Without this the start failed on a missing binary rather than fetching it.
    ensure_site_runtimes(state, &site)?;

    let bins = resolve_binaries(state, &site);
    let rt = SiteRuntime::new(build_site_spec(state, &site));
    if let Err(e) = rt.start(&state.supervisor, &bins).await {
        let _ = repo::sites::update_site_status(&state.db, id, SiteStatus::Error);
        return Err(e.into());
    }

    repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    let warnings = access::ensure(state, &updated).await;
    let mut dto = SiteDto::from(&updated);
    dto.wp_version = read_wp_version(&state.paths.site_app(&updated.name));
    dto.warnings = warnings;
    Ok(dto)
}

pub async fn stop_site(state: &AppState, id: i64) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    step(state, "Stopping", &site.name);
    let rt = SiteRuntime::new(build_site_spec(state, &site));
    rt.stop(&state.supervisor).await?;
    repo::sites::update_site_status(&state.db, id, SiteStatus::Stopped)?;
    // Regenerating the front proxy can fail in a way that takes *other* sites
    // offline — the bundled nginx losing its port capability, for one — and the
    // message names the remedy. Dropping it reported this stop as fully
    // successful while every other running site became unreachable.
    let warnings = sync_router(state).await;
    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    let mut dto = SiteDto::from(&updated);
    dto.wp_version = read_wp_version(&state.paths.site_app(&updated.name));
    dto.warnings = warnings;
    Ok(dto)
}

/// Every PHP version installable on this platform, newest first.
///
/// Blocking network work, so it runs on the blocking pool rather than stalling
/// the UI thread. A failure is not fatal to the caller: the frontend falls back
/// to its built-in list so the picker always has something to show.
pub async fn list_php_versions(state: &AppState) -> Result<Vec<String>, CmdError> {
    let cache_dir = state.paths.cache_dir().to_path_buf();
    tokio::task::spawn_blocking(move || {
        wppond_runtime::versions::php_versions(
            wppond_runtime::Platform::current(),
            &cache_dir,
            wppond_runtime::versions::DEFAULT_TTL,
        )
    })
    .await
    .map_err(|e| CmdError::Internal(e.to_string()))?
    .map_err(CmdError::from)
}

/// Acquire everything this site needs to run. Already-installed runtimes are a
/// no-op, so this costs nothing on a normal start.
fn ensure_site_runtimes(state: &AppState, site: &Site) -> CmdResult<()> {
    let php = ensure_tool(state, wppond_runtime::Tool::Php, &site.php_version)?;
    let layout = php_layout(state, site);
    can_run_here(
        &php,
        layout.lib_path.as_deref(),
        &format!("PHP {}", site.php_version),
    )?;

    let db_tool = if wppond_services::is_mysql(&site.db_engine) {
        wppond_runtime::Tool::MySql
    } else {
        wppond_runtime::Tool::MariaDb
    };
    ensure_tool(state, db_tool, &site.db_version)?;
    let bins = resolve_binaries(state, site);
    can_run_here(
        &bins.db_server,
        bins.db_lib_path.as_deref(),
        &format!("{} {}", site.db_engine, site.db_version),
    )?;
    ensure_tool(
        state,
        wppond_runtime::Tool::Nginx,
        &state.config.default_nginx,
    )?;
    if wppond_services::is_apache(&site.web_server) {
        let version = wppond_runtime::apachebundle::bundle()?.version;
        ensure_tool(state, wppond_runtime::Tool::Apache, &version)?;
    }
    Ok(())
}

/// The MariaDB version to create a site with.
///
/// The configured default is the newest release, and upstream's newest tarballs
/// need a glibc that Ubuntu 16.04 and 18.04 do not have, while 32-bit Windows
/// packages stop at 10.1.48 — so on those hosts the default would create a site
/// whose database cannot start or cannot even be downloaded. The newest release
/// the machine can actually run is used instead.
fn default_db_version(state: &AppState) -> String {
    let configured = state.config.default_mariadb.clone();
    if wppond_runtime::versions::mariadb_runs_here(&configured) {
        return configured;
    }
    let runnable = wppond_runtime::versions::mariadb_versions(
        wppond_runtime::Platform::current(),
        state.paths.cache_dir(),
        wppond_runtime::versions::DEFAULT_TTL,
    )
    .ok()
    .and_then(|list| list.into_iter().next());
    match runnable {
        Some(v) => {
            tracing::info!(
                configured = %configured,
                chosen = %v,
                "the default MariaDB cannot run on this system"
            );
            v
        }
        None => wppond_runtime::versions::mariadb_fallback(wppond_runtime::Platform::current())
            .to_string(),
    }
}

/// Check that a freshly installed binary can actually execute on this machine.
///
/// A version being published is not the same as it running here: a bundle built
/// against a newer glibc will not load at all, and the failure otherwise
/// surfaces much later as a service that "did not become ready" with the real
/// reason buried in a log. Asking the binary for its version is the cheapest
/// way to find out, and it is the truth about this host rather than a table.
fn can_run_here(exe: &std::path::Path, lib_path: Option<&str>, what: &str) -> CmdResult<()> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--version");
    if let Some(libs) = lib_path {
        cmd.env("LD_LIBRARY_PATH", libs);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let out = match cmd.output() {
        Ok(out) => out,
        Err(e) => {
            return Err(CmdError::Runtime(format!(
                "{what} could not be started ({}): {e}",
                exe.display()
            )))
        }
    };
    if out.status.success() {
        return Ok(());
    }
    let detail = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    // The dynamic loader names the version it wanted, which is the one piece of
    // information that makes this actionable.
    if let Some(needed) = detail.split("GLIBC_").nth(1).and_then(|rest| {
        rest.split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .next()
    }) {
        let have = wppond_runtime::debbundle::host_glibc()
            .map(|(a, b)| format!("{a}.{b}"))
            .unwrap_or_else(|| "an older version".into());
        return Err(CmdError::Runtime(format!(
            "{what} needs glibc {needed} and this system has {have}, so it cannot run here. \
             Choose an older version, or MySQL, whose builds go back further."
        )));
    }
    Err(CmdError::Runtime(format!(
        "{what} does not run on this system: {detail}"
    )))
}

/// Layout of the PHP this site runs: a static single binary, or a package
/// bundle (5.6/7.x on Linux) that must run against its own libraries.
fn php_layout(state: &AppState, site: &Site) -> wppond_runtime::debbundle::PhpLayout {
    wppond_runtime::debbundle::php_layout(
        &state.paths.php_dir(&site.php_version),
        &site.php_version,
    )
}

fn resolve_binaries(state: &AppState, site: &Site) -> Binaries {
    let php = state.paths.php_dir(&site.php_version);
    let db = db_dir(state, site);
    let nginx = state.paths.nginx_dir(&state.config.default_nginx);
    let layout = php_layout(state, site);
    let mut bins = Binaries::resolve(&php, &db, &site.db_engine, &nginx);
    bins.php_cgi = layout.bin;
    bins.php_lib_path = layout.lib_path;
    bins.php_fcgi = layout.fcgi;
    bins.apache = apache_bins(state);
    bins.mailpit = mailpit_bin(state);
    // MySQL travels with the library its Linux build links against, and finds
    // its own under lib/private.
    if wppond_services::is_mysql(&site.db_engine) {
        bins.db_lib_path = Some(wppond_runtime::mysqlbundle::library_path(&db));
    }
    bins
}

/// Where this site's database server is installed. The two engines are cached
/// under separate roots, since their version numbers overlap.
fn db_dir(state: &AppState, site: &Site) -> std::path::PathBuf {
    if wppond_services::is_mysql(&site.db_engine) {
        state.paths.mysql_dir(&site.db_version)
    } else {
        state.paths.mariadb_dir(&site.db_version)
    }
}

/// The installed Mailpit, if it has been downloaded.
///
/// Absent is not an error: a site starts and serves without mail capture, and
/// the first "Open Mailpit" fetches the runtime and restarts the site with it.
fn mailpit_bin(state: &AppState) -> Option<std::path::PathBuf> {
    let bin = state
        .paths
        .mailpit_dir()
        .join(MAILPIT_VERSION)
        .join(wppond_services::exe_name("mailpit"));
    bin.exists().then_some(bin)
}

/// The installed Apache bundle, if there is one.
///
/// Filled in whether or not this site uses Apache: the config for both servers
/// is written on every start, so a switch never depends on a stale file.
fn apache_bins(state: &AppState) -> Option<wppond_services::ApacheBins> {
    let version =
        wppond_runtime::apachebundle::available_version(wppond_runtime::Platform::current())?;
    let dir = state.paths.apache_dir(&version);
    if !dir.join(".complete").exists() {
        return None;
    }
    let l = wppond_runtime::apachebundle::layout(&dir).ok()?;
    Some(wppond_services::ApacheBins {
        bin: l.bin,
        modules_dir: l.modules_dir,
        mime_types: l.mime_types,
        server_root: l.server_root,
        lib_path: l.lib_path,
    })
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
        // Derived from the one allocated port like every other backend port, so
        // a site owns a whole column of them and two sites can never collide.
        mailpit_smtp_port: site.http_port.wrapping_add(3000),
        mailpit_ui_port: site.http_port.wrapping_add(4000),
        db_engine: site.db_engine.clone(),
        php_ext_dir: php_layout(state, site).ext_dir,
        php_fastcgi: php_layout(state, site).fcgi.is_some(),
        web_server: site.web_server.clone(),
        https: site.https,
    }
}

/// Change a site's PHP version. Downloads the new PHP binary if needed,
/// stops the site (if running), updates the DB, then restarts it.
pub async fn change_php_version(state: &AppState, id: i64, version: &str) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let new_ver = wppond_runtime::resolve_php_version(version, wppond_runtime::Platform::current());
    step(state, "Switching to PHP", &new_ver);

    // Have the binary, and know it runs on this machine, before touching the
    // running site. Being published is not being runnable — a package bundle
    // built against a newer glibc does not load — and finding that out after
    // the site has been stopped is what took a working site down.
    let php = ensure_tool(state, wppond_runtime::Tool::Php, &new_ver)?;
    let mut on_new = site.clone();
    on_new.php_version = new_ver.clone();
    can_run_here(
        &php,
        php_layout(state, &on_new).lib_path.as_deref(),
        &format!("PHP {new_ver}"),
    )?;

    let was_running = site.status == wppond_store::SiteStatus::Running;
    if was_running {
        step(state, "Stopping", &site.name);
        let rt = SiteRuntime::new(build_site_spec(state, &site));
        rt.stop(&state.supervisor).await?;
    }

    step(state, "Applying PHP", &new_ver);
    repo::sites::update_php_version(&state.db, id, &new_ver)?;

    if was_running {
        let updated = repo::sites::get_site(&state.db, id)?
            .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
        let bins = resolve_binaries(state, &updated);
        let rt = SiteRuntime::new(build_site_spec(state, &updated));
        if let Err(e) = rt.start(&state.supervisor, &bins).await {
            // Back onto the PHP it was running on, as the database and web
            // server switches do. Leaving the row on the new version and the
            // site marked Error turned a refused switch into a site that
            // would not start again until someone guessed to switch it back.
            let _ = rt.stop(&state.supervisor).await;
            repo::sites::update_php_version(&state.db, id, &site.php_version)?;
            let old_bins = resolve_binaries(state, &site);
            let restored = SiteRuntime::new(build_site_spec(state, &site))
                .start(&state.supervisor, &old_bins)
                .await;
            return Err(match restored {
                Ok(()) => {
                    repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
                    CmdError::Service(format!(
                        "{} did not start on PHP {new_ver}, so it was put back on PHP {} and \
                         is running again. ({e})",
                        site.name, site.php_version
                    ))
                }
                Err(restore_err) => {
                    let _ = repo::sites::update_site_status(&state.db, id, SiteStatus::Error);
                    CmdError::Service(format!(
                        "{} did not start on PHP {new_ver} ({e}). It was put back on PHP {}, \
                         which did not start either: {restore_err}",
                        site.name, site.php_version
                    ))
                }
            });
        }
        repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
    }

    let final_site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    step_done(state, "Now running", format!("PHP {new_ver}"));
    Ok(dto_for(state, &final_site))
}

/// Every WordPress release, newest first.
///
/// Blocking network work, so it runs on the blocking pool. A failure is not
/// fatal: the frontend keeps its built-in list so the picker is never empty.
pub async fn list_wp_versions(state: &AppState) -> Result<Vec<String>, CmdError> {
    let cache_dir = state.paths.cache_dir().to_path_buf();
    tokio::task::spawn_blocking(move || {
        wppond_provision::versions::wordpress_versions(
            &cache_dir,
            wppond_runtime::versions::DEFAULT_TTL,
        )
    })
    .await
    .map_err(|e| CmdError::Internal(e.to_string()))?
    .map_err(CmdError::from)
}

/// Move a site to another WordPress release, in either direction.
///
/// Core files are replaced and the database schema migrated, and the migration
/// needs the site's MariaDB reachable — so a stopped site is started for the
/// duration and left the way it was found.
pub async fn change_wp_version(state: &AppState, id: i64, version: &str) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let wp_version = resolve_wp_version(state, version);
    if wp_version.is_empty() {
        return Err(CmdError::Validation("no WordPress version given".into()));
    }

    step(state, "Moving to WordPress", &wp_version);

    // Fetch the release before touching a working install: a version that does
    // not exist upstream should fail with nothing changed.
    let core_cache = precache_wordpress(state, &wp_version)?;
    let wp_phar = ensure_tool(state, wppond_runtime::Tool::WpCli, "2.12.0")?;

    let was_running = site.status == SiteStatus::Running;
    if !was_running {
        start_site(state, id).await?;
    }

    step(
        state,
        "Replacing WordPress core and migrating the database —",
        "this takes a while",
    );
    let prov = provisioner_for(state, &site, wp_phar, &wp_version, &core_cache);
    let result = prov
        .change_core_version(&provision_spec(state, &site, &wp_version))
        .await;

    if !was_running {
        // Leave the site as it was found.
        let _ = stop_site(state, id).await;
    }
    result?;

    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    step_done(state, "Now running", format!("WordPress {wp_version}"));
    Ok(dto_for(state, &updated))
}

/// The URL a site is reached at, which follows its own scheme.
pub(crate) fn site_url(site: &Site) -> String {
    let scheme = if site.https { "https" } else { "http" };
    format!("{scheme}://{}", site.domain)
}

/// Turn HTTPS on or off for a site.
///
/// WordPress stores its own URLs, so the scheme is not just a proxy setting:
/// `WP_HOME` and `WP_SITEURL` in wp-config.php have to move with it, or every
/// page redirects to the scheme the site is no longer served over. Turning it on
/// also means the browser has to trust the local CA, which is reported rather
/// than assumed.
pub async fn set_site_https(state: &AppState, id: i64, on: bool) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    if site.https == on {
        return Ok(dto_for(state, &site));
    }

    step(
        state,
        if on {
            "Turning HTTPS on for"
        } else {
            "Turning HTTPS off for"
        },
        &site.name,
    );
    if on {
        // The certificate is issued at creation, but a site imported or created
        // before this existed may not have one.
        state.ca.issue_leaf(&state.tls_paths, &site.domain)?;
    }
    // The recorded URL is changed through WP-CLI, which needs the site's
    // database — so a stopped site is brought up for the duration.
    let was_running = site.status == SiteStatus::Running;
    if !was_running {
        start_site(state, id).await?;
    }
    repo::sites::set_https(&state.db, id, on)?;
    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;

    let mut warnings = Vec::new();
    // WordPress keeps its URL in one of two places depending on how the site was
    // provisioned, and getting it wrong means every page redirects to the scheme
    // the site no longer serves. The constants win when present, so they are
    // rewritten first; otherwise the options in the database are updated.
    step(state, "Updating the URL WordPress records for", &site.name);
    if rewrite_wp_url_constants(state, &updated)? {
        // wp-config.php named the URL and now names the new one.
    } else if let Err(e) = update_wp_url_options(state, &updated).await {
        warnings.push(format!(
            "WordPress still has the old URL recorded, so pages may redirect: {e}"
        ));
    }

    // Regenerate the site's config and the router's, so the scheme takes effect.
    if updated.status == SiteStatus::Running {
        let bins = resolve_binaries(state, &updated);
        let rt = SiteRuntime::new(build_site_spec(state, &updated));
        rt.render_all_config(&bins)
            .map_err(|e| CmdError::Service(e.to_string()))?;
        rt.stop(&state.supervisor).await?;
        if let Err(e) = rt.start(&state.supervisor, &bins).await {
            let _ = repo::sites::update_site_status(&state.db, id, SiteStatus::Error);
            return Err(e.into());
        }
        repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
        warnings.extend(access::ensure(state, &updated).await);
    }

    if !was_running {
        let _ = stop_site(state, id).await;
    }
    let final_site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    step_done(state, "Now serving", site_url(&final_site));
    let mut dto = dto_for(state, &final_site);
    dto.warnings = warnings;
    Ok(dto)
}

/// Move a site to a different domain.
///
/// The hostname is not just a label: it is in the hosts file, in the leaf
/// certificate, in both nginx configs, and — the part that outlives a restart —
/// written throughout WordPress's own database. Changing the row alone leaves a
/// site that resolves at the new name and then redirects the browser to the old
/// one, so every one of those moves together or the change is refused.
///
/// The site keeps its slug, directory and database name. Only the name it
/// answers to changes.
pub async fn change_domain(state: &AppState, id: i64, new_domain: &str) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let domain = sanitize_domain(new_domain)?;
    if domain == site.domain {
        return Ok(dto_for(state, &site));
    }
    if repo::sites::get_site_by_domain(&state.db, &domain)?.is_some() {
        return Err(CmdError::Conflict(format!(
            "domain {domain} already exists"
        )));
    }

    step(state, "Moving", format!("{} to {domain}", site.domain));
    let old_url = site_url(&site);
    let old_domain = site.domain.clone();

    // The new name needs its own leaf before the proxy is asked to serve it:
    // an https site whose certificate is still for the old name fails to start
    // nginx, not merely to validate in the browser.
    state.ca.issue_leaf(&state.tls_paths, &domain)?;

    // WordPress records its URL in its own database, so rewriting it needs the
    // site up — a stopped site is brought up for the duration and put back.
    let was_running = site.status == SiteStatus::Running;
    if !was_running {
        start_site(state, id).await?;
    }

    repo::sites::update_domain(&state.db, id, &domain)?;
    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;

    let mut warnings = Vec::new();
    step(state, "Updating the URL WordPress records for", &site.name);
    if rewrite_wp_url_constants(state, &updated)? {
        // wp-config.php named the URL and now names the new one. The database
        // still holds the old host inside content, so it is rewritten too.
    }
    if let Err(e) = search_replace_wp_url(state, &updated, &old_url).await {
        warnings.push(format!(
            "WordPress still has {old_domain} recorded in places, so some links \
             and images may point at the old name: {e}"
        ));
    }

    // Both nginx configs name the server; regenerate and restart so the new
    // name is the one being served.
    if updated.status == SiteStatus::Running {
        let bins = resolve_binaries(state, &updated);
        let rt = SiteRuntime::new(build_site_spec(state, &updated));
        rt.render_all_config(&bins)
            .map_err(|e| CmdError::Service(e.to_string()))?;
        rt.stop(&state.supervisor).await?;
        if let Err(e) = rt.start(&state.supervisor, &bins).await {
            let _ = repo::sites::update_site_status(&state.db, id, SiteStatus::Error);
            return Err(e.into());
        }
        repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
        // Re-points the site's managed hosts entry (the helper keys it by site
        // id, so the old hostname goes with it) and re-syncs the front proxy.
        warnings.extend(access::ensure(state, &updated).await);
    }

    // The old leaf is for a name this site no longer answers to. Failing to
    // remove it costs nothing, so it does not fail the move.
    if let Some(dir) = state.tls_paths.leaf_cert(&old_domain).parent() {
        let _ = std::fs::remove_dir_all(dir);
    }

    if !was_running {
        let _ = stop_site(state, id).await;
    }
    let final_site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    if let Some(tld) = hsts_preloaded_tld(&final_site.domain) {
        warnings.push(hsts_warning(tld, &final_site));
    }
    step_done(state, "Now serving", site_url(&final_site));
    let mut dto = dto_for(state, &final_site);
    dto.warnings = warnings;
    Ok(dto)
}

/// Rewrite every occurrence of the site's old URL through WP-CLI.
async fn search_replace_wp_url(state: &AppState, site: &Site, from_url: &str) -> CmdResult<()> {
    let wp_phar = ensure_tool(state, wppond_runtime::Tool::WpCli, "2.12.0")?;
    let wp_version = read_wp_version(&state.paths.site_app(&site.name));
    let prov = provisioner_for(state, site, wp_phar, &wp_version, &wp_cli_core_cache());
    prov.search_replace_url(&provision_spec(state, site, &wp_version), from_url)
        .await?;
    Ok(())
}

/// Rewrite `WP_HOME`/`WP_SITEURL` in wp-config.php, if they are there.
///
/// Returns whether the file actually named them: only the legacy provisioning
/// path (PHP too old for WP-CLI) writes those constants, and where they exist
/// they override whatever the database says.
fn rewrite_wp_url_constants(state: &AppState, site: &Site) -> CmdResult<bool> {
    let config = state.paths.site_app(&site.name).join("wp-config.php");
    let Ok(text) = std::fs::read_to_string(&config) else {
        return Ok(false); // not provisioned yet; the next provision writes it
    };
    let url = site_url(site);
    let mut found = false;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim_start();
        let key = if trimmed.starts_with("define('WP_HOME'") {
            Some("WP_HOME")
        } else if trimmed.starts_with("define('WP_SITEURL'") {
            Some("WP_SITEURL")
        } else {
            None
        };
        match key {
            Some(k) => {
                found = true;
                out.push_str(&format!("define('{k}', '{url}');\n"));
            }
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    if found {
        std::fs::write(&config, out).map_err(|e| CmdError::Internal(e.to_string()))?;
    }
    Ok(found)
}

/// Move the `home` and `siteurl` options through WP-CLI.
async fn update_wp_url_options(state: &AppState, site: &Site) -> CmdResult<()> {
    let wp_phar = ensure_tool(state, wppond_runtime::Tool::WpCli, "2.12.0")?;
    let wp_version = read_wp_version(&state.paths.site_app(&site.name));
    let prov = provisioner_for(state, site, wp_phar, &wp_version, &wp_cli_core_cache());
    prov.set_site_url(&provision_spec(state, site, &wp_version))
        .await?;
    Ok(())
}

/// A DTO with the fields that are read from disk rather than the store.
fn dto_for(state: &AppState, site: &Site) -> SiteDto {
    let mut dto = SiteDto::from(site);
    dto.wp_version = read_wp_version(&state.paths.site_app(&site.name));
    dto
}

/// Mint a single-use link that lands in wp-admin already logged in.
///
/// WordPress is the only thing that can set its own authentication cookie, so
/// the link is redeemed by the `wppond-magic-login` must-use plugin dropped in
/// at provisioning: it exchanges a token for a session and redirects. The token
/// is a five-minute, single-use transient, minted here through WP-CLI — so the
/// site has to be running, and its password is never handled.
pub async fn wp_admin_login(state: &AppState, id: i64, user: Option<&str>) -> CmdResult<String> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    if site.status != SiteStatus::Running {
        start_site(state, id).await?;
    }
    let wp_phar = ensure_tool(state, wppond_runtime::Tool::WpCli, "2.12.0")?;
    let wp_version = read_wp_version(&state.paths.site_app(&site.name));
    let prov = provisioner_for(state, &site, wp_phar, &wp_version, &wp_cli_core_cache());
    let spec = provision_spec(state, &site, &wp_version);
    // An explicit choice is checked against the site rather than trusted: a
    // stale pick from the UI must not mint a link for an account that has been
    // renamed, deleted, or demoted out of the administrator role.
    let admins = prov.admin_users(&spec).await?;
    let login = match user {
        Some(wanted) if admins.iter().any(|u| u == wanted) => wanted.to_string(),
        Some(wanted) => {
            return Err(CmdError::NotFound(format!(
                "{wanted} is not an administrator of this site"
            )))
        }
        None => admins[0].clone(),
    };
    Ok(prov.magic_login_url(&spec, &login).await?)
}

/// The site's administrator usernames, for choosing which one to log in as.
///
/// A site can have hundreds, so this hands back all of them and lets the UI
/// filter rather than picking one and hoping.
pub async fn list_admin_users(state: &AppState, id: i64) -> CmdResult<Vec<String>> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    if site.status != SiteStatus::Running {
        start_site(state, id).await?;
    }
    let wp_phar = ensure_tool(state, wppond_runtime::Tool::WpCli, "2.12.0")?;
    let wp_version = read_wp_version(&state.paths.site_app(&site.name));
    let prov = provisioner_for(state, &site, wp_phar, &wp_version, &wp_cli_core_cache());
    Ok(prov
        .admin_users(&provision_spec(state, &site, &wp_version))
        .await?)
}

/// A database engine a site can be set to use.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DbEngineOption {
    /// Stored in the site row: `mariadb` or `mysql`.
    pub id: String,
    pub label: String,
    pub available: bool,
    pub note: String,
}

/// The database engines a site can be switched between on this platform.
pub fn list_db_engines() -> Vec<DbEngineOption> {
    // Both are published for every supported target; which *versions* exist
    // does vary by architecture, and that is answered by list_db_versions.
    vec![
        DbEngineOption {
            id: "mariadb".into(),
            label: "MariaDB".into(),
            available: true,
            note: "What WordPress hosting most often runs. The default.".into(),
        },
        DbEngineOption {
            id: "mysql".into(),
            label: "MySQL".into(),
            available: !matches!(
                wppond_runtime::Platform::current(),
                wppond_runtime::Platform::MacArm64 | wppond_runtime::Platform::MacX64
            ),
            note: "Oracle MySQL, for matching a production host that runs it.".into(),
        },
    ]
}

/// Every version of `engine` installable on this platform, newest first.
pub async fn list_db_versions(state: &AppState, engine: &str) -> Result<Vec<String>, CmdError> {
    let cache_dir = state.paths.cache_dir().to_path_buf();
    let platform = wppond_runtime::Platform::current();
    let mysql = wppond_services::is_mysql(engine);
    tokio::task::spawn_blocking(move || {
        let ttl = wppond_runtime::versions::DEFAULT_TTL;
        if mysql {
            wppond_runtime::versions::mysql_versions(platform, &cache_dir, ttl)
        } else {
            wppond_runtime::versions::mariadb_versions(platform, &cache_dir, ttl)
        }
    })
    .await
    .map_err(|e| CmdError::Internal(e.to_string()))?
    .map_err(CmdError::from)
}

/// Move a site's database to another engine, or another version of the one it
/// is on.
///
/// The two engines' data directories are not interchangeable, and neither are
/// two distant versions of one engine, so this goes through SQL: dump from the
/// server that is running, put the old data directory aside, initialise a fresh
/// one with the new server, and load the dump back. If any step fails the old
/// data directory is put back and the site is left on the engine it had — a
/// half-migrated site would be worse than a refused switch.
/// Rename, retried briefly.
///
/// A database server that has just been stopped can still hold a handle for a
/// moment — routinely on Windows — and the rename that sets its data directory
/// aside then fails with access denied for a reason that has already gone away
/// by the time the user sees it.
fn rename_with_retry(from: &std::path::Path, to: &std::path::Path) -> CmdResult<()> {
    let mut last = None;
    for attempt in 0..5 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(200 * (attempt + 1)));
            }
        }
    }
    Err(CmdError::Internal(format!(
        "could not set the old data directory aside: {}",
        last.map(|e| e.to_string()).unwrap_or_default()
    )))
}

/// Put a site back on the engine it was using, and say so.
///
/// Every failure between stopping the old server and the new one being proven
/// ends here, so that none of them can leave the site down with its row saying
/// Running. `started` is the new runtime when it got as far as being started.
#[allow(clippy::too_many_arguments)]
async fn revert_database_move(
    state: &AppState,
    site: &Site,
    was_running: bool,
    started: Option<&SiteRuntime>,
    datadir: &std::path::Path,
    backup: &std::path::Path,
    target: &str,
    cause: CmdError,
) -> CmdError {
    if let Some(rt) = started {
        let _ = rt.stop(&state.supervisor).await;
    }
    // Whatever the new server made goes; the old data directory comes back.
    let _ = std::fs::remove_dir_all(datadir);
    if backup.exists() {
        let _ = std::fs::rename(backup, datadir);
    }
    if let Err(e) =
        repo::sites::update_database(&state.db, site.id, &site.db_engine, &site.db_version)
    {
        return CmdError::Internal(format!(
            "{cause}; and the site's record could not be put back to {} {} ({e}), so what the \
             app shows no longer matches what is on disk",
            site.db_engine, site.db_version
        ));
    }
    if was_running {
        let bins = resolve_binaries(state, site);
        let restarted = SiteRuntime::new(build_site_spec(state, site))
            .start(&state.supervisor, &bins)
            .await;
        // The status follows what actually happened: claiming Running for a
        // site that did not come back is the same defect one level down.
        let status = if restarted.is_ok() {
            SiteStatus::Running
        } else {
            SiteStatus::Error
        };
        let _ = repo::sites::update_site_status(&state.db, site.id, status);
    } else {
        let _ = repo::sites::update_site_status(&state.db, site.id, SiteStatus::Stopped);
    }
    CmdError::Service(format!(
        "the move to {target} failed, so the site was left on {} {}. Its data was not \
         touched. ({cause})",
        site.db_engine, site.db_version
    ))
}

pub async fn change_database(
    state: &AppState,
    id: i64,
    engine: &str,
    version: &str,
) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let engine = match engine.trim().to_ascii_lowercase().as_str() {
        "mariadb" | "" => "mariadb",
        "mysql" => "mysql",
        other => {
            return Err(CmdError::Validation(format!(
                "{other} is not a database engine WP Pond can run"
            )))
        }
    };
    let version = version.trim().to_string();
    if version.split('.').count() != 3 || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(CmdError::Validation(format!("{version} is not a version")));
    }
    if engine == site.db_engine && version == site.db_version {
        return Ok(dto_for(state, &site));
    }

    let engine_label = format!(
        "{} {version}",
        if engine == "mysql" {
            "MySQL"
        } else {
            "MariaDB"
        }
    );
    step(state, "Moving to", &engine_label);

    // Acquire the new server before touching the running one.
    let tool = if engine == "mysql" {
        wppond_runtime::Tool::MySql
    } else {
        wppond_runtime::Tool::MariaDb
    };
    ensure_tool(state, tool, &version)?;

    // The current server has to be up to dump from.
    let was_running = site.status == SiteStatus::Running;
    if !was_running {
        start_site(state, id).await?;
    }
    let old_bins = resolve_binaries(state, &site);
    let old_rt = SiteRuntime::new(build_site_spec(state, &site));
    let dump = state
        .paths
        .site_dir(&site.name)
        .join("db-export")
        .join(format!("{}-{}.sql", site.db_engine, site.db_version));
    step(
        state,
        "Exporting the database from",
        format!("{} {}", site.db_engine, site.db_version),
    );
    old_rt.dump_database(&old_bins, &dump).await?;
    old_rt.stop(&state.supervisor).await?;

    // Keep the old data directory until the new one is known to work.
    let datadir = state.paths.site_dir(&site.name).join("db");
    let backup = state
        .paths
        .site_dir(&site.name)
        .join(format!("db.{}-{}.bak", site.db_engine, site.db_version));
    let _ = std::fs::remove_dir_all(&backup);

    // Everything from here to the end of the migration goes through
    // `revert_database_move`. These steps used to be bare `?`s, and each one
    // returned with every service stopped and the row still saying Running:
    // the UI showed a running site whose URL did not load, and Start did
    // nothing until the user noticed and pressed Stop.
    let prepared = (|| -> CmdResult<(Site, Binaries, SiteRuntime)> {
        if datadir.exists() {
            rename_with_retry(&datadir, &backup)?;
        }
        repo::sites::update_database(&state.db, id, engine, &version)?;
        let updated = repo::sites::get_site(&state.db, id)?
            .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
        let bins = resolve_binaries(state, &updated);
        let rt = SiteRuntime::new(build_site_spec(state, &updated));
        Ok((updated, bins, rt))
    })();
    let (updated, new_bins, new_rt) = match prepared {
        Ok(v) => v,
        Err(e) => {
            return Err(revert_database_move(
                state,
                &site,
                was_running,
                None,
                &datadir,
                &backup,
                &engine_label,
                e,
            )
            .await)
        }
    };

    // Start (which initialises the fresh data directory) and load the dump.
    step(state, "Preparing a fresh data directory for", &engine_label);
    let migrated = match new_rt.start(&state.supervisor, &new_bins).await {
        Ok(()) => {
            step(state, "Importing the database into", &engine_label);
            new_rt.restore_database(&new_bins, &dump).await
        }
        Err(e) => Err(e),
    };

    if let Err(e) = migrated {
        return Err(revert_database_move(
            state,
            &site,
            was_running,
            Some(&new_rt),
            &datadir,
            &backup,
            &engine_label,
            e.into(),
        )
        .await);
    }

    // The dump loaded, so the old data directory is no longer the fallback —
    // the SQL export stays behind, which is small, while the directory is not.
    let _ = std::fs::remove_dir_all(&backup);
    repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;

    let mut warnings = Vec::new();
    if was_running {
        warnings.extend(access::ensure(state, &updated).await);
    } else {
        let _ = stop_site(state, id).await;
    }
    let final_site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    step_done(state, "Now running", &engine_label);
    let mut dto = dto_for(state, &final_site);
    dto.warnings = warnings;
    Ok(dto)
}

/// A web server a site can be set to use.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebServerOption {
    /// Stored in the site row: `nginx` or `apache`.
    pub id: String,
    pub label: String,
    /// The version that would be installed, when it is known ahead of time.
    pub version: Option<String>,
    /// Whether it can be used on this platform at all.
    pub available: bool,
    pub note: String,
}

/// The web servers a site can be switched between on this platform.
pub fn list_web_servers(state: &AppState) -> Vec<WebServerOption> {
    let apache =
        wppond_runtime::apachebundle::available_version(wppond_runtime::Platform::current());
    vec![
        WebServerOption {
            id: "nginx".into(),
            label: "nginx".into(),
            version: Some(state.config.default_nginx.clone()),
            available: true,
            note: "Fast, and what every site starts on. PHP runs behind it.".into(),
        },
        WebServerOption {
            label: match &apache {
                Some(v) => format!("Apache {v}"),
                None => "Apache".into(),
            },
            note: match &apache {
                Some(_) => "Serves the webroot itself, so the site's .htaccess applies. \
                            Downloaded on first use."
                    .into(),
                None => "Not bundled for this platform yet.".into(),
            },
            available: apache.is_some(),
            version: apache,
            id: "apache".into(),
        },
    ]
}

/// Switch which web server serves a site.
///
/// The config for both servers is written on every start, so nothing here has to
/// worry about a stale file. What it does have to do is prove the new server
/// actually comes up: an httpd that dies on a bad directive would otherwise
/// leave a site that cannot be started, so a failed start rolls the choice back.
pub async fn change_web_server(state: &AppState, id: i64, server: &str) -> CmdResult<SiteDto> {
    let site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let choice = match server.trim().to_ascii_lowercase().as_str() {
        "nginx" => "nginx",
        "apache" | "httpd" => "apache",
        other => {
            return Err(CmdError::Validation(format!(
                "{other} is not a web server WP Pond can run"
            )))
        }
    };
    if choice == site.web_server {
        return Ok(dto_for(state, &site));
    }

    let server_label = if choice == "apache" {
        "Apache"
    } else {
        "nginx"
    };
    step(state, "Switching to", server_label);

    // Acquire the server before stopping anything. Apache is a package bundle
    // of its own, ~20 MB, fetched the first time it is chosen.
    if choice == "apache" {
        let version = wppond_runtime::apachebundle::bundle()?.version;
        ensure_tool(state, wppond_runtime::Tool::Apache, &version)?;
    }

    let was_running = site.status == SiteStatus::Running;
    step(state, "Stopping", &site.name);
    SiteRuntime::new(build_site_spec(state, &site))
        .stop(&state.supervisor)
        .await?;
    step(state, "Writing configuration for", server_label);
    repo::sites::update_web_server(&state.db, id, choice)?;

    let updated = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    let bins = resolve_binaries(state, &updated);
    let start = SiteRuntime::new(build_site_spec(state, &updated))
        .start(&state.supervisor, &bins)
        .await;

    if let Err(e) = start {
        repo::sites::update_web_server(&state.db, id, &site.web_server)?;
        let _ = SiteRuntime::new(build_site_spec(state, &site))
            .stop(&state.supervisor)
            .await;
        if was_running {
            let bins = resolve_binaries(state, &site);
            let _ = SiteRuntime::new(build_site_spec(state, &site))
                .start(&state.supervisor, &bins)
                .await;
            repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
        } else {
            repo::sites::update_site_status(&state.db, id, SiteStatus::Stopped)?;
        }
        return Err(CmdError::Service(format!(
            "{choice} could not serve this site, so it was left on {}. ({e})",
            site.web_server
        )));
    }

    repo::sites::update_site_status(&state.db, id, SiteStatus::Running)?;
    let mut warnings = Vec::new();
    if was_running {
        warnings.extend(access::ensure(state, &updated).await);
    } else {
        let _ = stop_site(state, id).await;
    }

    let final_site = repo::sites::get_site(&state.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id} was removed")))?;
    step_done(state, "Now served by", server_label);
    let mut dto = dto_for(state, &final_site);
    dto.warnings = warnings;
    Ok(dto)
}

/// Install the local CA into the system trust store and into every browser's
/// own store. Returns whatever could not be done, for the UI to show.
pub async fn trust_ssl(state: &AppState) -> CmdResult<Vec<String>> {
    access::trust_ca(state).await
}

/// Validate a hostname typed by the user, or say why it cannot be one.
///
/// Rejecting rather than silently correcting: a domain is what the user will
/// type into the browser, so quietly turning `my site.local` into
/// `my-site.local` hands them a name they did not ask for and will not
/// remember. The one liberty taken is case — hostnames are case-insensitive and
/// every other part of the app stores them lowercase.
fn sanitize_domain(s: &str) -> CmdResult<String> {
    let domain = s.trim().trim_end_matches('.').to_lowercase();
    if domain.is_empty() {
        return Err(CmdError::Validation("enter a domain".into()));
    }
    // 253 is the length of a name in the wire format; a longer one cannot be
    // looked up whatever the hosts file says.
    if domain.len() > 253 {
        return Err(CmdError::Validation("that domain is too long".into()));
    }
    if !domain.contains('.') {
        return Err(CmdError::Validation(format!(
            "{domain} has no extension — try {domain}.local"
        )));
    }
    for label in domain.split('.') {
        if label.is_empty() {
            return Err(CmdError::Validation(
                "a domain cannot have an empty part between dots".into(),
            ));
        }
        if label.len() > 63 {
            return Err(CmdError::Validation(format!(
                "“{label}” is too long for one part of a domain"
            )));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(CmdError::Validation(format!(
                "“{label}” cannot start or end with a hyphen"
            )));
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(CmdError::Validation(format!(
                "“{label}” may only contain letters, digits and hyphens"
            )));
        }
    }
    Ok(domain)
}

/// Extensions browsers force HTTPS on, whatever the site is served over.
///
/// Chrome and Firefox ship `.dev` and `.app` in the HSTS preload list, so a
/// plain-HTTP site on one of them is rewritten to `https://` before a request
/// is ever made — the browser reports a connection failure and nothing in the
/// app is at fault. The user is told rather than stopped: with HTTPS on, these
/// names are fine.
fn hsts_preloaded_tld(domain: &str) -> Option<&'static str> {
    ["dev", "app", "foo", "page", "new"]
        .into_iter()
        .find(|tld| domain.rsplit('.').next() == Some(tld))
}

fn sanitize_slug(s: &str) -> String {
    let collapsed: String = s
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    collapsed.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_keeps_what_the_user_typed() {
        // Only case and a trailing root dot are normalized; the name itself is
        // the one the user will type into the browser.
        assert_eq!(sanitize_domain("My-Blog.TEST").unwrap(), "my-blog.test");
        assert_eq!(sanitize_domain("  site.local.  ").unwrap(), "site.local");
        assert_eq!(
            sanitize_domain("a.b.c.localhost").unwrap(),
            "a.b.c.localhost"
        );
    }

    #[test]
    fn domain_rejects_what_cannot_be_a_hostname() {
        // Each of these would otherwise reach nginx or the hosts file and fail
        // there, where the user cannot see why.
        for bad in [
            "",
            "nodots",
            "double..dot.local",
            ".leading.local",
            "-lead.local",
            "trail-.local",
            "under_score.local",
            "has space.local",
            "sla/sh.local",
        ] {
            assert!(
                sanitize_domain(bad).is_err(),
                "{bad:?} should not be accepted as a domain"
            );
        }
    }

    #[test]
    fn hsts_preloaded_extensions_are_recognised() {
        // Matched on the last label only: a site literally named "dev.local" is
        // not on the preload list, and warning about it would be noise.
        assert_eq!(hsts_preloaded_tld("my-blog.dev"), Some("dev"));
        assert_eq!(hsts_preloaded_tld("my-blog.app"), Some("app"));
        assert_eq!(hsts_preloaded_tld("dev.local"), None);
        assert_eq!(hsts_preloaded_tld("my-blog.test"), None);
    }

    #[test]
    fn only_paths_inside_the_data_tree_are_removable() {
        let sites = std::path::Path::new("/data/wppond/sites");
        // What a site row produces.
        assert!(is_inside(sites, &sites.join("demo")));
        // What must never be deleted.
        assert!(!is_inside(sites, sites), "the sites directory itself");
        assert!(!is_inside(sites, std::path::Path::new("/data/wppond")));
        assert!(!is_inside(sites, std::path::Path::new("/etc")));
        assert!(!is_inside(
            sites,
            std::path::Path::new("/data/wppond/ca/sites/x")
        ));
    }

    #[test]
    fn slugs_are_sanitized() {
        assert_eq!(sanitize_slug("My Site!"), "my-site");
        assert_eq!(sanitize_slug("  Hello_World  "), "hello-world");
        assert_eq!(sanitize_slug("a.b.c"), "a-b-c");
        assert_eq!(sanitize_slug("---"), "");
    }
}
