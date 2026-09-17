//! Strict validation for every privileged-helper argument. Anything failing
//! these checks is rejected with `InvalidArgument` before a privileged syscall
//! runs — there is no shell, and no untrusted string reaches a command line.

use std::path::Path;

/// RFC-1123-ish hostname: ASCII only, ≤253 chars, at least two labels.
///
/// The extension is deliberately not restricted. This used to demand `.local`,
/// which made every other extension a site could be created with — `.test`,
/// `.internal`, a company's own — fail here instead of in the app, after the
/// site had already been made, with an error naming a rule nothing else
/// enforced.
///
/// That whitelist was never the security boundary it looked like. The helper is
/// re-authenticated through `pkexec`/`sudo` on every call, so anyone who can
/// reach it can already edit the hosts file directly; refusing `.test` denied
/// them nothing they did not already have. What actually protects this action
/// is below and unchanged: the syntax is checked in full, so no whitespace,
/// path separator, comment character or non-ASCII byte can reach the file, and
/// the address is required to be loopback.
pub fn validate_hostname(h: &str) -> Result<(), String> {
    if h.is_empty() || h.len() > 253 {
        return Err("hostname length out of range".into());
    }
    if !h.is_ascii() {
        return Err("non-ascii hostname".into());
    }
    // A bare single-label name is not a site domain, and mapping one would
    // shadow a real host on the network rather than name a local site.
    if !h.contains('.') {
        return Err("hostname must have an extension, such as .local or .test".into());
    }
    for label in h.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("invalid hostname label length".into());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("hostname label may not start/end with '-'".into());
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("invalid character in hostname".into());
        }
    }
    Ok(())
}

/// Only loopback addresses (127.0.0.1 / ::1) are accepted in the MVP.
pub fn validate_loopback_ip(ip: &str) -> Result<std::net::IpAddr, String> {
    let addr: std::net::IpAddr = ip.parse().map_err(|_| "invalid IP address".to_string())?;
    if !addr.is_loopback() {
        return Err("IP must be a loopback address".into());
    }
    Ok(addr)
}

/// A 40-character hex SHA-1 thumbprint, normalized to uppercase.
pub fn validate_thumbprint(t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.len() != 40 || !t.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("thumbprint must be 40 hex characters".into());
    }
    Ok(t.to_ascii_uppercase())
}

/// The cert path must canonicalize (resolving any symlink/junction) to a regular
/// file under WP Pond's own app-data tree. This stops a caller from pointing the
/// elevated `certutil -addstore ROOT` at an arbitrary file via a crafted link.
pub fn validate_cert_file(p: &Path) -> Result<(), String> {
    let canonical = under_wppond_data(p, "cert path")?;
    if !canonical.is_file() {
        return Err("cert path is not a regular file".into());
    }
    Ok(())
}

/// The web-server binary that may be granted privileged-port binding.
///
/// It must be one of the bundled servers, sitting inside WP Pond's own
/// `runtimes/` cache. Without the second half of that check, a crafted symlink
/// could aim the elevated `setcap` at any binary on the system.
pub fn validate_server_exe(p: &Path) -> Result<(), String> {
    let canonical = under_wppond_data(p, "server path")?;
    if !canonical.is_file() {
        return Err("server path is not a regular file".into());
    }
    if !has_component(&canonical, "runtimes") {
        return Err("server path is not under the WP Pond runtimes cache".into());
    }
    let stem = canonical
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(stem.as_str(), "nginx" | "httpd" | "apache2") {
        return Err(format!("{stem} is not a bundled web server"));
    }
    Ok(())
}

/// Canonicalize `p` and require it to live under WP Pond's data tree.
///
/// `ProjectDirs::from("io","codexpert","wppond")` roots everything under a
/// literal `wppond` directory on every platform (Windows adds a `codexpert`
/// parent; XDG does not), so that component — not the Windows-only pair — is
/// what the check can rely on.
fn under_wppond_data(p: &Path, what: &str) -> Result<std::path::PathBuf, String> {
    let canonical = std::fs::canonicalize(p).map_err(|e| format!("{what}: {e}"))?;
    if !has_component(&canonical, "wppond") {
        return Err(format!("{what} is not under the WP Pond data directory"));
    }
    Ok(canonical)
}

fn has_component(p: &Path, want: &str) -> bool {
    p.components()
        .any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case(want))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames() {
        assert!(validate_hostname("demo.local").is_ok());
        assert!(validate_hostname("a-b.sub.local").is_ok());
        // Any extension a site can be created with must be writable here, or
        // the site exists and then cannot be reached.
        assert!(validate_hostname("demo.test").is_ok());
        assert!(validate_hostname("tttt.ttt").is_ok());
        assert!(validate_hostname("demo.internal.corp").is_ok());
        // What the syntax check is actually for: nothing that could break out
        // of a hosts-file entry or name something other than a host.
        assert!(validate_hostname("demo.local/../x").is_err()); // path chars
        assert!(validate_hostname("foo bar.local").is_err()); // whitespace
        assert!(validate_hostname("demo.local#comment").is_err()); // comment char
        assert!(validate_hostname("demo.local\n127.0.0.1 evil").is_err()); // new line
        assert!(validate_hostname("-bad.local").is_err());
        assert!(validate_hostname("café.local").is_err()); // non-ascii
        assert!(validate_hostname("singlelabel").is_err()); // no extension
        assert!(validate_hostname("").is_err());
    }

    #[test]
    fn ips() {
        assert!(validate_loopback_ip("127.0.0.1").is_ok());
        assert!(validate_loopback_ip("::1").is_ok());
        assert!(validate_loopback_ip("10.0.0.1").is_err());
        assert!(validate_loopback_ip("not-an-ip").is_err());
    }

    #[test]
    fn a_bundled_server_binary_is_accepted_but_a_system_one_is_not() {
        let dir = std::env::temp_dir()
            .join(format!("wppond-validate-{}", std::process::id()))
            .join("wppond")
            .join("runtimes")
            .join("nginx")
            .join("1.30.4");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("nginx");
        std::fs::write(&exe, b"binary").unwrap();
        assert!(validate_server_exe(&exe).is_ok());

        // Right name, wrong tree: nothing outside WP Pond's cache is grantable.
        let outside = std::env::temp_dir().join(format!("nginx-{}", std::process::id()));
        std::fs::write(&outside, b"binary").unwrap();
        assert!(validate_server_exe(&outside).is_err());

        // Right tree, wrong program.
        let other = dir.join("sh");
        std::fs::write(&other, b"binary").unwrap();
        assert!(validate_server_exe(&other).is_err());

        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("wppond-validate-{}", std::process::id())),
        );
    }

    #[test]
    fn thumbprints() {
        assert_eq!(
            validate_thumbprint("abcdef0123456789abcdef0123456789abcdef01").unwrap(),
            "ABCDEF0123456789ABCDEF0123456789ABCDEF01"
        );
        assert!(validate_thumbprint("tooshort").is_err());
        assert!(validate_thumbprint("zzzz0123456789abcdef0123456789abcdef0123").is_err());
    }
}
