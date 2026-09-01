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
use wppond_proto::HOSTS_BLOCK_BEGIN;
use wppond_router::Router;
use wppond_store::Site;

use crate::elevate;
use crate::error::{CmdError, CmdResult};
use crate::state::AppState;

/// Why a site is (or is not) reachable at its URL.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SiteAccess {
    pub domain: String,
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
    text.lines()
        .skip_while(|l| l.trim() != HOSTS_BLOCK_BEGIN)
        .any(|l| {
            l.split('#')
                .next()
                .is_some_and(|entry| entry.split_whitespace().any(|w| w == domain))
        })
}

/// Whether the OS resolves `domain` to loopback. This is the check that matches
/// what the browser does — a hosts entry the resolver has not picked up yet
/// still fails, and that is worth telling the user apart from a missing entry.
async fn resolves(domain: &str) -> bool {
    tokio::net::lookup_host((domain, 443))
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
    let mut a = SiteAccess {
        domain: site.domain.clone(),
        hosts_entry: hosts_has(&site.domain),
        resolves: resolves(&site.domain).await,
        router_up: accepting(443).await,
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
    if !a.router_up {
        // Whether *this* process may bind 80 is not the same question as whether
        // the bundled nginx may — it holds the capability, we never do — so this
        // is a hint about what "Fix site access" will try, not a diagnosis.
        a.needs_port_grant = wppond_router::needs_port_privilege();
        a.messages.push(if a.needs_port_grant {
            "the front proxy is not serving on 443 — “Fix site access” will grant it \
             permission to bind 80/443 (asks for your password once)"
                .to_string()
        } else {
            "the front proxy is not serving on 443".to_string()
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

/// Install the local CA into the system trust store.
pub async fn trust_ca(state: &AppState) -> CmdResult<()> {
    let ca_cert = state.tls_paths.ca_cert();
    elevate::run_ok(&[
        "install-ca".into(),
        "--cert-path".into(),
        ca_cert.display().to_string(),
        "--friendly-name".into(),
        "WP Pond Development CA".into(),
    ])
    .await
    .map(|_| ())
    .map_err(|e| CmdError::ElevationRequired(e.to_string()))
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
                 # END wppond managed block\n"
            ),
        )
        .unwrap();
        std::env::set_var("WPPOND_HOSTS_PATH", &hosts);

        assert!(hosts_has("inside.local"));
        // A line another tool wrote is not ours to claim as managed.
        assert!(!hosts_has("outside.local"));
        assert!(!hosts_has("absent.local"));

        std::env::remove_var("WPPOND_HOSTS_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
