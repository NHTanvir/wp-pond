//! Installing a PHP runtime from a bundle of Debian packages.
//!
//! PHP 5.6 and 7.x have no static Linux build, so they are installed from the
//! ondrej/php packages together with their full dependency closure. Everything
//! lands under one prefix and is run with `LD_LIBRARY_PATH` pointed inside it,
//! so the runtime never depends on what the host distribution happens to ship.
//!
//! The package set is pinned by `dist/manifests/php-linux-deb.json`; see
//! `scripts/gen-php-linux-manifest.py`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::RuntimeError;

/// The pinned manifest, embedded so no apt index is fetched at runtime.
const MANIFEST_JSON: &str = include_str!("../../../dist/manifests/php-linux-deb.json");

#[derive(Debug, Clone, Deserialize)]
pub struct DebBundle {
    /// Path of the PHP binary inside the extracted prefix, e.g. `usr/bin/php7.4`.
    pub exe: String,
    /// The glibc these binaries were linked against, e.g. `2.28`.
    ///
    /// glibc is forward compatible and not backward compatible, so a host below
    /// this cannot load the bundle at all — the version must not be offered
    /// there. Absent in older manifests, which is treated as "unknown, allow".
    #[serde(default)]
    pub min_glibc: Option<String>,
    /// The CGI binary, used for releases older than PHP 5.4, which predate the
    /// built-in web server and can only be served over FastCGI.
    #[serde(default)]
    pub cgi: Option<String>,
    pub debs: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Manifest {
    versions: BTreeMap<String, DebBundle>,
}

fn manifest() -> Result<Manifest, RuntimeError> {
    serde_json::from_str(MANIFEST_JSON)
        .map_err(|e| RuntimeError::Other(format!("php deb manifest: {e}")))
}

/// The bundle for `version`, if this PHP is installed from packages.
pub fn bundle_for(version: &str) -> Option<DebBundle> {
    manifest().ok()?.versions.get(version).cloned()
}

/// Every PHP version installable from packages that *this host can run*,
/// newest first.
///
/// A bundle linked against a newer glibc than the host has will not load at
/// all, so offering it would produce a site that cannot start. Bundles whose
/// requirement is unknown are offered, since that is how older manifests read.
pub fn available_versions() -> Vec<String> {
    let Ok(m) = manifest() else {
        return Vec::new();
    };
    let host = host_glibc();
    let mut v: Vec<String> = m
        .versions
        .iter()
        .filter(|(_, b)| match (&b.min_glibc, host) {
            (Some(need), Some(have)) => parse_pair(need) <= have,
            _ => true,
        })
        .map(|(k, _)| k.clone())
        .collect();
    v.sort_by_key(|s| std::cmp::Reverse(crate::versions::parse_semver(s)));
    v
}

/// Every packaged version, whether or not this host can run it.
pub fn all_versions() -> Vec<String> {
    let Ok(m) = manifest() else {
        return Vec::new();
    };
    let mut v: Vec<String> = m.versions.keys().cloned().collect();
    v.sort_by_key(|s| std::cmp::Reverse(crate::versions::parse_semver(s)));
    v
}

/// The newest packaged version whose number starts with `prefix`.
///
/// Lets a user ask for "7.3" without knowing that the packaged release is
/// 7.3.31 rather than the 7.3.33 that Windows happens to publish.
pub fn newest_matching(prefix: &str) -> Option<String> {
    let want = format!("{}.", prefix.trim_end_matches('.'));
    available_versions()
        .into_iter()
        .find(|v| v.starts_with(&want))
}

/// The glibc this host provides, as `(major, minor)`.
///
/// Probed by asking `ldd`, which every glibc system ships, rather than by
/// linking against a version-specific symbol — this crate must not itself
/// require anything newer than the oldest supported target.
pub fn host_glibc() -> Option<(u32, u32)> {
    static CACHE: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let out = std::process::Command::new("ldd")
            .arg("--version")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        // "ldd (Ubuntu GLIBC 2.39-0ubuntu8.4) 2.39"
        let first = text.lines().next()?;
        let last = first.split_whitespace().last()?;
        Some(parse_pair(last))
    })
}

fn parse_pair(v: &str) -> (u32, u32) {
    let mut it = v
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// Read one member out of an `ar` archive.
///
/// A `.deb` is an ar archive of `debian-binary`, `control.tar.*` and
/// `data.tar.*`. The format is plain enough to walk directly: a global magic,
/// then fixed 60-byte headers each followed by the payload, padded to even.
fn ar_member(archive: &[u8], want_prefix: &str) -> Option<Vec<u8>> {
    const MAGIC: &[u8] = b"!<arch>\n";
    if !archive.starts_with(MAGIC) {
        return None;
    }
    let mut pos = MAGIC.len();
    while pos + 60 <= archive.len() {
        let header = &archive[pos..pos + 60];
        let name = std::str::from_utf8(&header[0..16]).ok()?.trim().to_string();
        let size: usize = std::str::from_utf8(&header[48..58])
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let start = pos + 60;
        let end = start.checked_add(size)?;
        if end > archive.len() {
            return None;
        }
        if name.starts_with(want_prefix) {
            return Some(archive[start..end].to_vec());
        }
        // Members are padded to an even offset.
        pos = end + (end % 2);
    }
    None
}

/// Extract a `.deb`'s payload into `dest`.
///
/// Paths are checked the same way archive extraction is elsewhere: a package
/// that tries to escape the prefix is rejected rather than trusted.
pub fn extract_deb(deb: &Path, dest: &Path) -> Result<(), RuntimeError> {
    let bytes = fs::read(deb)?;
    let data = ar_member(&bytes, "data.tar")
        .ok_or_else(|| RuntimeError::Other(format!("{}: no data.tar member", deb.display())))?;

    // Current Ubuntu and PPA packages use zstd; older ones use xz or gzip.
    let name_hint = ar_member_name(&bytes).unwrap_or_default();
    let decoded: Box<dyn Read> = if name_hint.ends_with(".zst") {
        Box::new(zstd::stream::read::Decoder::new(&data[..])?)
    } else if name_hint.ends_with(".gz") {
        Box::new(flate2::read::GzDecoder::new(&data[..]))
    } else if name_hint.ends_with(".xz") {
        // Owned rather than borrowed because the decoder requires it; a package
        // payload is a few MB, so the copy is not worth avoiding.
        Box::new(xz4rust::XzReader::new(std::io::Cursor::new(data.clone())))
    } else {
        return Err(RuntimeError::Other(format!(
            "{}: unsupported data compression '{name_hint}'",
            deb.display()
        )));
    };

    let mut ar = tar::Archive::new(decoded);
    for entry in ar.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();
        let Some(rel) = crate::extract::safe_rel(&name, None) else {
            return Err(RuntimeError::Other(format!(
                "unsafe path in {}: {name}",
                deb.display()
            )));
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if let Some(p) = out.parent() {
            fs::create_dir_all(p)?;
        }
        // Packages overlap (many ship the same directories); a conflicting
        // regular file is simply overwritten, matching dpkg's last-one-wins.
        let _ = entry.unpack(&out);
    }
    Ok(())
}

/// Name of the `data.tar.*` member, used to pick the decompressor.
fn ar_member_name(archive: &[u8]) -> Option<String> {
    const MAGIC: &[u8] = b"!<arch>\n";
    let mut pos = MAGIC.len();
    while pos + 60 <= archive.len() {
        let header = &archive[pos..pos + 60];
        let name = std::str::from_utf8(&header[0..16]).ok()?.trim().to_string();
        let size: usize = std::str::from_utf8(&header[48..58])
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let end = pos + 60 + size;
        if name.starts_with("data.tar") {
            return Some(name);
        }
        pos = end + (end % 2);
    }
    None
}

/// Directories to put on `LD_LIBRARY_PATH` for a bundled PHP.
///
/// Packages split libraries across `/lib` and `/usr/lib` (libpcre3 installs to
/// the former, most others to the latter), so both must be searched.
pub fn library_paths(install_dir: &Path) -> Vec<PathBuf> {
    let triplet = "x86_64-linux-gnu";
    vec![
        install_dir.join("usr/lib").join(triplet),
        install_dir.join("lib").join(triplet),
        // Packages from before multiarch (the PHP 5.2/5.3 era) install straight
        // into usr/lib and lib, with no triplet directory.
        install_dir.join("usr/lib"),
        install_dir.join("lib"),
    ]
}

/// The directory holding this bundle's loadable extensions (`mysqli.so`, ...).
///
/// Packages install them under `usr/lib/php/<api-version>`, where the API
/// number varies per PHP release, so it is discovered rather than hardcoded.
pub fn extension_dir(install_dir: &Path) -> Option<PathBuf> {
    // Modern packages use usr/lib/php; the PHP 5 era used usr/lib/php5.
    for base in ["usr/lib/php", "usr/lib/php5"] {
        if let Some(d) = api_dir(&install_dir.join(base)) {
            return Some(d);
        }
    }
    None
}

fn api_dir(base: &Path) -> Option<PathBuf> {
    let mut best: Option<PathBuf> = None;
    for entry in fs::read_dir(base).ok()? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // The API directory is a bare date-like number (e.g. 20190902); the
        // sibling "7.4" directory holds config, not extensions.
        if name.len() >= 8 && name.chars().all(|c| c.is_ascii_digit()) {
            best = Some(path);
        }
    }
    best
}

/// Whether this PHP has the built-in web server (`php -S`), added in 5.4.
/// Older releases print their usage banner and exit, so they must be served
/// over FastCGI instead.
pub fn has_builtin_server(version: &str) -> bool {
    let v = crate::versions::parse_semver(version);
    (v.0, v.1) >= (5, 4)
}

/// Where a PHP installation keeps its binary, libraries and extensions.
///
/// A static build is one self-contained file; a package bundle is a small
/// filesystem tree that must be run with its own libraries. Callers should not
/// have to know which they got, so this answers for both.
#[derive(Debug, Clone)]
pub struct PhpLayout {
    /// The `php` executable to run.
    pub bin: PathBuf,
    /// FastCGI binary for builds with no built-in web server (before 5.4).
    pub fcgi: Option<PathBuf>,
    /// `LD_LIBRARY_PATH` value, when the build needs its bundled libraries.
    pub lib_path: Option<String>,
    /// Directory of loadable extensions, when they are not compiled in.
    pub ext_dir: Option<PathBuf>,
}

/// Resolve the layout of the PHP installed at `install_dir` for `version`.
pub fn php_layout(install_dir: &Path, version: &str) -> PhpLayout {
    php_layout_for(install_dir, version, crate::Platform::current())
}

/// [`php_layout`] for an explicit platform.
///
/// The package bundles are a Linux artifact. The lookup is by version alone,
/// so without the platform check a Windows site on 5.4.45, 7.0.33 or 7.4.33 —
/// versions that happen to have a Linux bundle — was handed `usr/bin/php…`, an
/// `LD_LIBRARY_PATH` and a list of `.so` extensions, and could never start.
pub fn php_layout_for(install_dir: &Path, version: &str, platform: crate::Platform) -> PhpLayout {
    if platform.is_windows() {
        // php.net's archives: php.exe at the root and php-cgi.exe beside it
        // for the releases that predate `php -S`. `ext_dir` stays unset: it
        // means "a directory of .so files" to the php.ini renderer, which finds
        // the Windows DLLs in <install>/ext itself.
        return PhpLayout {
            bin: install_dir.join("php.exe"),
            fcgi: (!has_builtin_server(version)).then(|| install_dir.join("php-cgi.exe")),
            lib_path: None,
            ext_dir: None,
        };
    }
    match bundle_for(version).filter(|_| platform == crate::Platform::LinuxX64) {
        Some(b) => {
            let paths = library_paths(install_dir)
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(":");
            PhpLayout {
                bin: install_dir.join(&b.exe),
                fcgi: (!has_builtin_server(version))
                    .then(|| b.cgi.as_ref().map(|c| install_dir.join(c)))
                    .flatten(),
                lib_path: Some(paths),
                ext_dir: extension_dir(install_dir),
            }
        }
        // static-php builds compile every extension in and link statically.
        None => PhpLayout {
            bin: install_dir.join("php"),
            fcgi: None,
            lib_path: None,
            ext_dir: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_covers_every_php_generation_it_can_source() {
        let v = all_versions();
        // Asserted by generation, not by an exact patch: which patch exists is
        // whatever the frozen archive froze, and it changes when the source
        // does. 7.1 is absent on purpose — no frozen archive carries it.
        for prefix in [
            "5.2.", "5.3.", "5.4.", "5.6.", "7.0.", "7.2.", "7.3.", "7.4.",
        ] {
            assert!(
                v.iter().any(|x| x.starts_with(prefix)),
                "no {prefix}x in {v:?}"
            );
        }
        assert!(v.first().is_some_and(|x| x.starts_with("7.4.")), "{v:?}");
        // Every bundle must say what it needs, or it cannot be filtered by host.
        for ver in &v {
            let b = bundle_for(ver).expect("bundle");
            assert!(b.min_glibc.is_some(), "{ver} has no min_glibc");
        }
    }

    #[test]
    fn every_bundle_has_a_binary_and_packages() {
        for ver in all_versions() {
            let b = bundle_for(&ver).expect("bundle");
            assert!(b.exe.starts_with("usr/bin/php"), "{ver}: {}", b.exe);
            assert!(b.debs.len() > 10, "{ver}: only {} debs", b.debs.len());
            assert!(b.debs.iter().all(|u| u.ends_with(".deb")));
        }
    }

    /// Downloads ~33 MB and installs a real bundle. Ignored by default;
    /// run with `cargo test -p wppond-runtime -- --ignored`.
    #[test]
    #[ignore]
    fn installs_php_74_and_it_runs() {
        let base = std::env::temp_dir().join(format!("wppond-deb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let rm = crate::RuntimeManager::new(base.clone()).unwrap();
        let exe = rm
            .ensure(
                crate::Tool::Php,
                "7.4.33",
                crate::Platform::LinuxX64,
                |_, _| {},
            )
            .expect("install php 7.4.33");
        assert!(exe.exists(), "{} should exist", exe.display());

        let install = exe.parent().unwrap().parent().unwrap().parent().unwrap();
        let libs = library_paths(install)
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(":");
        let out = std::process::Command::new(&exe)
            .arg("-v")
            .env("LD_LIBRARY_PATH", &libs)
            .output()
            .expect("run php");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("7.4.33"),
            "unexpected: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            extension_dir(install).is_some(),
            "extension dir should be found"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn layout_differs_between_static_and_bundled_builds() {
        let dir = Path::new("/runtimes/php/8.5.5");
        let stat = php_layout(dir, "8.5.5");
        assert_eq!(
            stat.bin,
            dir.join(format!("php{}", std::env::consts::EXE_SUFFIX))
        );
        assert!(
            stat.lib_path.is_none(),
            "a static build needs no library path"
        );
        assert!(
            stat.ext_dir.is_none(),
            "a static build has no loadable extensions"
        );

        let dir = Path::new("/runtimes/php/7.4.33");
        let bundled = php_layout(dir, "7.4.33");
        assert!(bundled.bin.ends_with("usr/bin/php7.4"));
        let libs = bundled
            .lib_path
            .expect("bundled build needs its own libraries");
        assert!(libs.contains("usr/lib/x86_64-linux-gnu"));
        // libpcre3 installs to /lib, not /usr/lib, so both must be searched.
        assert!(libs.contains(":/runtimes/php/7.4.33/lib/x86_64-linux-gnu"));
        // Pre-multiarch packages use bare lib/ and usr/lib/.
        assert!(libs.ends_with("/runtimes/php/7.4.33/lib"));
    }

    #[test]
    fn builtin_server_starts_at_5_4() {
        assert!(!has_builtin_server("5.2.0"));
        assert!(!has_builtin_server("5.3.10"));
        assert!(has_builtin_server("5.4.45"));
        assert!(has_builtin_server("5.6.40"));
        assert!(has_builtin_server("8.5.5"));
    }

    #[test]
    fn pre_5_4_layouts_carry_a_fastcgi_binary() {
        let old = php_layout(Path::new("/r/php/5.2.0"), "5.2.0");
        assert!(
            old.fcgi.is_some(),
            "5.2 has no built-in server, so it needs FastCGI"
        );
        let new = php_layout(Path::new("/r/php/7.4.33"), "7.4.33");
        assert!(new.fcgi.is_none(), "7.4 serves via `php -S`");
    }

    #[test]
    fn ar_member_reads_a_named_entry() {
        // Minimal ar archive with one member.
        let mut a = b"!<arch>\n".to_vec();
        let payload = b"hello";
        let mut header = vec![b' '; 60];
        header[0..8].copy_from_slice(b"data.tar");
        header[48..58].copy_from_slice(b"5         ");
        header[58..60].copy_from_slice(b"`\n");
        a.extend_from_slice(&header);
        a.extend_from_slice(payload);
        assert_eq!(ar_member(&a, "data.tar").as_deref(), Some(&payload[..]));
        assert_eq!(ar_member(&a, "control.tar"), None);
    }

    #[test]
    fn windows_never_gets_the_linux_package_layout() {
        let dir = Path::new("C:/pond/php/7.4.33");
        // 7.4.33 has a Linux bundle; on Windows that must not matter.
        assert!(bundle_for("7.4.33").is_some());
        let l = php_layout_for(dir, "7.4.33", crate::Platform::WindowsX64);
        assert_eq!(l.bin, dir.join("php.exe"));
        assert!(l.lib_path.is_none());
        assert!(l.fcgi.is_none(), "7.4 serves via `php -S`");

        // Before 5.4 there is no built-in server; php-cgi.exe answers FastCGI.
        let old = php_layout_for(dir, "5.3.29", crate::Platform::WindowsX86);
        assert_eq!(old.fcgi, Some(dir.join("php-cgi.exe")));
    }
}
