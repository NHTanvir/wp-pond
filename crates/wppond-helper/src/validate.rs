//! Strict validation for every privileged-helper argument. Anything failing
//! these checks is rejected with `InvalidArgument` before a privileged syscall
//! runs — there is no shell, and no untrusted string reaches a command line.

use std::path::{Path, PathBuf};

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
/// file inside WP Pond's own data directory.
///
/// The canonical path is returned, and it is the one the privileged operation
/// must use. Resolving the caller's argument a second time would re-open a name
/// that a symlink can be repointed at between the check and the copy, which is
/// all it takes to make an arbitrary file a machine-wide trust anchor.
pub fn validate_cert_file(p: &Path) -> Result<PathBuf, String> {
    let canonical = under_wppond_data(p, "cert path")?;
    if !canonical.is_file() {
        return Err("cert path is not a regular file".into());
    }
    Ok(canonical)
}

/// The web-server binary that may be granted privileged-port binding.
///
/// It must be one of the bundled servers, sitting inside WP Pond's own
/// `runtimes/` cache. Without the second half of that check, a crafted symlink
/// could aim the elevated `setcap` at any binary on the system.
pub fn validate_server_exe(p: &Path) -> Result<PathBuf, String> {
    let canonical = under_wppond_data(p, "server path")?;
    if !canonical.is_file() {
        return Err("server path is not a regular file".into());
    }
    if !canonical.starts_with(wppond_data_dir()?.join("runtimes")) {
        return Err("server path is not under the WP Pond runtimes cache".into());
    }
    let stem = canonical
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(stem.as_str(), "nginx" | "httpd" | "apache2") {
        return Err(format!("{stem} is not a bundled web server"));
    }
    Ok(canonical)
}

/// WP Pond's data directory, as the *invoking* user's account resolves it.
///
/// The helper runs elevated, so it cannot ask its own environment: under
/// `pkexec` or `sudo` `$HOME` is root's, and `ProjectDirs` would answer
/// `/root/.local/share/wppond` — a directory the app never writes to. The
/// invoking account is recovered from what the launcher leaves behind
/// (`PKEXEC_UID`, `SUDO_UID`) and its home is read from the password database.
fn wppond_data_dir() -> Result<PathBuf, String> {
    // An explicit root wins, which is also how tests point this at a fixture.
    if let Some(dir) = std::env::var_os("WPPOND_DATA_DIR") {
        return Ok(PathBuf::from(dir));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let invoking_home = ["PKEXEC_UID", "SUDO_UID"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .filter_map(|v| v.trim().parse::<u32>().ok())
            .find_map(home_of_uid);
        match invoking_home {
            // Launched by a user through pkexec/sudo: that account's XDG data
            // directory, not this process's.
            Some(home) => Ok(home.join(".local/share/wppond")),
            // Already root, or launched some other way: the environment is the
            // only thing left to go on.
            None => {
                if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
                    return Ok(PathBuf::from(xdg).join("wppond"));
                }
                let home = std::env::var_os("HOME")
                    .ok_or_else(|| "no HOME to resolve the data directory from".to_string())?;
                Ok(PathBuf::from(home).join(".local/share/wppond"))
            }
        }
    }
    #[cfg(windows)]
    {
        // `ProjectDirs` roots data at %APPDATA%\codexpert\wppond. With
        // over-the-shoulder consent the helper runs as a different account, so
        // the user's own APPDATA is passed in rather than read from here.
        let appdata = std::env::var_os("APPDATA")
            .ok_or_else(|| "no APPDATA to resolve the data directory from".to_string())?;
        Ok(PathBuf::from(appdata).join("codexpert").join("wppond"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")
            .ok_or_else(|| "no HOME to resolve the data directory from".to_string())?;
        Ok(PathBuf::from(home)
            .join("Library/Application Support")
            .join("io.codexpert.wppond"))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn home_of_uid(uid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // getpwuid reads the password database, so this works for a user whose home
    // is not under /home and for a system account alike.
    unsafe {
        let pw = libc::getpwuid(uid as libc::uid_t);
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        let bytes = std::ffi::CStr::from_ptr((*pw).pw_dir).to_bytes();
        if bytes.is_empty() {
            return None;
        }
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
}

/// Canonicalize `p` and require it to be *contained* in WP Pond's data tree.
///
/// The old check only asked whether some component was literally named
/// `wppond`, which `mkdir -p /tmp/wppond` satisfies without any privilege — and
/// `/tmp/wppond/evil.crt` was then installed as a machine-wide trust anchor. A
/// component name is not a containment test; a prefix of the canonicalized root
/// is.
fn under_wppond_data(p: &Path, what: &str) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(p).map_err(|e| format!("{what}: {e}"))?;
    let root = wppond_data_dir()?;
    // The root is canonicalized too: without it, a data directory reached
    // through a symlinked home would never match its own contents.
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    if !canonical.starts_with(&root) {
        return Err(format!(
            "{what} is not inside the WP Pond data directory ({})",
            root.display()
        ));
    }
    Ok(canonical)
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

    /// `WPPOND_DATA_DIR` is process-global, so the tests that set it take turns.
    fn data_dir_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fixture(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wppond-validate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_bundled_server_binary_is_accepted_but_a_system_one_is_not() {
        let _g = data_dir_lock();
        let base = fixture("exe");
        let data = base.join("data");
        let dir = data.join("runtimes").join("nginx").join("1.30.4");
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("WPPOND_DATA_DIR", &data);

        let exe = dir.join("nginx");
        std::fs::write(&exe, b"binary").unwrap();
        // The canonical path comes back, and that is what gets the capability.
        assert_eq!(
            validate_server_exe(&exe).unwrap(),
            std::fs::canonicalize(&exe).unwrap()
        );

        // Right name, wrong tree: nothing outside WP Pond's cache is grantable.
        let outside = base.join("nginx");
        std::fs::write(&outside, b"binary").unwrap();
        assert!(validate_server_exe(&outside).is_err());

        // Right tree, wrong program.
        let other = dir.join("sh");
        std::fs::write(&other, b"binary").unwrap();
        assert!(validate_server_exe(&other).is_err());

        // Inside the data directory but not in the runtimes cache.
        let loose = data.join("nginx");
        std::fs::write(&loose, b"binary").unwrap();
        assert!(validate_server_exe(&loose).is_err());

        std::env::remove_var("WPPOND_DATA_DIR");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_directory_merely_named_wppond_is_not_the_data_directory() {
        let _g = data_dir_lock();
        let base = fixture("cert");
        let data = base.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("WPPOND_DATA_DIR", &data);

        // What any unprivileged account can create: `mkdir -p /tmp/wppond`.
        // It used to satisfy every check and became a machine-wide trust anchor.
        let planted = base.join("wppond");
        std::fs::create_dir_all(&planted).unwrap();
        let evil = planted.join("evil.crt");
        std::fs::write(&evil, b"-----BEGIN CERTIFICATE-----\n").unwrap();
        assert!(
            validate_cert_file(&evil).is_err(),
            "a path outside the data directory must be refused however it is named"
        );

        // The CA this app actually writes.
        let ca_dir = data.join("ca");
        std::fs::create_dir_all(&ca_dir).unwrap();
        let ca = ca_dir.join("rootCA.crt");
        std::fs::write(&ca, b"-----BEGIN CERTIFICATE-----\n").unwrap();
        assert_eq!(
            validate_cert_file(&ca).unwrap(),
            std::fs::canonicalize(&ca).unwrap()
        );

        // A symlink inside the tree pointing out of it resolves to its target,
        // and the target is what is checked.
        #[cfg(unix)]
        {
            let link = ca_dir.join("link.crt");
            std::os::unix::fs::symlink(&evil, &link).unwrap();
            assert!(validate_cert_file(&link).is_err());
        }

        std::env::remove_var("WPPOND_DATA_DIR");
        let _ = std::fs::remove_dir_all(&base);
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
