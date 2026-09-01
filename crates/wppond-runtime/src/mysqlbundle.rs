//! The extra pieces a bundled MySQL needs to run anywhere.
//!
//! Oracle's Linux tarballs link `libaio.so.1`, which is a *package* on every
//! Ubuntu rather than part of the base system — and one whose name has since
//! changed (`libaio1` → `libaio1t64`). Nothing about a user's machine can be
//! assumed, so it is bundled with the server and reached through
//! `LD_LIBRARY_PATH` inside the install prefix.
//!
//! It is pinned from **xenial (16.04)**, the oldest supported target: glibc is
//! forward compatible and not backward compatible, so a library taken from a
//! newer release would refuse to load on an older one.

use std::path::Path;

use crate::RuntimeError;

/// `libaio1` from Ubuntu 16.04. Links against glibc 2.23, so it loads on 16.04
/// and on every release after it.
const LIBAIO_DEB: &str =
    "http://archive.ubuntu.com/ubuntu/pool/main/liba/libaio/libaio1_0.3.110-2_amd64.deb";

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
    let deb = cache_dir.join("libaio1.deb");
    crate::download::download_to(LIBAIO_DEB, &deb, |_, _| {})?;
    crate::debbundle::extract_deb(&deb, install_dir)?;
    let _ = std::fs::remove_file(&deb);
    std::fs::write(&marker, LIBAIO_DEB)?;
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
    fn the_pinned_library_comes_from_the_oldest_supported_release() {
        // Taken from a newer release it would need a newer glibc and fail to
        // load on 16.04 — the exact mistake the golden rule exists to prevent.
        assert!(LIBAIO_DEB.contains("libaio1_0.3.110-2"), "{LIBAIO_DEB}");
        assert!(LIBAIO_DEB.starts_with("http://archive.ubuntu.com/"));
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
