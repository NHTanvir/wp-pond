//! Download-on-demand manager for the bundled runtimes (PHP, MariaDB, nginx,
//! WP-CLI, …): fetch → verify sha256 → extract → cache by version. See plan §3.
//!
//! The install pipeline (verify/extract/atomic) and manifest/resolver are
//! implemented and tested here; the network downloader is wired separately.

pub mod apachebundle;
pub mod archive;
#[cfg(test)]
mod audit;
pub mod debbundle;
pub mod download;
pub mod extract;
pub mod mysqlbundle;
pub mod resolver;
pub mod verify;
pub mod versions;
pub mod wincrt;

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use resolver::{tool_dir, Resolver};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tool {
    Php,
    MariaDb,
    /// Oracle MySQL, the alternative database engine.
    MySql,
    Nginx,
    /// Apache httpd, the alternative per-site web server.
    Apache,
    WpCli,
    Mailpit,
    Adminer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    WindowsX64,
    /// 32-bit Windows. Supported, and not interchangeable with x64: upstream
    /// stopped publishing `win32` builds of the database servers years ago, so
    /// which versions exist depends on this.
    WindowsX86,
    MacArm64,
    MacX64,
    LinuxX64,
}

impl Platform {
    /// The platform this build is running on.
    pub fn current() -> Self {
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Self::WindowsX64
        }
        #[cfg(all(target_os = "windows", target_arch = "x86"))]
        {
            Self::WindowsX86
        }
        #[cfg(target_os = "linux")]
        {
            Self::LinuxX64
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::MacArm64
        }
        #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
        {
            Self::MacX64
        }
    }

    /// Executable file extension for this platform (`.exe` on Windows, empty elsewhere).
    pub fn exe_suffix(self) -> &'static str {
        match self {
            Self::WindowsX64 | Self::WindowsX86 => ".exe",
            _ => "",
        }
    }

    /// Whether this is a Windows target of either width.
    pub fn is_windows(self) -> bool {
        matches!(self, Self::WindowsX64 | Self::WindowsX86)
    }
}

/// Single-file artifacts (`Raw*`) are copied into place rather than extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArchiveKind {
    Zip,
    TarGz,
    TarXz,
    RawExe,
    RawPhar,
    RawPhp,
}

/// A pinned, checksummed download spec (one row of the embedded manifest).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub tool: Tool,
    pub version: String,
    pub platform: Platform,
    pub url: String,
    /// Lowercase hex sha256; empty means "unverified" (only for rolling artifacts).
    pub sha256: String,
    pub size: Option<u64>,
    pub kind: ArchiveKind,
    pub strip_prefix: Option<String>,
    pub exe_rel: String,
    pub license_files: Vec<String>,
}

/// Progress events emitted while acquiring a runtime.
#[derive(Debug, Clone)]
pub enum Progress {
    Started {
        tool: Tool,
        version: String,
        total: Option<u64>,
    },
    Bytes {
        tool: Tool,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        tool: Tool,
    },
    Extracting {
        tool: Tool,
    },
    Done {
        tool: Tool,
        path: PathBuf,
    },
    Failed {
        tool: Tool,
        error: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("checksum mismatch for {name}: expected {expected}, got {got}")]
    Checksum {
        name: String,
        expected: String,
        got: String,
    },
    #[error("no manifest entry for {0:?} {1}")]
    NotFound(Tool, String),
    /// The server says this one file does not exist. Internal to choosing
    /// between the names a release may be published under.
    #[error("{url} does not exist")]
    Absent { url: String },
    /// The release cannot be had for this platform. The text is a whole
    /// sentence for the user, naming the nearest release that can — see
    /// [`versions::not_published`].
    #[error("{0}")]
    NotPublished(String),
    #[error("{0}")]
    Other(String),
}

/// WP-CLI 2.12.0, from its own release rather than the `gh-pages` build.
///
/// `gh-pages/phar/wp-cli.phar` is whatever upstream released last. It was
/// cached here under the name 2.12.0 until WP-CLI 3 replaced it and refused
/// every PHP below 7.2.24, which broke new sites on 5.6 and 7.0 in builds that
/// had not changed. 2.12.0 is the last release that runs on PHP 5.6.
const WP_CLI_URL: &str =
    "https://github.com/wp-cli/wp-cli/releases/download/v2.12.0/wp-cli-2.12.0.phar";
const WP_CLI_SHA256: &str = "ce34ddd838f7351d6759068d09793f26755463b4a4610a5a5c0a97b68220d85c";

/// The embedded, pinned set of Windows runtime specs. Real sha256 values are
/// captured from a known-good fetch before shipping; empty = unverified.
pub struct Manifest {
    specs: Vec<ToolSpec>,
}

impl Manifest {
    pub fn embedded() -> Self {
        let spec =
            |tool, version: &str, url: &str, kind, strip: Option<&str>, exe_rel: &str| ToolSpec {
                tool,
                version: version.to_string(),
                platform: Platform::WindowsX64,
                url: url.to_string(),
                sha256: String::new(),
                size: None,
                kind,
                strip_prefix: strip.map(str::to_string),
                exe_rel: exe_rel.to_string(),
                license_files: Vec::new(),
            };
        let lspec =
            |tool, version: &str, url: &str, kind, strip: Option<&str>, exe_rel: &str| ToolSpec {
                tool,
                version: version.to_string(),
                platform: Platform::LinuxX64,
                url: url.to_string(),
                sha256: String::new(),
                size: None,
                kind,
                strip_prefix: strip.map(str::to_string),
                exe_rel: exe_rel.to_string(),
                license_files: Vec::new(),
            };
        // 32-bit Windows carries only the rows whose artifact is genuinely
        // width-neutral: nginx publishes a single 32-bit build that runs on
        // both widths, and the WP-CLI phar and the Adminer script are PHP, not
        // machine code. The database servers are not width-neutral and their
        // win32 packages stop at an older release, so they stay with the
        // `dynamic_*_spec` paths that know those ceilings.
        let w86 =
            |tool, version: &str, url: &str, kind, strip: Option<&str>, exe_rel: &str| ToolSpec {
                tool,
                version: version.to_string(),
                platform: Platform::WindowsX86,
                url: url.to_string(),
                sha256: String::new(),
                size: None,
                kind,
                strip_prefix: strip.map(str::to_string),
                exe_rel: exe_rel.to_string(),
                license_files: Vec::new(),
            };
        let mut manifest = Manifest {
            specs: vec![
                // PHP 8.5 (latest stable)
                spec(
                    Tool::Php,
                    "8.5.5",
                    "https://dl.static-php.dev/static-php-cli/windows/spc-max/php-8.5.5-cli-win.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 8.4
                spec(
                    Tool::Php,
                    "8.4.20",
                    "https://dl.static-php.dev/static-php-cli/windows/spc-max/php-8.4.20-cli-win.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 8.3
                spec(
                    Tool::Php,
                    "8.3.30",
                    "https://dl.static-php.dev/static-php-cli/windows/spc-max/php-8.3.30-cli-win.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 7.4 (official php.net NTS x64; republished as vc15)
                spec(
                    Tool::Php,
                    "7.4.33",
                    "https://downloads.php.net/~windows/releases/archives/php-7.4.33-nts-Win32-vc15-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 7.3 (VC15)
                spec(
                    Tool::Php,
                    "7.3.33",
                    "https://downloads.php.net/~windows/releases/archives/php-7.3.33-nts-Win32-VC15-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 7.2 (VC15)
                spec(
                    Tool::Php,
                    "7.2.34",
                    "https://downloads.php.net/~windows/releases/archives/php-7.2.34-nts-Win32-VC15-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 7.1 (VC14)
                spec(
                    Tool::Php,
                    "7.1.33",
                    "https://downloads.php.net/~windows/releases/archives/php-7.1.33-nts-Win32-VC14-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 7.0 (VC14)
                spec(
                    Tool::Php,
                    "7.0.33",
                    "https://downloads.php.net/~windows/releases/archives/php-7.0.33-nts-Win32-VC14-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                // PHP 5.6 (VC11) — last PHP 5 release
                spec(
                    Tool::Php,
                    "5.6.40",
                    "https://downloads.php.net/~windows/releases/archives/php-5.6.40-nts-Win32-VC11-x64.zip",
                    ArchiveKind::Zip,
                    None,
                    "php.exe",
                ),
                spec(
                    Tool::MariaDb,
                    "11.8.8",
                    "https://archive.mariadb.org/mariadb-11.8.8/winx64-packages/mariadb-11.8.8-winx64.zip",
                    ArchiveKind::Zip,
                    Some("mariadb-11.8.8-winx64/"),
                    "bin/mariadbd.exe",
                ),
                spec(
                    Tool::Nginx,
                    "1.30.2",
                    "https://nginx.org/download/nginx-1.30.2.zip",
                    ArchiveKind::Zip,
                    Some("nginx-1.30.2/"),
                    "nginx.exe",
                ),
                spec(
                    Tool::WpCli,
                    "2.12.0",
                    WP_CLI_URL,
                    ArchiveKind::RawPhar,
                    None,
                    "wp-cli.phar",
                ),
                // Mailpit — mail capture (SMTP + web UI). Zip with mailpit.exe at root.
                spec(
                    Tool::Mailpit,
                    "1.28.0",
                    "https://github.com/axllent/mailpit/releases/download/v1.28.0/mailpit-windows-amd64.zip",
                    ArchiveKind::Zip,
                    None,
                    "mailpit.exe",
                ),
                // Adminer — single-file DB admin PHP script.
                spec(
                    Tool::Adminer,
                    "5.4.2",
                    "https://github.com/vrana/adminer/releases/download/v5.4.2/adminer-5.4.2.php",
                    ArchiveKind::RawPhp,
                    None,
                    "adminer.php",
                ),
                // ---- Windows x86 (32-bit) ----
                w86(
                    Tool::Nginx,
                    "1.30.2",
                    "https://nginx.org/download/nginx-1.30.2.zip",
                    ArchiveKind::Zip,
                    Some("nginx-1.30.2/"),
                    "nginx.exe",
                ),
                w86(
                    Tool::WpCli,
                    "2.12.0",
                    WP_CLI_URL,
                    ArchiveKind::RawPhar,
                    None,
                    "wp-cli.phar",
                ),
                w86(
                    Tool::Adminer,
                    "5.4.2",
                    "https://github.com/vrana/adminer/releases/download/v5.4.2/adminer-5.4.2.php",
                    ArchiveKind::RawPhp,
                    None,
                    "adminer.php",
                ),
                // ---- Linux x86_64 ----
                // static-php-cli "bulk" builds: single relocatable binary with
                // mysqli/intl/imagick compiled in. The "common" build omits
                // mysqli, which WordPress requires, so bulk is the right tier.
                lspec(
                    Tool::Php,
                    "8.5.5",
                    "https://dl.static-php.dev/static-php-cli/bulk/php-8.5.5-cli-linux-x86_64.tar.gz",
                    ArchiveKind::TarGz,
                    None,
                    "php",
                ),
                lspec(
                    Tool::MariaDb,
                    "11.8.8",
                    "https://archive.mariadb.org/mariadb-11.8.8/bintar-linux-systemd-x86_64/mariadb-11.8.8-linux-systemd-x86_64.tar.gz",
                    ArchiveKind::TarGz,
                    Some("mariadb-11.8.8-linux-systemd-x86_64/"),
                    "bin/mariadbd",
                ),
                // nginx publishes no official Linux binary; these are the
                // statically linked builds from jirutka/nginx-binaries.
                lspec(
                    Tool::Nginx,
                    "1.30.4",
                    "https://jirutka.github.io/nginx-binaries/nginx-1.30.4-x86_64-linux",
                    ArchiveKind::RawExe,
                    None,
                    "nginx",
                ),
                lspec(
                    Tool::WpCli,
                    "2.12.0",
                    WP_CLI_URL,
                    ArchiveKind::RawPhar,
                    None,
                    "wp-cli.phar",
                ),
                lspec(
                    Tool::Mailpit,
                    "1.28.0",
                    "https://github.com/axllent/mailpit/releases/download/v1.28.0/mailpit-linux-amd64.tar.gz",
                    ArchiveKind::TarGz,
                    None,
                    "mailpit",
                ),
                lspec(
                    Tool::Adminer,
                    "5.4.2",
                    "https://github.com/vrana/adminer/releases/download/v5.4.2/adminer-5.4.2.php",
                    ArchiveKind::RawPhp,
                    None,
                    "adminer.php",
                ),
            ],
        };
        for spec in &mut manifest.specs {
            if spec.tool == Tool::WpCli {
                spec.sha256 = WP_CLI_SHA256.to_string();
            }
        }
        manifest
    }

    pub fn find(&self, tool: Tool, ver: &str, platform: Platform) -> Option<&ToolSpec> {
        self.specs
            .iter()
            .find(|s| s.tool == tool && s.version == ver && s.platform == platform)
    }

    /// Every pinned row, for the audit that checks each one still downloads.
    pub fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    pub fn latest(&self, tool: Tool, platform: Platform) -> Option<&ToolSpec> {
        self.specs
            .iter()
            .find(|s| s.tool == tool && s.platform == platform)
    }
}

/// Resolve a PHP version the user typed into one that can be installed here.
///
/// An exact `x.y.z` is taken as given. A `major.minor` is resolved against what
/// this platform actually publishes, which is not the same everywhere: Windows
/// has php.net's 7.3.33, while the Linux bundle is built from Debian buster's
/// 7.3.31. Answering with a patch release that only exists elsewhere produced a
/// download that 404s.
pub fn resolve_php_version(v: &str, platform: Platform) -> String {
    let trimmed = v.trim();
    if trimmed.split('.').count() == 3 {
        return trimmed.to_string();
    }
    if platform == Platform::LinuxX64 {
        if let Some(found) = debbundle::newest_matching(trimmed) {
            return found;
        }
    }
    normalize_php_version(trimmed).to_string()
}

/// Map a short/major.minor PHP version to the canonical latest patch release.
/// This lets users type "5.6", "7.4", "8.3" etc. and get a real build.
pub fn normalize_php_version(v: &str) -> &str {
    match v {
        // PHP 5.0–5.5 had no x64 Windows builds; redirect to 5.6.40 (last PHP 5 with x64 support).
        "5" | "5.0" | "5.1" | "5.2" | "5.3" | "5.4" | "5.5" | "5.6" => "5.6.40",
        "7" | "7.0" => "7.0.33",
        "7.1" => "7.1.33",
        "7.2" => "7.2.34",
        "7.3" => "7.3.33",
        "7.4" => "7.4.33",
        "8.0" => "8.0.30",
        "8.1" => "8.1.32",
        "8.2" => "8.2.28",
        "8.3" => "8.3.30",
        "8.4" => "8.4.20",
        "8" | "8.5" | "latest" => "8.5.5",
        _ => v,
    }
}

/// One file a release may be published as: a complete download spec.
fn archive_spec(
    tool: Tool,
    version: &str,
    platform: Platform,
    base: &str,
    file: &str,
    exe_rel: &str,
) -> ToolSpec {
    let (kind, stem) = if let Some(stem) = file.strip_suffix(".tar.xz") {
        (ArchiveKind::TarXz, stem)
    } else if let Some(stem) = file.strip_suffix(".tar.gz") {
        (ArchiveKind::TarGz, stem)
    } else {
        (ArchiveKind::Zip, file.strip_suffix(".zip").unwrap_or(file))
    };
    ToolSpec {
        tool,
        version: version.to_string(),
        platform,
        url: format!("{base}/{file}"),
        sha256: String::new(),
        size: None,
        kind,
        // Every one of these archives wraps its contents in a directory named
        // after the file. Read from the tarballs themselves for each naming
        // scheme below, the `-rebuild` one included.
        strip_prefix: Some(format!("{stem}/")),
        exe_rel: exe_rel.to_string(),
        license_files: Vec::new(),
    }
}

/// The files a MariaDB release may be published as on `platform`.
///
/// Upstream keeps every release in one archive under a predictable layout, so a
/// version the user picks resolves without the manifest having to know about
/// it. Linux uses the `-systemd` bintar (the plain one stops being published
/// after 10.5); Windows uses the zip package. Predictable is not the same as
/// present, though: the `x.y.0` previews have a directory and no package in it,
/// so the version list keeps only what answered — see `versions::verify`.
fn mariadb_candidates(version: &str, platform: Platform) -> Vec<ToolSpec> {
    let dir = format!("https://archive.mariadb.org/mariadb-{version}");
    let (folder, file, exe_rel) = match platform {
        Platform::LinuxX64 => (
            "bintar-linux-systemd-x86_64",
            format!("mariadb-{version}-linux-systemd-x86_64.tar.gz"),
            "bin/mariadbd",
        ),
        Platform::WindowsX64 => (
            "winx64-packages",
            format!("mariadb-{version}-winx64.zip"),
            "bin/mariadbd.exe",
        ),
        // win32 packages stop at 10.1.48, where the server is still `mysqld`.
        Platform::WindowsX86 => (
            "win32-packages",
            format!("mariadb-{version}-win32.zip"),
            "bin/mysqld.exe",
        ),
        Platform::MacArm64 | Platform::MacX64 => return Vec::new(),
    };
    vec![archive_spec(
        Tool::MariaDb,
        version,
        platform,
        &format!("{dir}/{folder}"),
        &file,
        exe_rel,
    )]
}

/// The files a MySQL release may be published as on `platform`, best first.
///
/// Oracle keeps every release under one archive path, but not under one name.
/// On Linux the **minimal** tarball is wanted — the full distribution is
/// ~900 MB, almost all debug symbols and the test suite, against ~66 MB that
/// carries the server and client programs a site needs — and it has been
/// called four things, measured over every release on 2026-12-20:
///
/// | name | releases | `mysqld` needs |
/// |---|---|---|
/// | `linux-glibc2.17-x86_64-minimal` | 8.0.21 onwards, most of them | glibc 2.14 |
/// | `linux-glibc2.17-x86_64-minimal-rebuild` | 8.0.26 only | glibc 2.14 |
/// | `linux-x86_64-minimal` | 8.0.16 – 8.0.20 | glibc 2.14 |
/// | `linux-glibc2.28-x86_64-minimal` | 8.4.11, 8.4.13, 9.6 and later | glibc 2.28 |
///
/// The order is the golden rule: the lowest glibc baseline first, so a release
/// published both ways installs the build that also loads on Ubuntu 16.04. The
/// glibc 2.28 build is last, and is skipped on a host that cannot load it
/// (`versions::runs_on`) — for a growing number of releases it is the only one
/// Oracle still publishes. 8.0.11 – 8.0.15 have no minimal tarball at all.
fn mysql_candidates(version: &str, platform: Platform) -> Vec<ToolSpec> {
    let mut it = version.split('.');
    let (Some(major), Some(minor)) = (it.next(), it.next()) else {
        return Vec::new();
    };
    let base = format!("https://cdn.mysql.com/archives/mysql-{major}.{minor}");
    let spec = |file: String, exe_rel: &str| {
        archive_spec(Tool::MySql, version, platform, &base, &file, exe_rel)
    };
    match platform {
        Platform::LinuxX64 => [
            "linux-glibc2.17-x86_64-minimal",
            "linux-glibc2.17-x86_64-minimal-rebuild",
            "linux-x86_64-minimal",
            "linux-glibc2.28-x86_64-minimal",
        ]
        .iter()
        .map(|name| spec(format!("mysql-{version}-{name}.tar.xz"), "bin/mysqld"))
        .collect(),
        Platform::WindowsX64 => vec![spec(
            format!("mysql-{version}-winx64.zip"),
            "bin/mysqld.exe",
        )],
        // No 32-bit build exists after 5.7.44, and the pre-release ones before
        // each series went GA carry a suffix; the version list keeps only
        // what answered.
        Platform::WindowsX86 => vec![spec(format!("mysql-{version}-win32.zip"), "bin/mysqld.exe")],
        Platform::MacArm64 | Platform::MacX64 => Vec::new(),
    }
}

/// Every file `tool` `version` may be published as on `platform`, best first,
/// for a version the pinned manifest does not carry. Empty when no source is
/// wired up for it.
///
/// The version pickers and the installer both work from this one list, so a
/// release is offered exactly when one of the names it is installed from
/// exists.
pub fn candidates(tool: Tool, version: &str, platform: Platform) -> Vec<ToolSpec> {
    match tool {
        Tool::Php => dynamic_php_spec(tool, version, platform)
            .into_iter()
            .collect(),
        Tool::MariaDb => mariadb_candidates(version, platform),
        Tool::MySql => mysql_candidates(version, platform),
        _ => Vec::new(),
    }
}

/// The first of [`candidates`]: enough to say where a version installs to and
/// whether it is installed, neither of which depends on which file it came
/// from.
fn dynamic_spec(tool: Tool, version: &str, platform: Platform) -> Option<ToolSpec> {
    candidates(tool, version, platform).into_iter().next()
}

/// php.net's Windows archive. `windows.php.net/downloads/...` 302s here, so
/// the canonical host is used directly.
pub(crate) const PHP_WINDOWS_ARCHIVE: &str =
    "https://downloads.php.net/~windows/releases/archives/";

/// The toolchain token php.net puts in a Windows archive's file name.
///
/// **A fallback only.** The installer reads the file name from php.net's own
/// listing (`versions::php_archive`), which is what keeps a new toolchain from
/// breaking the newest release the day it is published — as `vs18` did. This
/// table is used when that listing cannot be read at all, so that an outage of
/// the index page does not stop a download that would have worked.
///
/// It cannot be derived from the version, so it is tabulated against the
/// archive's actual listing (every NTS zip, both widths, checked). Two entries
/// are not what the pattern suggests: php.net republished 7.4 built with VC15
/// under a lowercase `vc15`, and 5.3/5.4 are VC9, not VC11.
fn php_windows_toolchain(major: u32, minor: u32) -> &'static str {
    match (major, minor) {
        (5, 0..=2) => "VC6",
        (5, 3 | 4) => "VC9",
        (5, _) => "VC11",
        (7, 0 | 1) => "VC14",
        (7, 2 | 3) => "VC15",
        (7, _) => "vc15",
        (8, 0..=3) => "vs16",
        (8, 4 | 5) => "vs17",
        // 8.6 is built with VS18, which is also the best guess for a branch
        // newer than that. Guessing VS17 here is what made the newest release
        // in the picker 404 the day php.net published it.
        _ => "vs18",
    }
}

/// Build a dynamic ToolSpec for any PHP version not in the manifest.
/// Linux: static-php-cli builds (8.0+). Windows: php.net's official NTS
/// archives, for every version and both widths.
/// Returns `None` if the tool is not PHP.
fn dynamic_php_spec(tool: Tool, version: &str, platform: Platform) -> Option<ToolSpec> {
    if tool != Tool::Php {
        return None;
    }
    let major: u32 = version
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let minor: u32 = version
        .split('.')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    if platform == Platform::LinuxX64 {
        // static-php-cli publishes Linux builds for 8.0+ only; there are no
        // static PHP 7.x/5.6 Linux artifacts to fall back to.
        if major < 8 {
            return None;
        }
        return Some(ToolSpec {
            tool,
            version: version.to_string(),
            platform,
            url: format!(
                "https://dl.static-php.dev/static-php-cli/bulk/php-{version}-cli-linux-x86_64.tar.gz"
            ),
            sha256: String::new(),
            size: None,
            kind: ArchiveKind::TarGz,
            strip_prefix: None,
            exe_rel: "php".to_string(),
            license_files: Vec::new(),
        });
    }

    if !platform.is_windows() {
        return None;
    }
    let arch = if platform == Platform::WindowsX86 {
        "x86"
    } else {
        "x64"
    };

    // Always php.net's archive, for both widths: it is the index the version
    // picker scrapes, so it is the only source guaranteed to carry every
    // version offered. static-php.dev's `spc-max` Windows builds lag it by
    // months (8.5.5 when php.net had 8.5.12), and a picker that lists one
    // source while downloading from another offers versions that 404.
    let url = format!(
        "{PHP_WINDOWS_ARCHIVE}php-{version}-nts-Win32-{}-{arch}.zip",
        php_windows_toolchain(major, minor)
    );

    Some(ToolSpec {
        tool,
        version: version.to_string(),
        platform,
        url,
        sha256: String::new(),
        size: None,
        kind: ArchiveKind::Zip,
        strip_prefix: None,
        exe_rel: "php.exe".to_string(),
        license_files: Vec::new(),
    })
}

/// Acquires and caches bundled runtimes under `<data>/runtimes/<tool>/<version>`.
pub struct RuntimeManager {
    manifest: Manifest,
    resolver: Resolver,
    /// Where the upstream listings are cached. The installer reads the same
    /// files the version pickers write, so it installs a release from the
    /// name the picker found it under.
    cache_dir: PathBuf,
}

impl RuntimeManager {
    pub fn new(data_root: PathBuf) -> Result<Self, RuntimeError> {
        Ok(Self {
            manifest: Manifest::embedded(),
            cache_dir: data_root.join("runtimes").join(".index"),
            resolver: Resolver::new(data_root.join("runtimes")),
        })
    }

    /// Share the listings cache with whoever shows the version pickers.
    pub fn with_cache_dir(mut self, cache_dir: PathBuf) -> Self {
        self.cache_dir = cache_dir;
        self
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn resolver(&self) -> &Resolver {
        &self.resolver
    }

    /// Path to an already-installed tool, if its `.complete` sentinel is present.
    /// For PHP, falls back to the dynamic-URL spec if the version is not in the manifest.
    pub fn resolve(&self, tool: Tool, ver: &str) -> Option<PathBuf> {
        let platform = Platform::current();
        if tool == Tool::Php && platform == Platform::LinuxX64 {
            if let Some(bundle) = debbundle::bundle_for(ver) {
                let dir = self.resolver.install_dir(tool, ver);
                return dir
                    .join(".complete")
                    .exists()
                    .then(|| dir.join(&bundle.exe));
            }
        }
        if tool == Tool::Apache {
            let bundle = apachebundle::bundle().ok()?;
            let dir = self.resolver.install_dir(tool, ver);
            return dir
                .join(".complete")
                .exists()
                .then(|| dir.join(&bundle.exe));
        }
        let spec = match self.manifest.find(tool, ver, platform) {
            Some(s) => s.clone(),
            None => dynamic_spec(tool, ver, platform)?,
        };
        if self.resolver.is_installed(&spec) {
            Some(self.resolver.exe_path(&spec))
        } else {
            None
        }
    }

    /// Install a package-based runtime: download every pinned `.deb`, extract
    /// them into one prefix, and swap it into place atomically.
    ///
    /// Progress is reported across the whole set rather than per package, since
    /// a bundle is ~90 files and per-file bars would be useless.
    fn ensure_deb_bundle(
        &self,
        tool: Tool,
        ver: &str,
        exe_rel: &str,
        debs: &[String],
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, RuntimeError> {
        let install_dir = self.resolver.install_dir(tool, ver);
        let exe = install_dir.join(exe_rel);
        if install_dir.join(".complete").exists() {
            return Ok(exe);
        }

        let tmp = self
            .resolver
            .runtimes_dir()
            .join(".tmp")
            .join(format!("{}-{ver}-deb", tool_dir(tool)));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;

        let total = debs.len() as u64;
        for (i, url) in debs.iter().enumerate() {
            let name = url.rsplit('/').next().unwrap_or("package.deb");
            let deb = tmp.join(format!(".{name}"));
            download::download_to(url, &deb, |_, _| {})?;
            debbundle::extract_deb(&deb, &tmp)?;
            let _ = fs::remove_file(&deb);
            on_progress(i as u64 + 1, Some(total));
        }

        if !tmp.join(exe_rel).exists() {
            return Err(RuntimeError::Other(format!(
                "{:?} {ver}: {exe_rel} missing after extracting {total} packages",
                tool
            )));
        }
        extract::set_executable(&tmp.join(exe_rel))?;

        {
            use std::io::Write as _;
            let mut f = fs::File::create(tmp.join(".complete"))?;
            f.write_all(format!("{{\"version\":\"{ver}\"}}").as_bytes())?;
            f.sync_all()?;
        }
        if let Some(p) = install_dir.parent() {
            fs::create_dir_all(p)?;
        }
        let _ = fs::remove_dir_all(&install_dir);
        fs::rename(&tmp, &install_dir)?;
        Ok(exe)
    }

    /// Verify, extract, and atomically install a **local** archive for `spec`.
    /// (The network step that fetches the archive is wired separately.)
    pub fn install_from_archive(
        &self,
        spec: &ToolSpec,
        archive: &Path,
    ) -> Result<PathBuf, RuntimeError> {
        if !spec.sha256.is_empty() {
            let got = verify::sha256_file(archive)?;
            if !got.eq_ignore_ascii_case(&spec.sha256) {
                return Err(RuntimeError::Checksum {
                    name: format!("{:?} {}", spec.tool, spec.version),
                    expected: spec.sha256.clone(),
                    got,
                });
            }
        }

        let tmp = self.resolver.runtimes_dir().join(".tmp").join(format!(
            "{}-{}",
            tool_dir(spec.tool),
            spec.version
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;

        match spec.kind {
            ArchiveKind::Zip => extract::extract_zip(archive, &tmp, spec.strip_prefix.as_deref())?,
            ArchiveKind::TarGz => {
                extract::extract_tar_gz(archive, &tmp, spec.strip_prefix.as_deref())?
            }
            ArchiveKind::TarXz => {
                extract::extract_tar_xz(archive, &tmp, spec.strip_prefix.as_deref())?
            }
            ArchiveKind::RawExe | ArchiveKind::RawPhar | ArchiveKind::RawPhp => {
                let dest = tmp.join(&spec.exe_rel);
                if let Some(p) = dest.parent() {
                    fs::create_dir_all(p)?;
                }
                fs::copy(archive, &dest)?;
                // A downloaded file is 0644; a raw binary must be made runnable.
                if spec.kind == ArchiveKind::RawExe {
                    extract::set_executable(&dest)?;
                }
            }
        }

        // The wrapping directory that was stripped is named after a file whose
        // name was confirmed upstream, not chosen here. If a future archive is
        // laid out differently, say so now: marking complete an install with
        // nothing where the program should be fails much later, as a service
        // that "did not become ready". The database servers were renamed
        // (`mysqld` → `mariadbd`), so for them the directory is what is checked.
        let exe = tmp.join(&spec.exe_rel);
        let unpacked = exe.exists()
            || (matches!(spec.tool, Tool::MariaDb | Tool::MySql)
                && exe.parent().is_some_and(|p| p.is_dir()));
        if !unpacked {
            let _ = fs::remove_dir_all(&tmp);
            return Err(RuntimeError::Other(format!(
                "{:?} {}: the download from {} did not unpack to the expected layout \
                 ({} is missing)",
                spec.tool, spec.version, spec.url, spec.exe_rel
            )));
        }

        // Sentinel marks the install complete & verified. fsync it so a power loss
        // between the sentinel write and the rename can't leave a "complete" marker
        // pointing at half-extracted files.
        {
            use std::io::Write as _;
            let mut f = fs::File::create(tmp.join(".complete"))?;
            f.write_all(format!("{{\"version\":\"{}\"}}", spec.version).as_bytes())?;
            f.sync_all()?;
        }

        // Atomic same-volume swap into place.
        let install_dir = self.resolver.install_dir(spec.tool, &spec.version);
        if let Some(p) = install_dir.parent() {
            fs::create_dir_all(p)?;
        }
        let _ = fs::remove_dir_all(&install_dir);
        fs::rename(&tmp, &install_dir)?;

        Ok(self.resolver.exe_path(spec))
    }

    /// The files to try for a version the manifest does not pin, best first.
    ///
    /// Read from upstream wherever upstream says: php.net's listing names the
    /// Windows archive outright, and for the databases the name the version
    /// picker confirmed goes first.
    fn published(
        &self,
        tool: Tool,
        ver: &str,
        platform: Platform,
    ) -> Result<Vec<ToolSpec>, RuntimeError> {
        let mut list = candidates(tool, ver, platform);
        match tool {
            Tool::Php if platform.is_windows() => {
                match versions::php_archive(platform, ver, &self.cache_dir) {
                    Ok(Some(file)) => {
                        for spec in &mut list {
                            spec.url = format!("{PHP_WINDOWS_ARCHIVE}{file}");
                        }
                    }
                    Ok(None) => return Err(self.not_published(tool, ver, platform, None)),
                    // The listing itself is unreachable. The tabulated name is
                    // still right for every release it was measured against.
                    Err(e) => {
                        tracing::warn!("php.net listing unavailable, using the tabulated name: {e}")
                    }
                }
            }
            Tool::MariaDb | Tool::MySql => {
                let known = versions::verified_url(tool, platform, ver, &self.cache_dir);
                if let Some(i) = known.and_then(|url| list.iter().position(|c| c.url == url)) {
                    let confirmed = list.remove(i);
                    list.insert(0, confirmed);
                }
            }
            _ => {}
        }
        Ok(list)
    }

    /// Download and install the first of `options` that exists and can run
    /// here. "No such file" moves on to the next name; any other failure is
    /// the network's and stops, because trying another name would hide it.
    fn fetch_first(
        &self,
        tool: Tool,
        ver: &str,
        platform: Platform,
        options: &[ToolSpec],
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, RuntimeError> {
        let tmp_archive = self
            .resolver
            .runtimes_dir()
            .join(".tmp")
            .join(format!("{}-{ver}.download", tool_dir(tool)));
        let glibc = debbundle::host_glibc();
        let mut too_new = None;
        for spec in options {
            if !versions::runs_on(spec, glibc) {
                too_new = Some(spec);
                continue;
            }
            match download::download_to(&spec.url, &tmp_archive, &mut on_progress) {
                Ok(()) => {
                    let path = self.install_from_archive(spec, &tmp_archive)?;
                    let _ = fs::remove_file(&tmp_archive);
                    return Ok(path);
                }
                Err(RuntimeError::Absent { .. }) => continue,
                Err(e) => return Err(e),
            }
        }
        Err(self.not_published(tool, ver, platform, too_new))
    }

    /// The error for a release that cannot be had here, as a sentence naming
    /// the nearest one that can. `too_new` is a build that was skipped because
    /// this host's glibc cannot load it.
    fn not_published(
        &self,
        tool: Tool,
        ver: &str,
        platform: Platform,
        too_new: Option<&ToolSpec>,
    ) -> RuntimeError {
        let ttl = versions::DEFAULT_TTL;
        let available = match tool {
            Tool::Php => versions::php_versions(platform, &self.cache_dir, ttl),
            Tool::MariaDb => versions::mariadb_versions(platform, &self.cache_dir, ttl),
            Tool::MySql => versions::mysql_versions(platform, &self.cache_dir, ttl),
            _ => Ok(Vec::new()),
        }
        .unwrap_or_default();
        // Only blame glibc for a build that is really there.
        let reason = too_new
            .filter(|spec| {
                download::probe_all(std::slice::from_ref(&spec.url))
                    .first()
                    .is_some_and(|p| *p == download::Probe::Exists)
            })
            .and_then(|spec| {
                let (a, b) = versions::needs_glibc(spec)?;
                let have = debbundle::host_glibc()
                    .map(|(x, y)| format!("{x}.{y}"))
                    .unwrap_or_else(|| "an older one".into());
                Some(format!(
                    "its only build for this platform needs glibc {a}.{b} and this system has {have}"
                ))
            });
        RuntimeError::NotPublished(versions::not_published(
            tool,
            ver,
            platform,
            reason.as_deref(),
            versions::nearest_version(&available, ver).as_deref(),
        ))
    }

    /// Ensure `tool@ver` is installed: download → verify → extract → atomically
    /// install (idempotent via the `.complete` sentinel). Blocking; call from a
    /// background thread (e.g. `tokio::task::spawn_blocking`).
    /// For PHP the user may supply any version string; if it is not in the manifest
    /// a dynamic URL is constructed from the static-php.dev CDN pattern.
    pub fn ensure(
        &self,
        tool: Tool,
        ver: &str,
        platform: Platform,
        on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<PathBuf, RuntimeError> {
        // PHP 5.6/7.x on Linux has no static build and is assembled from a
        // pinned set of packages instead; Apache has no upstream Linux binary
        // at all and is always installed that way.
        if platform == Platform::LinuxX64 {
            if tool == Tool::Php {
                if let Some(bundle) = debbundle::bundle_for(ver) {
                    return self.ensure_deb_bundle(
                        tool,
                        ver,
                        &bundle.exe,
                        &bundle.debs,
                        on_progress,
                    );
                }
            }
            if tool == Tool::Apache {
                let bundle = apachebundle::bundle()?;
                return self.ensure_deb_bundle(
                    tool,
                    &bundle.version,
                    &bundle.exe,
                    &bundle.debs,
                    on_progress,
                );
            }
        }
        if tool == Tool::Apache {
            return Err(RuntimeError::Other(
                "Apache is only bundled for Linux at the moment; sites on this platform use nginx"
                    .into(),
            ));
        }
        let pinned = self.manifest.find(tool, ver, platform).cloned();
        // Where it installs to and whether it is there do not depend on which
        // file it comes from, so a cached runtime costs no request at all.
        let nominal = match pinned.clone().or_else(|| dynamic_spec(tool, ver, platform)) {
            Some(s) => s,
            None if matches!(tool, Tool::Php | Tool::MariaDb | Tool::MySql) => {
                return Err(self.not_published(tool, ver, platform, None))
            }
            None => return Err(RuntimeError::NotFound(tool, ver.to_string())),
        };
        let exe = if self.resolver.is_installed(&nominal) {
            self.resolver.exe_path(&nominal)
        } else {
            let options = match pinned {
                Some(row) => vec![row],
                None => self.published(tool, ver, platform)?,
            };
            self.fetch_first(tool, ver, platform, &options, on_progress)?
        };
        // MySQL's Linux build needs a library that is a package, not part of any
        // base system, so it travels with the server.
        if tool == Tool::MySql && mysqlbundle::needs_extras(platform) {
            let install_dir = self.resolver.install_dir(tool, ver);
            mysqlbundle::install_extras(&install_dir, &self.resolver.runtimes_dir().join(".tmp"))?;
        }
        // For php.net builds, write a php.ini enabling the database extensions
        // if one does not already exist. static-php.dev builds compile every
        // extension in and have no ext/ directory.
        if tool == Tool::Php {
            setup_windows_php_ini(&exe)?;
        }
        // php.net's and MySQL's Windows builds link the Visual C++ runtime,
        // which Windows does not ship. Also done for an install that predates
        // the bundled runtimes, since it is skipped for files already present.
        if platform.is_windows() && matches!(tool, Tool::Php | Tool::MySql) {
            wincrt::deploy_beside(&exe).map_err(|e| {
                RuntimeError::Other(format!(
                    "could not place the Visual C++ runtime beside {}: {e}",
                    exe.display()
                ))
            })?;
        }
        Ok(exe)
    }
}

/// For php.net Windows builds: write a minimal php.ini enabling the extensions
/// WordPress needs if one does not already exist. static-php.dev builds compile
/// everything in and have no ext/ directory, so this is a no-op for those.
fn setup_windows_php_ini(php_exe: &Path) -> Result<(), RuntimeError> {
    let Some(php_dir) = php_exe.parent() else {
        return Ok(());
    };
    let ext_dir = php_dir.join("ext");
    // Only php.net extracts have an ext/ directory with DLL extensions. 5.x
    // before 5.5 may carry only ext/mysql.
    if !ext_dir.join("php_mysqli.dll").exists() && !ext_dir.join("php_mysql.dll").exists() {
        return Ok(());
    }
    let ini_path = php_dir.join("php.ini");
    if ini_path.exists() {
        return Ok(());
    }
    // Enable the extensions WordPress needs, but only those whose DLL is actually
    // present in ext/ (the gd DLL is `php_gd2.dll` on PHP 7.x, `php_gd.dll` on 8.x,
    // and a few extensions vary by build) — writing a line for a missing DLL makes
    // PHP emit a startup warning on every invocation.
    let mut content = format!("extension_dir={}\n", ext_dir.to_string_lossy());
    let candidates = [
        "php_openssl.dll",
        "php_curl.dll",
        "php_mysql.dll",
        "php_mysqli.dll",
        "php_pdo.dll",
        "php_pdo_mysql.dll",
        "php_mbstring.dll",
        "php_zip.dll",
        "php_gd2.dll",
        "php_gd.dll",
        "php_fileinfo.dll",
        "php_exif.dll",
        "php_intl.dll",
        "php_sodium.dll",
    ];
    for dll in candidates {
        if ext_dir.join(dll).exists() {
            content.push_str(&format!("extension={dll}\n"));
        }
    }
    fs::write(&ini_path, content)?;
    Ok(())
}

/// On Windows there is no php-fpm; the stack must use `php.exe` in FastCGI mode (`-b <addr>`).
pub enum PhpSapi {
    FpmUnix(PathBuf),
    CgiWindows(PathBuf),
}

pub fn select_php_sapi(install_dir: &Path, platform: Platform) -> Result<PhpSapi, RuntimeError> {
    match platform {
        Platform::WindowsX64 => Ok(PhpSapi::CgiWindows(install_dir.join("php.exe"))),
        _ => Ok(PhpSapi::FpmUnix(install_dir.join("sbin").join("php-fpm"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zw = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn wp_cli_is_the_pinned_release_on_every_platform() {
        let m = Manifest::embedded();
        for platform in [
            Platform::WindowsX64,
            Platform::WindowsX86,
            Platform::LinuxX64,
        ] {
            let spec = m.find(Tool::WpCli, "2.12.0", platform).unwrap();
            assert!(spec.url.contains("/v2.12.0/"), "{}", spec.url);
            assert_eq!(spec.sha256, WP_CLI_SHA256);
        }
    }

    #[test]
    fn a_cached_file_that_is_not_the_pinned_one_is_not_installed() {
        // Machines that fetched WP-CLI 3 under the name 2.12.0 must fetch again.
        let root = std::env::temp_dir().join(format!("wppond-pin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let resolver = Resolver::new(root.clone());
        let mut spec = Manifest::embedded()
            .find(Tool::WpCli, "2.12.0", Platform::LinuxX64)
            .unwrap()
            .clone();
        fs::create_dir_all(resolver.install_dir(spec.tool, &spec.version)).unwrap();
        fs::write(resolver.sentinel(spec.tool, &spec.version), "{}").unwrap();
        fs::write(resolver.exe_path(&spec), b"another release").unwrap();
        assert!(!resolver.is_installed(&spec));
        spec.sha256 = verify::sha256_bytes(b"another release");
        assert!(resolver.is_installed(&spec));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sha256_matches_known_vector() {
        // SHA-256("abc")
        assert_eq!(
            verify::sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn manifest_has_windows_specs() {
        let m = Manifest::embedded();
        let php = m.find(Tool::Php, "8.5.5", Platform::WindowsX64).unwrap();
        assert_eq!(php.exe_rel, "php.exe"); // Windows: single php.exe in FastCGI mode, no php-fpm
        assert!(m
            .find(Tool::Nginx, "1.30.2", Platform::WindowsX64)
            .is_some());
        assert!(m.find(Tool::Php, "9.9.9", Platform::WindowsX64).is_none());
    }

    #[test]
    fn win32_resolves_every_width_neutral_runtime() {
        let m = Manifest::embedded();
        // Without these a 32-bit host can install nothing at all: site
        // creation acquires nginx and WP-CLI before it touches the database.
        for (tool, ver) in [
            (Tool::Nginx, "1.30.2"),
            (Tool::WpCli, "2.12.0"),
            (Tool::Adminer, "5.4.2"),
        ] {
            let x86 = m
                .find(tool, ver, Platform::WindowsX86)
                .unwrap_or_else(|| panic!("no WindowsX86 row for {tool:?} {ver}"));
            let x64 = m.find(tool, ver, Platform::WindowsX64).unwrap();
            // The same upstream artifact, so the two rows must not drift apart.
            assert_eq!(x86.url, x64.url);
            assert_eq!(x86.exe_rel, x64.exe_rel);
            assert_eq!(x86.strip_prefix, x64.strip_prefix);
        }
        // The database rows are width-dependent and must not be answered from
        // the x64 manifest: those come from `dynamic_*_spec`, which knows the
        // win32 package names and where upstream stopped publishing them.
        assert!(m
            .find(Tool::MariaDb, "11.8.8", Platform::WindowsX86)
            .is_none());
    }

    #[test]
    fn any_mariadb_release_resolves_to_an_archive_url() {
        let spec = dynamic_spec(Tool::MariaDb, "10.6.21", Platform::LinuxX64).expect("linux spec");
        assert_eq!(
            spec.url,
            "https://archive.mariadb.org/mariadb-10.6.21/bintar-linux-systemd-x86_64/mariadb-10.6.21-linux-systemd-x86_64.tar.gz"
        );
        // The tarball wraps everything in one directory that must be stripped,
        // or every path gains a version-specific prefix.
        assert_eq!(
            spec.strip_prefix.as_deref(),
            Some("mariadb-10.6.21-linux-systemd-x86_64/")
        );
        assert_eq!(spec.exe_rel, "bin/mariadbd");

        let win = dynamic_spec(Tool::MariaDb, "11.4.5", Platform::WindowsX64).expect("win spec");
        assert!(win
            .url
            .ends_with("winx64-packages/mariadb-11.4.5-winx64.zip"));
        assert_eq!(win.exe_rel, "bin/mariadbd.exe");

        // nginx has no such pattern wired up, so it stays manifest-only.
        assert!(dynamic_spec(Tool::Nginx, "1.30.4", Platform::LinuxX64).is_none());
    }

    #[test]
    fn any_mysql_release_resolves_to_the_minimal_tarball() {
        let spec = dynamic_spec(Tool::MySql, "8.4.6", Platform::LinuxX64).expect("linux spec");
        assert_eq!(
            spec.url,
            "https://cdn.mysql.com/archives/mysql-8.4/mysql-8.4.6-linux-glibc2.17-x86_64-minimal.tar.xz"
        );
        // The full tarball is ~900 MB and mostly debug symbols.
        assert!(spec.url.contains("-minimal."), "{}", spec.url);
        // glibc2.17 is the lowest baseline Oracle publishes, so it loads on
        // 16.04 as well as on the newest release; glibc2.28 would not.
        assert!(spec.url.contains("glibc2.17"), "{}", spec.url);
        assert_eq!(spec.kind, ArchiveKind::TarXz);
        assert_eq!(spec.exe_rel, "bin/mysqld");
        assert_eq!(
            spec.strip_prefix.as_deref(),
            Some("mysql-8.4.6-linux-glibc2.17-x86_64-minimal/")
        );

        let win = dynamic_spec(Tool::MySql, "9.4.0", Platform::WindowsX64).expect("win spec");
        assert!(win.url.ends_with("mysql-9.4.0-winx64.zip"), "{}", win.url);
        assert_eq!(win.exe_rel, "bin/mysqld.exe");

        // 32-bit Windows has its own package name, and only for old releases.
        let x86 = dynamic_spec(Tool::MySql, "5.7.44", Platform::WindowsX86).expect("x86 spec");
        assert!(x86.url.ends_with("mysql-5.7.44-win32.zip"), "{}", x86.url);
    }

    #[test]
    fn php_8_resolves_on_32_bit_windows() {
        // Whatever the picker lists must resolve to a download, and the picker
        // scrapes php.net's archive index, which carries x86 for all of 8.x.
        let x86 = dynamic_spec(Tool::Php, "8.3.30", Platform::WindowsX86).expect("x86 spec");
        assert_eq!(
            x86.url,
            "https://downloads.php.net/~windows/releases/archives/php-8.3.30-nts-Win32-vs16-x86.zip"
        );
        // 8.4 is where php.net moved to the VS17 toolchain.
        let newer = dynamic_spec(Tool::Php, "8.5.5", Platform::WindowsX86).expect("x86 spec");
        assert!(
            newer.url.ends_with("php-8.5.5-nts-Win32-vs17-x86.zip"),
            "{}",
            newer.url
        );
        let older = dynamic_spec(Tool::Php, "8.0.30", Platform::WindowsX86).expect("x86 spec");
        assert!(
            older.url.ends_with("php-8.0.30-nts-Win32-vs16-x86.zip"),
            "{}",
            older.url
        );

        // 64-bit comes from the same archive. static-php.dev stopped at 8.5.5
        // while the picker offered 8.5.12, which is how the 404 reached a user.
        let x64 = dynamic_spec(Tool::Php, "8.5.12", Platform::WindowsX64).expect("x64 spec");
        assert_eq!(
            x64.url,
            "https://downloads.php.net/~windows/releases/archives/php-8.5.12-nts-Win32-vs17-x64.zip"
        );
    }

    #[test]
    fn windows_php_tokens_match_the_archive() {
        // Measured against every NTS zip in the archive listing, both widths.
        // None of these follow from the version number alone.
        for (version, platform, file) in [
            (
                "7.4.33",
                Platform::WindowsX86,
                "php-7.4.33-nts-Win32-vc15-x86.zip",
            ),
            (
                "7.4.33",
                Platform::WindowsX64,
                "php-7.4.33-nts-Win32-vc15-x64.zip",
            ),
            (
                "7.3.33",
                Platform::WindowsX64,
                "php-7.3.33-nts-Win32-VC15-x64.zip",
            ),
            (
                "7.1.33",
                Platform::WindowsX64,
                "php-7.1.33-nts-Win32-VC14-x64.zip",
            ),
            (
                "5.6.40",
                Platform::WindowsX86,
                "php-5.6.40-nts-Win32-VC11-x86.zip",
            ),
            (
                "5.5.38",
                Platform::WindowsX64,
                "php-5.5.38-nts-Win32-VC11-x64.zip",
            ),
            (
                "5.4.45",
                Platform::WindowsX86,
                "php-5.4.45-nts-Win32-VC9-x86.zip",
            ),
            (
                "5.3.29",
                Platform::WindowsX86,
                "php-5.3.29-nts-Win32-VC9-x86.zip",
            ),
            (
                "5.2.17",
                Platform::WindowsX86,
                "php-5.2.17-nts-Win32-VC6-x86.zip",
            ),
            (
                "8.0.30",
                Platform::WindowsX64,
                "php-8.0.30-nts-Win32-vs16-x64.zip",
            ),
            (
                "8.4.20",
                Platform::WindowsX86,
                "php-8.4.20-nts-Win32-vs17-x86.zip",
            ),
            (
                "8.5.13",
                Platform::WindowsX64,
                "php-8.5.13-nts-Win32-vs17-x64.zip",
            ),
            // 8.6 is where php.net moved to VS18: both widths answer 200 under
            // this name and 404 under vs17.
            (
                "8.6.0",
                Platform::WindowsX64,
                "php-8.6.0-nts-Win32-vs18-x64.zip",
            ),
            (
                "8.6.0",
                Platform::WindowsX86,
                "php-8.6.0-nts-Win32-vs18-x86.zip",
            ),
        ] {
            let spec = dynamic_spec(Tool::Php, version, platform).expect("spec");
            assert_eq!(spec.url, format!("{PHP_WINDOWS_ARCHIVE}{file}"));
        }
    }

    #[test]
    fn pinned_windows_php_rows_use_the_measured_tokens() {
        // The pin carried `vs16` for 7.4.33 after php.net republished it as
        // `vc15`, so the default-looking choice 404'd too.
        let m = Manifest::embedded();
        let seven = m
            .find(Tool::Php, "7.4.33", Platform::WindowsX64)
            .expect("pinned");
        assert!(
            seven.url.ends_with("php-7.4.33-nts-Win32-vc15-x64.zip"),
            "{}",
            seven.url
        );
        for spec in m
            .specs
            .iter()
            .filter(|s| s.tool == Tool::Php && s.platform.is_windows())
        {
            assert!(!spec.url.contains("windows.php.net"), "{}", spec.url);
        }
    }

    #[test]
    fn install_from_zip_strips_prefix_and_writes_sentinel() {
        let base = std::env::temp_dir().join(format!("wppond-rt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("nginx.zip");
        make_zip(
            &zip_path,
            &[
                ("nginx-1.30.2/nginx.exe", b"MZ-fake-binary"),
                ("nginx-1.30.2/conf/nginx.conf", b"worker_processes 1;"),
            ],
        );

        let rm = RuntimeManager::new(base.join("data")).unwrap();
        let spec = rm
            .manifest()
            .find(Tool::Nginx, "1.30.2", Platform::WindowsX64)
            .unwrap()
            .clone();
        let exe = rm.install_from_archive(&spec, &zip_path).unwrap();

        assert!(exe.ends_with("nginx.exe"));
        assert!(exe.exists());
        assert!(rm
            .resolver()
            .install_dir(Tool::Nginx, "1.30.2")
            .join("conf/nginx.conf")
            .exists());
        assert!(rm.resolver().is_installed(&spec));
        // resolve() answers for the *host* platform, so it only sees this
        // Windows row when the tests themselves run on Windows.
        #[cfg(windows)]
        assert_eq!(rm.resolve(Tool::Nginx, "1.30.2"), Some(exe));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn zip_slip_is_rejected() {
        let base = std::env::temp_dir().join(format!("wppond-rt-slip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("evil.zip");
        make_zip(&zip_path, &[("../escape.txt", b"pwned")]);

        let err = extract::extract_zip(&zip_path, &base.join("out"), None).unwrap_err();
        assert!(matches!(err, RuntimeError::Other(_)));
        assert!(!base.join("escape.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore = "hits the network; run with --ignored"]
    fn ensure_downloads_wpcli_over_network() {
        let base = std::env::temp_dir().join(format!("wppond-rt-net-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let rm = RuntimeManager::new(base.join("data")).unwrap();
        let exe = rm
            .ensure(Tool::WpCli, "2.12.0", Platform::WindowsX64, |_d, _t| {})
            .unwrap();
        assert!(exe.exists());
        assert!(exe.ends_with("wp-cli.phar"));
        // Second call is a no-op (already installed → no network).
        let exe2 = rm
            .ensure(Tool::WpCli, "2.12.0", Platform::WindowsX64, |_d, _t| {})
            .unwrap();
        assert_eq!(exe, exe2);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checksum_mismatch_aborts() {
        let base = std::env::temp_dir().join(format!("wppond-rt-ck-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let zip_path = base.join("a.zip");
        make_zip(&zip_path, &[("x.txt", b"hello")]);

        let mut spec = Manifest::embedded()
            .find(Tool::Nginx, "1.30.2", Platform::WindowsX64)
            .unwrap()
            .clone();
        spec.sha256 = "deadbeef".into(); // wrong
        let rm = RuntimeManager::new(base.join("data")).unwrap();
        assert!(matches!(
            rm.install_from_archive(&spec, &zip_path),
            Err(RuntimeError::Checksum { .. })
        ));
        assert!(!rm.resolver().is_installed(&spec));

        let _ = fs::remove_dir_all(&base);
    }
}
