//! Idempotent, marker-bounded editing of the system hosts file. Only lines
//! between the managed markers are ever touched; everything else is preserved
//! byte-for-byte. Honors the `WPPOND_HOSTS_PATH` override for tests.

use std::path::PathBuf;

use wppond_proto::{HelperErrorCode, HelperResponse, HOSTS_BLOCK_BEGIN, HOSTS_BLOCK_END};

/// `(site_id, ip, hostname)`.
type Entry = (String, String, String);

fn hosts_path() -> PathBuf {
    if let Ok(p) = std::env::var("WPPOND_HOSTS_PATH") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        PathBuf::from(root)
            .join("System32")
            .join("drivers")
            .join("etc")
            .join("hosts")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/etc/hosts")
    }
}

pub fn add(site_id: &str, hostnames: &[String], ip: &str) -> HelperResponse {
    edit(
        |entries| {
            entries.retain(|e| e.0 != site_id);
            for h in hostnames {
                entries.push((site_id.to_string(), ip.to_string(), h.clone()));
            }
        },
        "add-hosts-entry",
    )
}

pub fn remove(site_id: &str) -> HelperResponse {
    edit(
        |entries| entries.retain(|e| e.0 != site_id),
        "remove-hosts-entry",
    )
}

fn edit(mutate: impl FnOnce(&mut Vec<Entry>), action: &str) -> HelperResponse {
    let path = hosts_path();
    let original = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        // No hosts file at all is the one case where "empty" is the truth, and
        // writing one is the right answer.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Anything else must stop here. `unwrap_or_default()` turned a file
        // that exists but cannot be decoded — one byte of a legacy code page in
        // a comment, a Latin-1 line carried in from an imported ad-block list —
        // into an empty string, and the rename below then replaced the entire
        // system hosts file with the managed block alone. `127.0.0.1 localhost`
        // and every other mapping on the machine went with it, written away by
        // a root process that reported success.
        Err(e) => {
            return err(
                action,
                format!(
                    "{} exists but could not be read ({e}); nothing was changed",
                    path.display()
                ),
            )
        }
    };
    let (outside, mut entries) = split(&original);
    mutate(&mut entries);
    let rebuilt = rebuild(&outside, &entries);

    if rebuilt == original {
        return ok(action, false);
    }

    // Atomic-ish write: temp file in the same directory, then rename.
    let tmp = path.with_extension("wppond.tmp");
    if let Err(e) = std::fs::write(&tmp, &rebuilt) {
        return err(action, e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return err(action, e.to_string());
    }

    // The hosts file changed — flush the OS DNS cache so the new mapping takes
    // effect immediately instead of waiting for the cache to expire.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("ipconfig")
            .arg("/flushdns")
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    // systemd-resolved caches negative answers, so a name that was looked up
    // before the entry existed keeps returning NXDOMAIN until it is flushed.
    // Both spellings are tried because the tool was renamed in systemd 239.
    #[cfg(target_os = "linux")]
    {
        let flushed = std::process::Command::new("resolvectl")
            .arg("flush-caches")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !flushed {
            let _ = std::process::Command::new("systemd-resolve")
                .arg("--flush-caches")
                .output();
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("dscacheutil")
            .arg("-flushcache")
            .output();
    }

    ok(action, true)
}

fn ok(action: &str, changed: bool) -> HelperResponse {
    HelperResponse::Ok {
        action: action.into(),
        changed,
        detail: serde_json::Value::Null,
    }
}

fn err(action: &str, message: String) -> HelperResponse {
    HelperResponse::Error {
        action: action.into(),
        code: HelperErrorCode::HostsIo,
        message,
    }
}

/// Split into (lines outside the managed block, parsed managed entries).
fn split(content: &str) -> (Vec<String>, Vec<Entry>) {
    let mut outside = Vec::new();
    let mut entries = Vec::new();
    let mut in_block = false;
    for line in content.lines() {
        let t = line.trim();
        if t == HOSTS_BLOCK_BEGIN {
            in_block = true;
            continue;
        }
        if t == HOSTS_BLOCK_END {
            in_block = false;
            continue;
        }
        if in_block {
            // Format: "<ip> <hostname> # site:<id>"
            if let Some((addr_host, tag)) = line.split_once('#') {
                let mut parts = addr_host.split_whitespace();
                if let (Some(ip), Some(host)) = (parts.next(), parts.next()) {
                    let site = tag.trim().strip_prefix("site:").unwrap_or("").to_string();
                    entries.push((site, ip.to_string(), host.to_string()));
                }
            }
        } else {
            outside.push(line.to_string());
        }
    }
    (outside, entries)
}

fn rebuild(outside: &[String], entries: &[Entry]) -> String {
    let mut out = String::new();
    for l in outside {
        out.push_str(l);
        out.push('\n');
    }
    if !entries.is_empty() {
        let mut sorted: Vec<&Entry> = entries.iter().collect();
        sorted.sort();
        sorted.dedup();
        out.push_str(HOSTS_BLOCK_BEGIN);
        out.push('\n');
        for (site, ip, host) in sorted {
            out.push_str(&format!("{ip} {host} # site:{site}\n"));
        }
        out.push_str(HOSTS_BLOCK_END);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `WPPOND_HOSTS_PATH` is process-global, so two tests pointing it at their
    /// own file at the same time write into each other's. Cargo runs tests in
    /// parallel by default, so they take turns here instead.
    static HOSTS_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Hold the lock for the duration of a test, surviving a poisoned mutex —
    /// a failure in one test should report itself, not cascade into the other.
    fn hosts_env_lock() -> std::sync::MutexGuard<'static, ()> {
        HOSTS_ENV.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn add_remove_roundtrip_is_idempotent() {
        let _guard = hosts_env_lock();
        let dir = std::env::temp_dir().join(format!("wppond-hosts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
        std::env::set_var("WPPOND_HOSTS_PATH", &hosts);

        // First add changes the file; second add is a no-op.
        assert!(matches!(
            add("1", &["a.local".into()], "127.0.0.1"),
            HelperResponse::Ok { changed: true, .. }
        ));
        assert!(matches!(
            add("1", &["a.local".into()], "127.0.0.1"),
            HelperResponse::Ok { changed: false, .. }
        ));

        let content = std::fs::read_to_string(&hosts).unwrap();
        assert!(content.contains("127.0.0.1 localhost")); // preserved verbatim
        assert!(content.contains("a.local # site:1"));

        // Remove drops only this site's lines and the now-empty block.
        assert!(matches!(
            remove("1"),
            HelperResponse::Ok { changed: true, .. }
        ));
        let content = std::fs::read_to_string(&hosts).unwrap();
        assert!(!content.contains("a.local"));
        assert!(!content.contains(HOSTS_BLOCK_BEGIN));
        assert!(content.contains("127.0.0.1 localhost"));

        std::env::remove_var("WPPOND_HOSTS_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A site may be created on any extension, so any extension has to reach
    /// the hosts file. This used to stop at validation with "hostname must end
    /// in .local" — after the site had already been made — leaving a site that
    /// existed and could not be resolved.
    #[test]
    fn an_unreadable_hosts_file_is_left_alone() {
        let _g = hosts_env_lock();
        let dir = std::env::temp_dir().join(format!("wppond-hosts-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        // A comment byte that is not valid UTF-8, ahead of real mappings.
        let contents: &[u8] = b"# caf\xe9 comment\n127.0.0.1 localhost\n10.0.0.5 nas\n";
        std::fs::write(&hosts, contents).unwrap();
        std::env::set_var("WPPOND_HOSTS_PATH", &hosts);

        let resp = add("site-1", &["demo.local".to_string()], "127.0.0.1");
        std::env::remove_var("WPPOND_HOSTS_PATH");

        assert!(
            matches!(resp, HelperResponse::Error { .. }),
            "an undecodable hosts file must be refused, not treated as empty: {resp:?}"
        );
        // The machine's own mappings are still there, byte for byte.
        assert_eq!(std::fs::read(&hosts).unwrap(), contents);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_site_on_any_extension_reaches_the_hosts_file() {
        let _guard = hosts_env_lock();
        let dir = std::env::temp_dir().join(format!("wppond-hosts-any-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hosts = dir.join("hosts");
        std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
        std::env::set_var("WPPOND_HOSTS_PATH", &hosts);

        for (id, host) in [
            ("35", "tttt.ttt"),
            ("36", "shop.test"),
            ("37", "api.internal.corp"),
        ] {
            assert!(
                crate::validate::validate_hostname(host).is_ok(),
                "{host} should be a writable hostname"
            );
            assert!(matches!(
                add(id, &[host.to_string()], "127.0.0.1"),
                HelperResponse::Ok { changed: true, .. }
            ));
        }

        let content = std::fs::read_to_string(&hosts).unwrap();
        assert!(content.contains("tttt.ttt # site:35"));
        assert!(content.contains("shop.test # site:36"));
        assert!(content.contains("api.internal.corp # site:37"));
        assert!(content.contains("127.0.0.1 localhost")); // untouched

        std::env::remove_var("WPPOND_HOSTS_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
