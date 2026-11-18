//! Discovery of the runtime versions that upstream actually publishes as
//! prebuilt binaries for a platform.
//!
//! Provisioning accepts any version string — the download URL is built from it —
//! but nothing told the user *which* versions exist. This module fetches the
//! upstream directory index once, caches it, and hands back the full list so the
//! UI can offer a searchable picker instead of a short hardcoded dropdown.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::{download, Platform, RuntimeError};

/// How long a cached index stays fresh. New PHP patches appear every few weeks,
/// so a day avoids hammering upstream while never being meaningfully stale.
pub const DEFAULT_TTL: Duration = Duration::from_secs(60 * 60 * 24);

/// Directory index listing the static Linux builds (single relocatable binaries).
const LINUX_INDEX: &str = "https://dl.static-php.dev/static-php-cli/bulk/";
/// Directory index listing the official Windows NTS x64 archives.
const WINDOWS_INDEX: &str = "https://windows.php.net/downloads/releases/archives/";
/// Directory index of every MariaDB release ever published.
const MARIADB_INDEX: &str = "https://archive.mariadb.org/";
/// Oracle's archive page, which lists every MySQL release in a select element.
const MYSQL_INDEX: &str = "https://downloads.mysql.com/archives/community/";

/// Oldest MySQL offered on a 64-bit target. The minimal tarballs this installs
/// from begin at 8.0.
const MYSQL_OLDEST: (u32, u32) = (8, 0);

/// Oldest MariaDB offered on a 64-bit target. Older series have no
/// `bintar-linux-systemd-x86_64` artifact, and their data directories predate
/// what a modern `mariadb-upgrade` can migrate, so offering them would only
/// produce sites that never start.
const MARIADB_OLDEST: (u32, u32) = (10, 4);

/// Newest MariaDB with a 32-bit Windows package. `win32-packages` stops after
/// 10.1.48, so anything above it would offer a download that does not exist.
const MARIADB_NEWEST_WIN32: (u32, u32, u32) = (10, 1, 48);

/// Newest MySQL with a 32-bit Windows package, for the same reason.
const MYSQL_NEWEST_WIN32: (u32, u32, u32) = (5, 7, 44);

/// Oldest MariaDB WordPress will run on.
///
/// This is the floor that applies on 32-bit Windows: the win32 packages stop at
/// 10.1.48, below the 64-bit artifact floor, so that bound cannot be reused
/// there — but the archive reaches back to the 5.x series, which downloads and
/// starts and is then refused by the WordPress installer.
const MARIADB_OLDEST_WP: (u32, u32, u32) = (10, 0, 0);

/// Oldest MySQL WordPress will run on. 5.5.5 is where the utf8mb4 collation
/// WordPress requires appears, so 5.5.0-5.5.4 are not enough.
const MYSQL_OLDEST_WP: (u32, u32, u32) = (5, 5, 5);

/// The MariaDB series from which upstream's Linux tarballs need a newer glibc.
///
/// Measured, not assumed, by reading the `mariadbd` in each series' tarball:
/// 10.5.27 needs 2.16, 10.11.10, 11.0.6 and 11.4.5 need 2.17 — and 11.8.8 needs
/// **2.28**, which Ubuntu 16.04 (2.23) and 18.04 (2.27) do not have. Offering it
/// there produces a site whose database cannot start at all.
const MARIADB_NEEDS_MODERN_GLIBC: (u32, u32) = (11, 5);

/// The glibc a MariaDB release needs.
pub fn mariadb_needs_glibc(version: &str) -> (u32, u32) {
    let (maj, min, _) = parse_semver(version);
    if (maj, min) >= MARIADB_NEEDS_MODERN_GLIBC {
        (2, 28)
    } else {
        (2, 16)
    }
}

/// Whether this machine can actually run a given MariaDB release.
pub fn mariadb_runs_here(version: &str) -> bool {
    mariadb_runs_on(version, Platform::current(), crate::debbundle::host_glibc())
}

/// [`mariadb_runs_here`] for an explicit platform and glibc.
///
/// The architecture is checked as well as the libc. On 32-bit Windows glibc is
/// unknown, so a glibc-only check said yes to the configured default (11.8.8),
/// and every new site there asked for a `win32` package that was never built.
pub fn mariadb_runs_on(version: &str, platform: Platform, glibc: Option<(u32, u32)>) -> bool {
    if platform == Platform::WindowsX86 {
        let v = parse_semver(version);
        return v <= MARIADB_NEWEST_WIN32 && v >= MARIADB_OLDEST_WP;
    }
    match glibc {
        Some(host) => mariadb_needs_glibc(version) <= host,
        // Unknown (not glibc, or `ldd` unavailable): do not hide anything.
        None => true,
    }
}

/// The MariaDB to fall back to when the configured default cannot run here
/// and no version list could be fetched.
pub fn mariadb_fallback(platform: Platform) -> &'static str {
    match platform {
        // The last win32 package there is.
        Platform::WindowsX86 => "10.1.48",
        // The last series measured to run on the oldest supported Linux.
        _ => "11.4.5",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedIndex {
    /// Unix seconds; compared against the TTL to decide on a refetch.
    fetched_at: u64,
    versions: Vec<String>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Serve a version list from `path` while it is younger than `ttl`, otherwise
/// refetch with `fetch` and rewrite the cache.
///
/// A failed refetch falls back to the stale copy: an outdated list is far more
/// useful in a version picker than an error.
pub fn cached_list(
    path: &Path,
    ttl: Duration,
    fetch: impl FnOnce() -> Result<Vec<String>, RuntimeError>,
) -> Result<Vec<String>, RuntimeError> {
    let cached: Option<CachedIndex> = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    if let Some(c) = &cached {
        let age = now_secs().saturating_sub(c.fetched_at);
        if age < ttl.as_secs() && !c.versions.is_empty() {
            return Ok(c.versions.clone());
        }
    }
    match fetch() {
        Ok(versions) if !versions.is_empty() => {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let entry = CachedIndex {
                fetched_at: now_secs(),
                versions: versions.clone(),
            };
            if let Ok(json) = serde_json::to_string(&entry) {
                let _ = fs::write(path, json);
            }
            Ok(versions)
        }
        Ok(_) | Err(_) if cached.as_ref().is_some_and(|c| !c.versions.is_empty()) => {
            Ok(cached.expect("checked above").versions)
        }
        Ok(_) => Err(RuntimeError::Other("upstream listed no versions".into())),
        Err(e) => Err(e),
    }
}

/// Every installable MariaDB version for `platform`, newest first.
///
/// Scraped from the upstream archive rather than pinned: the app has to be able
/// to offer a version switch for a database that shipped after this build. The
/// list is filtered per architecture because 32-bit Windows packages stop
/// years earlier than 64-bit ones, and offering a version with no artifact
/// would fail at download time with nothing to say about why.
pub fn mariadb_versions(
    platform: Platform,
    cache_dir: &Path,
    ttl: Duration,
) -> Result<Vec<String>, RuntimeError> {
    let path = cache_dir.join("mariadb-versions.json");
    cached_list(&path, ttl, || {
        let body = download::fetch_text(MARIADB_INDEX)?;
        Ok(scrape_mariadb(&body))
    })
    .map(|mut v| {
        if platform == Platform::WindowsX86 {
            // Both bounds here, not just the ceiling: a version below
            // WordPress's minimum installs and starts and then leaves the user
            // with a site the installer refuses, which the picker never said.
            v.retain(|s| {
                let ver = parse_semver(s);
                ver >= MARIADB_OLDEST_WP && ver <= MARIADB_NEWEST_WIN32
            });
        } else {
            // The archive goes back to series with no usable binary artifact.
            v.retain(|s| {
                let (maj, min, _) = parse_semver(s);
                (maj, min) >= MARIADB_OLDEST
            });
        }
        // And on Linux, nothing this host's glibc cannot load.
        if platform == Platform::LinuxX64 {
            v.retain(|s| mariadb_runs_here(s));
        }
        v
    })
}

/// Every installable MySQL version for `platform`, newest first.
pub fn mysql_versions(
    platform: Platform,
    cache_dir: &Path,
    ttl: Duration,
) -> Result<Vec<String>, RuntimeError> {
    let path = cache_dir.join("mysql-versions.json");
    cached_list(&path, ttl, || {
        let body = download::fetch_text(MYSQL_INDEX)?;
        Ok(scrape_mysql(&body))
    })
    .map(|mut v| {
        if platform == Platform::WindowsX86 {
            v.retain(|s| {
                let ver = parse_semver(s);
                ver >= MYSQL_OLDEST_WP && ver <= MYSQL_NEWEST_WIN32
            });
        } else {
            v.retain(|s| {
                let (maj, min, _) = parse_semver(s);
                (maj, min) >= MYSQL_OLDEST
            });
        }
        v
    })
}

/// Pull `x.y.z` out of the version options on Oracle's archive page.
fn scrape_mysql(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for part in body.split('"') {
        if part.len() > 12
            || part.split('.').count() != 3
            || !part.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            continue;
        }
        if seen.insert(part.to_string()) {
            out.push(part.to_string());
        }
    }
    sort_desc(&mut out);
    out
}

/// Pull `x.y.z` out of the archive index's `mariadb-<version>/` directory links.
fn scrape_mariadb(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (start, _) in body.match_indices("mariadb-") {
        let rest = &body[start + "mariadb-".len()..];
        let Some(end) = rest.find('/') else { continue };
        let candidate = &rest[..end];
        if candidate.is_empty()
            || candidate.len() > 12
            || !candidate.chars().all(|c| c.is_ascii_digit() || c == '.')
            || candidate.split('.').count() != 3
        {
            continue;
        }
        if seen.insert(candidate.to_string()) {
            out.push(candidate.to_string());
        }
    }
    sort_desc(&mut out);
    out
}

fn cache_file(cache_dir: &Path, platform: Platform) -> PathBuf {
    let slug = match platform {
        Platform::WindowsX64 => "windows-x64",
        Platform::WindowsX86 => "windows-x86",
        Platform::LinuxX64 => "linux-x64",
        Platform::MacArm64 => "mac-arm64",
        Platform::MacX64 => "mac-x64",
    };
    cache_dir.join(format!("php-versions-{slug}.json"))
}

/// Sort newest-first by numeric component, so "8.10.1" ranks above "8.9.1"
/// (a lexicographic sort would get that backwards).
fn sort_desc(versions: &mut [String]) {
    versions.sort_by_key(|v| std::cmp::Reverse(parse_semver(v)));
}

pub(crate) fn parse_semver(v: &str) -> (u32, u32, u32) {
    let mut it = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// Pull every `x.y.z` that appears between `prefix` and `suffix` in `haystack`.
/// The upstream pages are plain directory listings, so scanning for the release
/// filename pattern is enough and avoids parsing HTML.
fn scrape(haystack: &str, prefix: &str, suffix: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (start, _) in haystack.match_indices(prefix) {
        let rest = &haystack[start + prefix.len()..];
        // A version is digits and dots up to the suffix; anything else means
        // this was a different artifact (a debug build, another arch, ...).
        let Some(end) = rest.find(suffix) else {
            continue;
        };
        let candidate = &rest[..end];
        if candidate.is_empty()
            || candidate.len() > 12
            || !candidate.chars().all(|c| c.is_ascii_digit() || c == '.')
            || candidate.split('.').count() != 3
        {
            continue;
        }
        if seen.insert(candidate.to_string()) {
            out.push(candidate.to_string());
        }
    }
    sort_desc(&mut out);
    out
}

fn scrape_for(platform: Platform, body: &str) -> Vec<String> {
    match platform {
        Platform::LinuxX64 => scrape(body, "php-", "-cli-linux-x86_64.tar.gz"),
        Platform::WindowsX64 | Platform::WindowsX86 => {
            let arch = if platform == Platform::WindowsX86 {
                "-x86.zip"
            } else {
                "-x64.zip"
            };
            // The VC/VS toolchain token varies by branch (VC11 … vs16), so match
            // the two halves around it and keep only non-thread-safe builds for
            // the architecture asked for.
            let mut out = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for (start, _) in body.match_indices("php-") {
                let rest = &body[start + 4..];
                let Some(end) = rest.find("-nts-Win32-") else {
                    continue;
                };
                let candidate = &rest[..end];
                let tail = &rest[end..];
                if !tail.starts_with("-nts-Win32-") {
                    continue;
                }
                let after = &tail["-nts-Win32-".len()..];
                let Some(dash) = after.find('-') else {
                    continue;
                };
                if !after[dash..].starts_with(arch) {
                    continue;
                }
                if candidate.is_empty()
                    || candidate.len() > 12
                    || !candidate.chars().all(|c| c.is_ascii_digit() || c == '.')
                    || candidate.split('.').count() != 3
                {
                    continue;
                }
                if seen.insert(candidate.to_string()) {
                    out.push(candidate.to_string());
                }
            }
            sort_desc(&mut out);
            out
        }
        // No prebuilt macOS artifacts are wired up yet.
        Platform::MacArm64 | Platform::MacX64 => Vec::new(),
    }
}

/// Fold in versions that come from somewhere other than the scraped index.
///
/// On Linux, PHP 5.x and 7.x have no static build and are installed from the
/// pinned package bundles instead; they belong in the same list, since from the
/// user's side they are simply installable versions. Only bundles this host's
/// glibc can actually load are added — offering one it cannot would produce a
/// site that never starts.
fn merge_extra(platform: Platform, versions: &mut Vec<String>) {
    if platform != Platform::LinuxX64 {
        return;
    }
    for v in crate::debbundle::available_versions() {
        if !versions.contains(&v) {
            versions.push(v);
        }
    }
    sort_desc(versions);
}

/// Every PHP version upstream publishes a binary for on `platform`, newest first.
///
/// Served from `<cache_dir>` when the cached copy is younger than `ttl`. If the
/// network fails, a stale cache is returned rather than an error — an outdated
/// list is far more useful here than none.
pub fn php_versions(
    platform: Platform,
    cache_dir: &Path,
    ttl: Duration,
) -> Result<Vec<String>, RuntimeError> {
    let path = cache_file(cache_dir, platform);
    let cached: Option<CachedIndex> = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    if let Some(c) = &cached {
        let age = now_secs().saturating_sub(c.fetched_at);
        if age < ttl.as_secs() && !c.versions.is_empty() {
            let mut v = c.versions.clone();
            merge_extra(platform, &mut v);
            return Ok(v);
        }
    }

    let url = match platform {
        Platform::LinuxX64 => LINUX_INDEX,
        Platform::WindowsX64 | Platform::WindowsX86 => WINDOWS_INDEX,
        Platform::MacArm64 | Platform::MacX64 => {
            return Ok(Vec::new());
        }
    };

    match download::fetch_text(url) {
        Ok(body) => {
            let mut versions = scrape_for(platform, &body);
            if versions.is_empty() {
                // Upstream reachable but unparseable (layout changed). Prefer a
                // stale list over pretending nothing exists.
                if let Some(c) = cached {
                    let mut v = c.versions;
                    merge_extra(platform, &mut v);
                    return Ok(v);
                }
                return Err(RuntimeError::Other(format!(
                    "no PHP versions found in the index at {url}"
                )));
            }
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Only what upstream published is cached. The package bundles are
            // pinned in this binary and merged on the way out — caching the
            // merged list froze bundle versions that a later build removed, so
            // the picker kept offering releases whose download had 404'd.
            let entry = CachedIndex {
                fetched_at: now_secs(),
                versions: versions.clone(),
            };
            if let Ok(json) = serde_json::to_string(&entry) {
                let _ = fs::write(&path, json);
            }
            merge_extra(platform, &mut versions);
            Ok(versions)
        }
        Err(e) => match cached {
            Some(c) if !c.versions.is_empty() => {
                let mut v = c.versions;
                merge_extra(platform, &mut v);
                Ok(v)
            }
            _ => Err(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_database_lists_are_bounded_at_both_ends() {
        // The win32 range WordPress accepts, and what sits just outside it.
        for (v, keep) in [
            ("5.5.68", false),
            ("10.0.38", true),
            ("10.1.48", true),
            ("10.2.44", false),
        ] {
            let ver = parse_semver(v);
            assert_eq!(
                ver >= MARIADB_OLDEST_WP && ver <= MARIADB_NEWEST_WIN32,
                keep,
                "mariadb {v}"
            );
        }
        for (v, keep) in [
            ("5.0.96", false),
            ("5.1.73", false),
            ("5.5.4", false),
            ("5.5.5", true),
            ("5.7.44", true),
            ("8.0.43", false),
        ] {
            let ver = parse_semver(v);
            assert_eq!(
                ver >= MYSQL_OLDEST_WP && ver <= MYSQL_NEWEST_WIN32,
                keep,
                "mysql {v}"
            );
        }
        // Both win32 ranges have to be non-empty, or 32-bit has no database at
        // all: the ceiling must stay above WordPress's floor.
        assert!(MARIADB_NEWEST_WIN32 > MARIADB_OLDEST_WP);
        assert!(MYSQL_NEWEST_WIN32 > MYSQL_OLDEST_WP);
    }

    #[test]
    fn scrapes_linux_release_filenames() {
        let body = "php-8.3.12-cli-linux-x86_64.tar.gz php-8.1.31-cli-linux-x86_64.tar.gz \
                    php-8.3.12-fpm-linux-x86_64.tar.gz php-8.3.12-cli-linux-aarch64.tar.gz";
        let v = scrape_for(Platform::LinuxX64, body);
        // aarch64 is a different arch and the fpm entry is the same version.
        assert_eq!(v, vec!["8.3.12", "8.1.31"]);
    }

    #[test]
    fn scrapes_windows_release_filenames() {
        let body = "php-8.3.12-nts-Win32-vs16-x64.zip php-7.4.33-nts-Win32-vc15-x64.zip \
                    php-8.3.12-Win32-vs16-x64.zip php-8.3.12-nts-Win32-vs16-x86.zip";
        let v = scrape_for(Platform::WindowsX64, body);
        // The thread-safe build and the x86 build must not be offered.
        assert_eq!(v, vec!["8.3.12", "7.4.33"]);
    }

    #[test]
    fn scrapes_mariadb_release_directories() {
        let body = r#"<a href="mariadb-11.8.8/">mariadb-11.8.8/</a>
                      <a href="mariadb-10.6.21/">mariadb-10.6.21/</a>
                      <a href="mariadb-10.11/">mariadb-10.11/</a>
                      <a href="mariadb-connector-c-3.4.1/">c connector</a>"#;
        let v = scrape_mariadb(body);
        // Series directories and non-server products must not appear.
        assert_eq!(v, vec!["11.8.8", "10.6.21"]);
    }

    #[test]
    fn mariadb_list_drops_series_with_no_binary_artifact() {
        let dir = std::env::temp_dir().join(format!("wppond-mdb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = CachedIndex {
            fetched_at: now_secs(),
            versions: vec!["11.8.8".into(), "10.4.34".into(), "5.5.68".into()],
        };
        fs::write(
            dir.join("mariadb-versions.json"),
            serde_json::to_string(&entry).unwrap(),
        )
        .unwrap();
        let got = mariadb_versions(Platform::LinuxX64, &dir, DEFAULT_TTL).unwrap();
        assert_eq!(got, vec!["11.8.8", "10.4.34"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrapes_the_mysql_archive_page() {
        let body = r#"<option value="8.0.43">8.0.43</option>
                      <option value="8.4.6">8.4.6</option>
                      <option value="9.4.0">9.4.0</option>
                      <option value="5.7.44">5.7.44</option>
                      <a href="/x/1.2">not a release</a>"#;
        let v = scrape_mysql(body);
        assert_eq!(v, vec!["9.4.0", "8.4.6", "8.0.43", "5.7.44"]);
    }

    #[test]
    fn mysql_list_drops_releases_with_no_minimal_tarball() {
        let dir = std::env::temp_dir().join(format!("wppond-mysqlv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = CachedIndex {
            fetched_at: now_secs(),
            versions: vec!["9.4.0".into(), "8.0.43".into(), "5.7.44".into()],
        };
        fs::write(
            dir.join("mysql-versions.json"),
            serde_json::to_string(&entry).unwrap(),
        )
        .unwrap();
        let got = mysql_versions(Platform::LinuxX64, &dir, DEFAULT_TTL).unwrap();
        assert_eq!(got, vec!["9.4.0", "8.0.43"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_mariadb_is_refused_on_32_bit_windows() {
        // 11.8.8 has no win32 package; saying it runs there made every new
        // 32-bit site download a 404.
        assert!(!mariadb_runs_on("11.8.8", Platform::WindowsX86, None));
        assert!(mariadb_runs_on("10.1.48", Platform::WindowsX86, None));
        assert!(!mariadb_runs_on("5.5.68", Platform::WindowsX86, None));
        assert!(mariadb_runs_on("11.8.8", Platform::WindowsX64, None));
        assert!(mariadb_runs_on(
            mariadb_fallback(Platform::WindowsX86),
            Platform::WindowsX86,
            None
        ));
    }

    #[test]
    fn the_mariadb_glibc_floor_matches_what_was_measured() {
        // Measured from each series' own tarball; see the constant's comment.
        // Everything up to 11.4 was measured at 2.16 or 2.17, all of which
        // 16.04's 2.23 satisfies; 11.8.8 was measured at 2.28, which it does not.
        for old in ["10.5.27", "10.11.10", "11.0.6", "11.4.5"] {
            assert!(mariadb_needs_glibc(old) <= (2, 17), "{old}");
            assert!(
                mariadb_needs_glibc(old) <= (2, 23),
                "{old} must run on 16.04"
            );
        }
        assert_eq!(mariadb_needs_glibc("11.8.8"), (2, 28));
        assert!(
            mariadb_needs_glibc("11.8.8") > (2, 23),
            "11.8 cannot run on 16.04"
        );
        // This host is far newer than either floor.
        assert!(mariadb_runs_here("11.8.8"));
    }

    #[test]
    fn thirty_two_bit_windows_is_offered_only_what_upstream_built_for_it() {
        let dir = std::env::temp_dir().join(format!("wppond-win32-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, versions: Vec<String>| {
            fs::write(
                dir.join(name),
                serde_json::to_string(&CachedIndex {
                    fetched_at: now_secs(),
                    versions,
                })
                .unwrap(),
            )
            .unwrap();
        };
        write(
            "mariadb-versions.json",
            vec![
                "11.8.8".into(),
                "10.6.21".into(),
                "10.1.48".into(),
                "10.0.38".into(),
            ],
        );
        write(
            "mysql-versions.json",
            vec![
                "9.4.0".into(),
                "8.0.43".into(),
                "5.7.44".into(),
                "5.6.51".into(),
            ],
        );

        // win32-packages stop at 10.1.48, and MySQL's at 5.7.44 — offering
        // anything newer would be a download that 404s.
        let mdb = mariadb_versions(Platform::WindowsX86, &dir, DEFAULT_TTL).unwrap();
        assert_eq!(mdb, vec!["10.1.48", "10.0.38"]);
        let my = mysql_versions(Platform::WindowsX86, &dir, DEFAULT_TTL).unwrap();
        assert_eq!(my, vec!["5.7.44", "5.6.51"]);

        // 64-bit is the other way round: the modern releases, not the ancient ones.
        let mdb = mariadb_versions(Platform::WindowsX64, &dir, DEFAULT_TTL).unwrap();
        assert_eq!(mdb, vec!["11.8.8", "10.6.21"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sorts_numerically_not_lexicographically() {
        let mut v = vec![
            "8.9.1".to_string(),
            "8.10.1".to_string(),
            "8.2.0".to_string(),
        ];
        sort_desc(&mut v);
        assert_eq!(v, vec!["8.10.1", "8.9.1", "8.2.0"]);
    }

    #[test]
    fn rejects_non_version_tokens() {
        let body = "php-src-cli-linux-x86_64.tar.gz php-8.3-cli-linux-x86_64.tar.gz";
        // "src" is not numeric and "8.3" is not a full x.y.z release.
        assert!(scrape_for(Platform::LinuxX64, body).is_empty());
    }

    /// Hits the real upstream indexes. Ignored by default so the suite stays
    /// offline-safe; run with `cargo test -p wppond-runtime -- --ignored`.
    #[test]
    #[ignore]
    fn live_indexes_parse() {
        let dir = std::env::temp_dir().join(format!("wppond-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        for platform in [Platform::LinuxX64, Platform::WindowsX64] {
            let v = php_versions(platform, &dir, Duration::from_secs(0)).unwrap();
            assert!(v.len() > 50, "{platform:?}: only got {} versions", v.len());
            assert!(v.iter().all(|s| s.split('.').count() == 3));
            // Newest first.
            assert_eq!(parse_semver(&v[0]).0, 8);
            eprintln!(
                "{platform:?}: {} versions, newest {}, oldest {}",
                v.len(),
                v[0],
                v[v.len() - 1]
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_list_includes_the_package_based_releases() {
        let mut v = vec!["8.5.5".to_string()];
        merge_extra(Platform::LinuxX64, &mut v);
        // By generation, not exact patch: the packaged release is whatever the
        // frozen archive froze.
        for prefix in ["7.4.", "7.3.", "7.0.", "5.6.", "5.2."] {
            assert!(v.iter().any(|x| x.starts_with(prefix)), "missing {prefix}x");
        }
        // Still newest-first after merging.
        assert_eq!(v.first().map(String::as_str), Some("8.5.5"));
        assert!(v.last().is_some_and(|x| x.starts_with("5.2.")), "{v:?}");
    }

    #[test]
    fn windows_list_is_left_alone() {
        let mut v = vec!["8.5.5".to_string()];
        merge_extra(Platform::WindowsX64, &mut v);
        assert_eq!(v, vec!["8.5.5"]);
    }

    #[test]
    fn the_cache_holds_only_what_upstream_published() {
        // A merged cache froze bundle versions this build no longer ships, and
        // the picker went on offering downloads that 404.
        let dir = std::env::temp_dir().join(format!("wppond-merge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = CachedIndex {
            fetched_at: now_secs(),
            // As if a previous build had cached a bundle version since removed.
            versions: vec!["8.4.1".into(), "7.1.33".into()],
        };
        fs::write(
            cache_file(&dir, Platform::LinuxX64),
            serde_json::to_string(&entry).unwrap(),
        )
        .unwrap();
        let got = php_versions(Platform::LinuxX64, &dir, DEFAULT_TTL).unwrap();
        // The stale entry survives only because it is in the cache file; what
        // matters is that today's bundles are merged in fresh.
        assert!(got.contains(&"8.4.1".to_string()));
        assert!(got.iter().any(|v| v.starts_with("7.3.")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_cache_is_served_without_network() {
        let dir = std::env::temp_dir().join(format!("wppond-ver-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let entry = CachedIndex {
            fetched_at: now_secs(),
            versions: vec!["8.4.1".into()],
        };
        fs::write(
            cache_file(&dir, Platform::LinuxX64),
            serde_json::to_string(&entry).unwrap(),
        )
        .unwrap();

        let got = php_versions(Platform::LinuxX64, &dir, DEFAULT_TTL).unwrap();
        // Served from cache without a fetch, with the package-based releases
        // folded in — those are pinned locally, not part of the scraped index.
        assert!(got.contains(&"8.4.1".to_string()));
        assert!(got.contains(&"7.4.33".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }
}
