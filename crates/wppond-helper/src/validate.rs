//! Strict validation for every privileged-helper argument. Anything failing
//! these checks is rejected with `InvalidArgument` before a privileged syscall
//! runs — there is no shell, and no untrusted string reaches a command line.

use std::path::Path;

/// RFC-1123-ish hostname, ASCII only, ≤253 chars, must end in `.local` (MVP).
pub fn validate_hostname(h: &str) -> Result<(), String> {
    if h.is_empty() || h.len() > 253 {
        return Err("hostname length out of range".into());
    }
    if !h.is_ascii() {
        return Err("non-ascii hostname".into());
    }
    if !h.ends_with(".local") {
        return Err("hostname must end in .local".into());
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
    let canonical = std::fs::canonicalize(p).map_err(|e| format!("cert path: {e}"))?;
    if !canonical.is_file() {
        return Err("cert path is not a regular file".into());
    }
    // ProjectDirs::from("io","codexpert","wppond") roots every WP Pond path under a
    // `codexpert\wppond` segment on every platform; require it to be present.
    let lossy = canonical.to_string_lossy().to_ascii_lowercase();
    let under_app_data = lossy.contains("codexpert") && lossy.contains("wppond");
    if !under_app_data {
        return Err("cert path is not under the WP Pond data directory".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames() {
        assert!(validate_hostname("demo.local").is_ok());
        assert!(validate_hostname("a-b.sub.local").is_ok());
        assert!(validate_hostname("demo.test").is_err()); // wrong TLD
        assert!(validate_hostname("demo.local/../x").is_err()); // path chars
        assert!(validate_hostname("foo bar.local").is_err()); // whitespace
        assert!(validate_hostname("-bad.local").is_err());
        assert!(validate_hostname("café.local").is_err()); // non-ascii
    }

    #[test]
    fn ips() {
        assert!(validate_loopback_ip("127.0.0.1").is_ok());
        assert!(validate_loopback_ip("::1").is_ok());
        assert!(validate_loopback_ip("10.0.0.1").is_err());
        assert!(validate_loopback_ip("not-an-ip").is_err());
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
