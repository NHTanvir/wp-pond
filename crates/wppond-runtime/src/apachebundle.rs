//! Installing Apache httpd from a bundle of Debian packages.
//!
//! Upstream publishes no binary tarball of httpd for Linux, so the web-server
//! choice would otherwise be nginx-or-nothing on this platform. Ubuntu does ship
//! one, and the same approach the PHP 5.6/7.x bundles use works here: the full
//! dependency closure is pinned, extracted into one prefix, and run with
//! `LD_LIBRARY_PATH` pointed inside it — nothing depends on host packages.
//!
//! The package set is pinned by `dist/manifests/apache-linux-deb.json`; see
//! `scripts/gen-apache-linux-manifest.py`.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::RuntimeError;

/// The pinned manifest, embedded so no apt index is fetched at runtime.
const MANIFEST_JSON: &str = include_str!("../../../dist/manifests/apache-linux-deb.json");

#[derive(Debug, Clone, Deserialize)]
pub struct ApacheBundle {
    /// httpd version this bundle installs, e.g. `2.4.52`.
    pub version: String,
    /// Path of the httpd binary inside the extracted prefix.
    pub exe: String,
    /// Directory of loadable modules inside the prefix.
    pub modules: String,
    /// The MIME map httpd refuses to start without.
    pub mime_types: String,
    pub debs: Vec<String>,
}

/// The single pinned Apache bundle.
pub fn bundle() -> Result<ApacheBundle, RuntimeError> {
    serde_json::from_str(MANIFEST_JSON)
        .map_err(|e| RuntimeError::Other(format!("apache deb manifest: {e}")))
}

/// The httpd version WP Pond installs, if a bundle exists for this platform.
pub fn available_version(platform: crate::Platform) -> Option<String> {
    if platform != crate::Platform::LinuxX64 {
        return None;
    }
    bundle().ok().map(|b| b.version)
}

/// Where an installed Apache keeps the pieces its config has to name.
#[derive(Debug, Clone)]
pub struct ApacheLayout {
    pub bin: PathBuf,
    pub modules_dir: PathBuf,
    pub mime_types: PathBuf,
    /// `ServerRoot`: httpd requires one to exist even when every other path in
    /// the config is absolute.
    pub server_root: PathBuf,
    pub lib_path: Option<String>,
}

/// Resolve the layout of the Apache installed at `install_dir`.
pub fn layout(install_dir: &Path) -> Result<ApacheLayout, RuntimeError> {
    let b = bundle()?;
    Ok(ApacheLayout {
        bin: install_dir.join(&b.exe),
        modules_dir: install_dir.join(&b.modules),
        mime_types: install_dir.join(&b.mime_types),
        server_root: install_dir.to_path_buf(),
        lib_path: Some(
            crate::debbundle::library_paths(install_dir)
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(":"),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_parses_and_names_every_path_the_config_needs() {
        let b = bundle().expect("bundle");
        assert!(b.version.starts_with("2.4."), "{}", b.version);
        assert_eq!(b.exe, "usr/sbin/apache2");
        assert!(b.debs.len() > 20, "only {} debs", b.debs.len());
        assert!(b.debs.iter().all(|u| u.ends_with(".deb")));
        // httpd aborts at startup without a MIME map, so it must be bundled.
        // The package is mime-support on 16.04, which the closure is pinned
        // from; later releases renamed it media-types.
        assert!(
            b.debs
                .iter()
                .any(|u| u.contains("mime-support") || u.contains("media-types")),
            "the mime.types package is missing"
        );
        // Pinned from the oldest supported target, not from whatever release the
        // generator was last run on.
        assert!(
            b.debs
                .iter()
                .all(|u| u.starts_with("http://archive.ubuntu.com/")),
            "every package must come from the Ubuntu archive"
        );
    }

    #[test]
    fn layout_points_inside_the_prefix() {
        let l = layout(Path::new("/r/apache/2.4.52")).expect("layout");
        assert!(l.bin.ends_with("usr/sbin/apache2"));
        assert!(l.modules_dir.ends_with("usr/lib/apache2/modules"));
        assert!(l.mime_types.ends_with("etc/mime.types"));
        let libs = l
            .lib_path
            .expect("a package bundle runs against its own libs");
        assert!(libs.contains("/r/apache/2.4.52/usr/lib/x86_64-linux-gnu"));
    }
}
