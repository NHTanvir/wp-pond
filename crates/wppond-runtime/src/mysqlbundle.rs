//! The extra pieces a bundled MySQL needs to run anywhere.
//!
//! Oracle's Linux tarballs ship most of their dependencies under `lib/private`,
//! but not all of them. The server links `libaio.so.1` and `libnuma.so.1`, and
//! the client links `libncurses.so.5`/`libtinfo.so.5` — packages rather than
//! parts of any base system, and ones whose names have since moved on
//! (`libaio1` → `libaio1t64`, ncurses 5 → 6). Nothing about a user's machine
//! can be assumed, so all of them are bundled with the server and reached
//! through `LD_LIBRARY_PATH` inside the install prefix.
//!
//! `libnuma` is here because of the golden rule, not because of a bug report:
//! the development host happened to have it, so the server started, and it took
//! running the bundle inside the oldest supported release to see the failure a
//! user would have hit.
//!
//! It is pinned from **xenial (16.04)**, the oldest supported target: glibc is
//! forward compatible and not backward compatible, so a library taken from a
//! newer release would refuse to load on an older one.

use std::path::Path;

use crate::RuntimeError;

/// The packages MySQL needs and does not carry, pinned from Ubuntu 16.04.
///
/// `libncurses5`/`libtinfo5` are what the *client* wants — the version suffix
/// matters, since every current release ships `.so.6` and nothing else, so the
/// client would fail to start on a modern machine without these.
pub(crate) const EXTRA_DEBS: &[&str] = &[
    "http://archive.ubuntu.com/ubuntu/pool/main/liba/libaio/libaio1_0.3.110-2_amd64.deb",
    "http://archive.ubuntu.com/ubuntu/pool/main/n/numactl/libnuma1_2.0.11-1ubuntu1_amd64.deb",
    "http://archive.ubuntu.com/ubuntu/pool/main/n/ncurses/libncurses5_6.0+20160213-1ubuntu1_amd64.deb",
    "http://archive.ubuntu.com/ubuntu/pool/main/n/ncurses/libtinfo5_6.0+20160213-1ubuntu1_amd64.deb",
];

/// Whether this platform's MySQL needs anything bundled alongside it.
pub fn needs_extras(platform: crate::Platform) -> bool {
    platform == crate::Platform::LinuxX64
}

/// Install MySQL's bundled library dependencies into `install_dir`.
///
/// Idempotent: the marker file means a re-run of `ensure` does not refetch.
pub fn install_extras(install_dir: &Path, cache_dir: &Path) -> Result<(), RuntimeError> {
    let marker = install_dir.join(".extras");
    if marker.exists() {
        return Ok(());
    }
    for url in EXTRA_DEBS {
        let name = url.rsplit('/').next().unwrap_or("extra.deb");
        let deb = cache_dir.join(name);
        crate::download::download_to(url, &deb, |_, _| {})?;
        crate::debbundle::extract_deb(&deb, install_dir)?;
        let _ = std::fs::remove_file(&deb);
    }
    std::fs::write(&marker, EXTRA_DEBS.join("\n"))?;
    Ok(())
}

/// `LD_LIBRARY_PATH` for a bundled MySQL: the server's own `lib/` plus the
/// directories the bundled packages install into.
pub fn library_path(install_dir: &Path) -> String {
    let mut dirs = vec![install_dir.join("lib"), install_dir.join("lib/private")];
    dirs.extend(crate::debbundle::library_paths(install_dir));
    dirs.iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_libraries_come_from_the_oldest_supported_release() {
        // Taken from a newer release these would need a newer glibc and fail to
        // load on 16.04 — the exact mistake the golden rule exists to prevent.
        assert!(EXTRA_DEBS.iter().any(|u| u.contains("libaio1_0.3.110-2")));
        // Missing this only showed up when the bundle was run on 16.04; the
        // development host had it.
        assert!(EXTRA_DEBS.iter().any(|u| u.contains("libnuma1_2.0.11")));
        // The client links the ncurses 5 sonames, which no current release has.
        assert!(EXTRA_DEBS
            .iter()
            .any(|u| u.contains("libncurses5_6.0+20160213")));
        assert!(EXTRA_DEBS
            .iter()
            .any(|u| u.contains("libtinfo5_6.0+20160213")));
        assert!(EXTRA_DEBS
            .iter()
            .all(|u| u.starts_with("http://archive.ubuntu.com/") && u.ends_with(".deb")));
    }

    #[test]
    fn library_path_covers_both_the_server_and_the_bundled_packages() {
        let p = library_path(Path::new("/r/mysql/8.4.6"));
        assert!(p.contains("/r/mysql/8.4.6/lib"));
        // Packages split between /usr/lib and /lib, and the multiarch triplet
        // directory is where a .deb actually puts a shared library.
        assert!(p.contains("/r/mysql/8.4.6/usr/lib/x86_64-linux-gnu"));
    }

    #[test]
    fn extras_are_linux_only() {
        assert!(needs_extras(crate::Platform::LinuxX64));
        assert!(!needs_extras(crate::Platform::WindowsX64));
    }
}
