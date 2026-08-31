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
    let original = std::fs::read_to_string(&path).unwrap_or_default();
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

    #[test]
    fn add_remove_roundtrip_is_idempotent() {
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
}
