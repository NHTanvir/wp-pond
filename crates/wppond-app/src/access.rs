//! Everything that stands between a created site and `https://<site>.local`
//! actually loading in a browser.
//!
//! Two of the three things a site needs are outside the app's own privileges:
//! the name has to resolve (a hosts-file entry) and the front proxy has to hold
//! ports 80/443 (on Linux, a capability on the bundled nginx). Both used to be
//! attempted once, best-effort, with failures reduced to a log line — so a site
//! that could never load looked exactly like one that worked. This module makes
//! that state inspectable, repairable, and reportable to the user.

use serde::Serialize;
use wppond_proto::{HOSTS_BLOCK_BEGIN, HOSTS_BLOCK_END};
use wppond_router::Router;
use wppond_store::Site;

use crate::elevate;
use crate::error::CmdResult;
use crate::state::AppState;

/// Why a site is (or is not) reachable at its URL.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SiteAccess {
    pub domain: String,
    /// The site is supposed to be up: its services were started. A stopped
    /// site is not an access problem, and must not be reported as one.
    pub running: bool,
    /// WP Pond's managed block in the system hosts file names this domain.
    pub hosts_entry: bool,
    /// The OS resolves the domain to a loopback address.
    pub resolves: bool,
    /// Something is accepting TLS on port 443.
    pub router_up: bool,
    /// The site's own nginx is accepting on its backend port.
    pub backend_up: bool,
    /// The bundled nginx needs the one-time privileged-port grant.
    pub needs_port_grant: bool,
    /// True when the site should load right now.
    pub ok: bool,
    /// Human-readable specifics, safe to show in the UI.
    pub messages: Vec<String>,
}

/// The system hosts file (the helper writes the same path).
fn hosts_path() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        std::path::PathBuf::from(root)
            .join("System32")
            .join("drivers")
            .join("etc")
            .join("hosts")
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(
            std::env::var("WPPOND_HOSTS_PATH").unwrap_or_else(|_| "/etc/hosts".into()),
        )
    }
}

/// Whether WP Pond's managed block already maps `domain`.
fn hosts_has(domain: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(hosts_path()) else {
        return false;
    };
    // Bounded by *both* markers. Stopping only at BEGIN made every line below
    // the block count as managed, so a user's own `192.168.1.50 demo.test`
    // further down the file read as ours: the loopback mapping was never
    // written, the domain kept resolving to their staging VM, and "Fix site
    // access" could not repair it however many times it was pressed.
    // Bound to a local: returning the iterator expression directly would drop
    // `text` while the borrow is still live.
    let found = managed_block(&text).any(|l| maps_domain(l, domain));
    found
}

/// The lines between the managed markers, and nothing outside them.
fn managed_block<'a>(text: &'a str) -> impl Iterator<Item = &'a str> + 'a {
    text.lines()
        .skip_while(|l| l.trim() != HOSTS_BLOCK_BEGIN)
        .take_while(|l| l.trim() != HOSTS_BLOCK_END)
}

/// A mapping for `domain` that WP Pond did not write, if the hosts file has one.
///
/// This is its own diagnosis because it is its own problem: the resolver
/// answers from the first matching line, so an entry above the managed block
/// wins over ours, and nothing WP Pond is allowed to do can change that. Only
/// the user can remove it.
fn hosts_conflict_outside_block(domain: &str) -> Option<String> {
    let text = std::fs::read_to_string(hosts_path()).ok()?;
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == HOSTS_BLOCK_BEGIN {
            inside = true;
        } else if trimmed == HOSTS_BLOCK_END {
            inside = false;
        } else if !inside && maps_domain(line, domain) {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Whether one hosts-file line maps `domain`, ignoring any trailing comment.
fn maps_domain(line: &str, domain: &str) -> bool {
    line.split('#')
        .next()
        .is_some_and(|entry| entry.split_whitespace().any(|w| w == domain))
}

/// Whether the OS resolves `domain` to loopback. This is the check that matches
/// what the browser does — a hosts entry the resolver has not picked up yet
/// still fails, and that is worth telling the user apart from a missing entry.
async fn resolves(domain: &str) -> bool {
    // The port is irrelevant to a name lookup; 80 is simply always meaningful.
    tokio::net::lookup_host((domain, 80))
        .await
        .map(|mut addrs| addrs.any(|a| a.ip().is_loopback()))
        .unwrap_or(false)
}

async fn accepting(port: u16) -> bool {
    tokio::time::timeout(
        std::time::Duration::from_millis(700),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map(|r| r.is_ok())
    .unwrap_or(false)
}

/// Report what is and is not in place for one site.
pub async fn inspect(site: &Site) -> SiteAccess {
    // Which port the front proxy serves this site on depends on the site: an
    // http site has no 443 server block at all, so probing 443 for it would
    // report a working site as broken.
    let front_port = if site.https { 443 } else { 80 };
    let running = site.status == wppond_store::SiteStatus::Running;
    let mut a = SiteAccess {
        domain: site.domain.clone(),
        running,
        hosts_entry: hosts_has(&site.domain),
        resolves: resolves(&site.domain).await,
        router_up: accepting(front_port).await,
        backend_up: accepting(site.http_port).await,
        needs_port_grant: false,
        ok: false,
        messages: Vec::new(),
    };
    if !a.hosts_entry {
        a.messages.push(format!(
            "{} is not in the hosts file, so the browser cannot resolve it",
            site.domain
        ));
    } else if !a.resolves {
        a.messages.push(format!(
            "{} is in the hosts file but the system resolver has not picked it up yet",
            site.domain
        ));
    }
    // Named whether or not the managed entry is in place: with a conflicting
    // line of their own the user sees whatever that line points at, and the
    // diagnosis above would otherwise blame the resolver for it.
    if let Some(line) = hosts_conflict_outside_block(&site.domain) {
        a.messages.push(format!(
            "the hosts file maps {} outside WP Pond's block (“{line}”) — that line is not              ours to change, and while it is above WP Pond's entries it is the one the              resolver answers from",
            site.domain
        ));
    }
    // A site that was never started explains its own silence, and everything
    // below would misattribute it. The front proxy is only brought up for
    // sites that are running, so a stopped site used to produce "the front
    // proxy is not serving on 80 — “Fix site access” will grant it permission
    // to bind 80/443 (asks for your password once)" — an authentication prompt
    // offered for a component that was not broken — together with "the site
    // itself is not running", for a site the UI was already showing as
    // stopped. Reporting one cause, the real one, is the whole fix.
    if !running {
        a.messages
            .push(format!("{} is not started — press Start", site.name));
        return a;
    }

    if !a.router_up {
        // Whether *this* process may bind 80 is not the same question as whether
        // the bundled nginx may — it holds the capability, we never do — so this
        // is a hint about what "Fix site access" will try, not a diagnosis.
        a.needs_port_grant = wppond_router::needs_port_privilege();
        a.messages.push(if a.needs_port_grant {
            format!(
                "the front proxy is not serving on {front_port} — “Fix site access” will \
                 grant it permission to bind 80/443 (asks for your password once)"
            )
        } else {
            format!("the front proxy is not serving on {front_port}")
        });
    }
    if !a.backend_up {
        a.messages
            .push("the site itself is not running (start it first)".to_string());
    }
    a.ok = a.resolves && a.router_up && a.backend_up;
    if a.ok {
        a.messages.clear();
    }
    a
}

/// Ask the elevated helper to map this site's domain to loopback.
pub async fn add_hosts_entry(site: &Site) -> Result<bool, elevate::ElevateError> {
    elevate::run_ok(&[
        "add-hosts-entry".into(),
        "--site-id".into(),
        site.id.to_string(),
        "--hostname".into(),
        site.domain.clone(),
        "--ip".into(),
        "127.0.0.1".into(),
    ])
    .await
}

/// Drop a site's managed hosts entry (best-effort; a leftover line is harmless).
pub async fn remove_hosts_entry(site_id: i64) {
    let _ = elevate::run_ok(&[
        "remove-hosts-entry".into(),
        "--site-id".into(),
        site_id.to_string(),
    ])
    .await;
}

/// Grant the bundled nginx the right to bind 80/443.
async fn grant_port_bind(state: &AppState) -> Result<bool, elevate::ElevateError> {
    let nginx = state
        .paths
        .nginx_dir(&state.config.default_nginx)
        .join(wppond_services::exe_name("nginx"));
    elevate::run_ok(&[
        "allow-port-bind".into(),
        "--exe".into(),
        nginx.display().to_string(),
    ])
    .await
}

/// Bring the front proxy up for every site, granting the privileged-port
/// permission if that is what is missing.
///
/// Returns the messages worth surfacing; an empty vector means the proxy is
/// serving. `elevate` is false during ordinary start/stop, where an
/// authentication prompt would be an ambush — it is only true when the user
/// explicitly asked to fix access.
pub async fn sync_router(state: &AppState, may_elevate: bool) -> Vec<String> {
    let routes = match crate::ops::all_routes(state) {
        Ok(r) => r,
        Err(e) => return vec![e.to_string()],
    };
    match state.router.sync(&routes).await {
        Ok(()) => Vec::new(),
        Err(wppond_router::RouterError::PortPrivilege) if may_elevate => {
            match grant_port_bind(state).await {
                Ok(_) => match state.router.sync(&routes).await {
                    Ok(()) => Vec::new(),
                    Err(e) => vec![format!("front proxy still cannot start: {e}")],
                },
                Err(e) => vec![format!("could not grant nginx the privileged ports: {e}")],
            }
        }
        Err(e @ wppond_router::RouterError::PortPrivilege) => vec![format!(
            "{e} — use “Fix site access” to grant it (asks for your password once)"
        )],
        Err(e) => vec![format!("front proxy: {e}")],
    }
}

/// Do everything needed for `https://<domain>` to load, prompting for
/// administrator rights when required, and report what is still missing.
pub async fn repair(state: &AppState, site: &Site) -> CmdResult<SiteAccess> {
    let mut problems: Vec<String> = Vec::new();

    // Each helper call is its own authentication prompt, so the entry is only
    // rewritten when it is actually missing — otherwise fixing the ports would
    // ask for a password twice for no reason.
    if !hosts_has(&site.domain) {
        if let Err(e) = add_hosts_entry(site).await {
            problems.push(format!("hosts file: {e}"));
        }
    }
    problems.extend(sync_router(state, true).await);

    let mut access = inspect(site).await;
    if !access.ok {
        // Keep the concrete failures (which name the fix) ahead of the generic
        // "not reachable" observations.
        problems.extend(std::mem::take(&mut access.messages));
        access.messages = problems;
    }
    Ok(access)
}

/// The best-effort version run as part of create/start: never prompts, never
/// fails the operation, and hands back warnings for the UI to show.
pub async fn ensure(state: &AppState, site: &Site) -> Vec<String> {
    let mut warnings = Vec::new();
    if !hosts_has(&site.domain) {
        // With pkexec available this prompts once and then just works; without
        // it, the error carries the command the user can run instead.
        if let Err(e) = add_hosts_entry(site).await {
            warnings.push(format!("{} will not resolve — {e}", site.domain));
        }
    }
    warnings.extend(sync_router(state, false).await);
    warnings
}

/// The name the CA is filed under in every store.
const CA_NICKNAME: &str = "WP Pond Development CA";

/// Install the local CA everywhere a browser will look for it.
///
/// Two stores, for two reasons. The system bundle needs root and is what
/// command-line tools read. Browsers on Linux do not read it at all: Chrome and
/// every Chromium derivative use a per-user NSS database under `~/.pki/nssdb`,
/// and each Firefox profile has its own — which is why "Trust certificate" could
/// report success while the browser still showed
/// `ERR_CERT_AUTHORITY_INVALID`. Those live in the user's home, so they need no
/// privilege and are done here rather than in the helper.
pub async fn trust_ca(state: &AppState) -> CmdResult<Vec<String>> {
    let ca_cert = state.tls_paths.ca_cert();
    let mut warnings = Vec::new();

    if let Err(e) = elevate::run_ok(&[
        "install-ca".into(),
        "--cert-path".into(),
        ca_cert.display().to_string(),
        "--friendly-name".into(),
        CA_NICKNAME.into(),
    ])
    .await
    {
        // Worth reporting, but not fatal: the browser stores below are what
        // actually decide whether the site loads without a warning.
        warnings.push(format!("system trust store: {e}"));
    }

    warnings.extend(trust_ca_in_browser_stores(&ca_cert).await);
    Ok(warnings)
}

/// Add the CA to every per-user certificate database on this machine.
#[cfg(not(windows))]
async fn trust_ca_in_browser_stores(ca_cert: &std::path::Path) -> Vec<String> {
    let Some(certutil) = which_certutil() else {
        return vec![format!(
            "browsers keep their own certificate store and `certutil` is not installed, so              the CA could not be added to it. Install it (Debian/Ubuntu: `sudo apt install              libnss3-tools`) and press Trust certificate again, or add {} to your browser by              hand.",
            ca_cert.display()
        )];
    };

    let mut warnings = Vec::new();
    let mut touched = 0usize;
    for db in browser_cert_dbs() {
        match add_to_nss_db(&certutil, &db, ca_cert).await {
            Ok(()) => touched += 1,
            Err(e) => warnings.push(format!("{}: {e}", db.display())),
        }
    }
    if touched == 0 && warnings.is_empty() {
        warnings.push("no browser certificate store was found to add the CA to".into());
    }
    warnings
}

#[cfg(windows)]
async fn trust_ca_in_browser_stores(_ca_cert: &std::path::Path) -> Vec<String> {
    // Windows browsers read the system store the helper just wrote to.
    Vec::new()
}

#[cfg(not(windows))]
fn which_certutil() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join("certutil"))
        .find(|p| p.is_file())
}

/// Every per-user NSS database worth writing to.
///
/// `~/.pki/nssdb` is shared by Chrome, Chromium and their derivatives; Firefox
/// keeps one per profile, and the snap package puts those somewhere else again.
#[cfg(not(windows))]
fn browser_cert_dbs() -> Vec<std::path::PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
        return Vec::new();
    };
    let mut dbs = vec![home.join(".pki").join("nssdb")];
    for root in [
        home.join(".mozilla").join("firefox"),
        home.join("snap/firefox/common/.mozilla/firefox"),
        home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
    ] {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            // A profile is a directory with an NSS database in it.
            if p.join("cert9.db").exists() || p.join("cert8.db").exists() {
                dbs.push(p);
            }
        }
    }
    dbs
}

/// Add the CA to one NSS database, creating it if this is a fresh profile.
#[cfg(not(windows))]
async fn add_to_nss_db(
    certutil: &std::path::Path,
    db: &std::path::Path,
    ca_cert: &std::path::Path,
) -> Result<(), String> {
    let target = format!("sql:{}", db.display());
    if !db.join("cert9.db").exists() {
        // Chrome creates its database on first launch; a user who has not
        // started it yet would otherwise have nowhere to put the CA.
        std::fs::create_dir_all(db).map_err(|e| e.to_string())?;
        let out = tokio::process::Command::new(certutil)
            .args(["-N", "--empty-password", "-d", &target])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "could not create the certificate database: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    // Replacing an existing entry is the point of deleting first: -A on a
    // duplicate nickname fails, so re-pressing Trust certificate would error.
    let _ = tokio::process::Command::new(certutil)
        .args(["-D", "-n", CA_NICKNAME, "-d", &target])
        .output()
        .await;
    // "C,," trusts it to issue server certificates and nothing else.
    let out = tokio::process::Command::new(certutil)
        .args(["-A", "-n", CA_NICKNAME, "-t", "C,,", "-d", &target, "-i"])
        .arg(ca_cert)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_lookup_only_trusts_the_managed_block() {
        let dir = std::env::temp_dir().join(format!("wppond-access-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        std::fs::write(
            &hosts,
            format!(
                "127.0.0.1 localhost\n\
                 127.0.0.1 outside.local # someone else\n\
                 {HOSTS_BLOCK_BEGIN}\n\
                 127.0.0.1 inside.local # site:3\n\
                 {HOSTS_BLOCK_END}\n\
                 192.168.1.50 below.local\n"
            ),
        )
        .unwrap();
        std::env::set_var("WPPOND_HOSTS_PATH", &hosts);

        assert!(hosts_has("inside.local"));
        // A line another tool wrote is not ours to claim as managed, wherever
        // in the file it sits: above the block, or below the END marker.
        assert!(!hosts_has("outside.local"));
        assert!(!hosts_has("below.local"));
        assert!(!hosts_has("absent.local"));

        // Both of those are reported as the user's own conflicting entries;
        // ours is not.
        assert_eq!(
            hosts_conflict_outside_block("outside.local").as_deref(),
            Some("127.0.0.1 outside.local # someone else")
        );
        assert_eq!(
            hosts_conflict_outside_block("below.local").as_deref(),
            Some("192.168.1.50 below.local")
        );
        assert_eq!(hosts_conflict_outside_block("inside.local"), None);

        std::env::remove_var("WPPOND_HOSTS_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn site(status: wppond_store::SiteStatus) -> Site {
        Site {
            id: 1,
            name: "demo".into(),
            domain: "demo.invalid".into(),
            path: "/nonexistent".into(),
            php_version: "8.3.0".into(),
            web_server: "nginx".into(),
            db_engine: "mariadb".into(),
            db_version: "11.4.4".into(),
            db_name: "demo".into(),
            // Ports nothing is listening on, so every probe is a real negative.
            http_port: 1,
            https_port: 2,
            https: false,
            status,
            xdebug_enabled: false,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    /// A site the user has not started must not be reported as an access
    /// failure: it used to claim the front proxy was not serving on 80 and
    /// offer to ask for a password, for a site that simply was not running.
    #[tokio::test]
    async fn a_stopped_site_reports_only_that_it_is_stopped() {
        let a = inspect(&site(wppond_store::SiteStatus::Stopped)).await;
        assert!(!a.running);
        assert!(!a.ok);
        assert!(
            a.messages.iter().any(|m| m.contains("not started")),
            "{:?}",
            a.messages
        );
        assert!(
            !a.messages.iter().any(|m| m.contains("front proxy")),
            "a stopped site must not blame the front proxy: {:?}",
            a.messages
        );
        assert!(
            !a.messages.iter().any(|m| m.contains("Fix site access")),
            "a stopped site must not offer an authentication prompt: {:?}",
            a.messages
        );
    }

    /// The same site, marked running, is the case the diagnosis is for: its
    /// backend port is silent, and that is worth saying. (Whether the front
    /// proxy holds port 80 is a property of the machine the test runs on, so
    /// it is deliberately not asserted here.)
    #[tokio::test]
    async fn a_running_site_with_a_silent_backend_is_diagnosed() {
        let a = inspect(&site(wppond_store::SiteStatus::Running)).await;
        assert!(a.running);
        assert!(!a.ok);
        assert!(
            a.messages
                .iter()
                .any(|m| m.contains("the site itself is not running")),
            "{:?}",
            a.messages
        );
    }
}
