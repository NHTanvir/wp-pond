use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::RuntimeError;

/// Normalize an archive entry name to a safe relative path, applying an optional
/// `strip_prefix`. Returns `None` for traversal/absolute/drive-qualified paths.
pub fn safe_rel(name: &str, strip_prefix: Option<&str>) -> Option<PathBuf> {
    let norm = name.replace('\\', "/");
    let stripped = match strip_prefix {
        Some(pfx) => norm.strip_prefix(pfx).map(str::to_string).unwrap_or(norm),
        None => norm,
    };
    let mut rel = PathBuf::new();
    for comp in stripped.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return None; // path traversal
        }
        // A drive-qualified first component ("C:", "C:foo") escapes the
        // destination on Windows and is never legitimate in an archive.
        if rel.as_os_str().is_empty()
            && comp.len() >= 2
            && comp.as_bytes()[1] == b':'
            && comp.as_bytes()[0].is_ascii_alphabetic()
        {
            return None;
        }
        // Elsewhere a colon only means something on Windows, where it opens an
        // NTFS alternate data stream. On Unix it is an ordinary filename
        // character — Perl man pages ship names like "Defoma::Common.3pm".
        if cfg!(windows) && comp.contains(':') {
            return None;
        }
        rel.push(comp);
    }
    Some(rel)
}

fn unsafe_path(name: &str) -> RuntimeError {
    RuntimeError::Other(format!("unsafe archive path rejected: {name}"))
}

/// Apply a Unix mode captured from an archive entry. Zip stores the mode in an
/// extra field that `fs::File::create` cannot reproduce, so without this every
/// extracted binary lands at 0644 and fails to exec with EACCES.
#[cfg(unix)]
pub fn apply_unix_mode(path: &Path, mode: Option<u32>) -> Result<(), RuntimeError> {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(m) = mode {
        fs::set_permissions(path, fs::Permissions::from_mode(m & 0o7777))?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn apply_unix_mode(_path: &Path, _mode: Option<u32>) -> Result<(), RuntimeError> {
    Ok(())
}

/// Mark `path` executable by its owner (Unix only; a no-op on Windows, where
/// executability comes from the file extension).
pub fn set_executable(path: &Path) -> Result<(), RuntimeError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(perms.mode() | 0o755);
        fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Extract a zip into `dest`, applying `strip_prefix` and rejecting unsafe paths.
pub fn extract_zip(
    archive: &Path,
    dest: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), RuntimeError> {
    let file = fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| RuntimeError::Other(e.to_string()))?;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| RuntimeError::Other(e.to_string()))?;
        let name = entry.name().to_string();
        let rel = safe_rel(&name, strip_prefix).ok_or_else(|| unsafe_path(&name))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(p) = out.parent() {
            fs::create_dir_all(p)?;
        }
        let mode = entry.unix_mode();
        let mut of = fs::File::create(&out)?;
        io::copy(&mut entry, &mut of)?;
        drop(of);
        apply_unix_mode(&out, mode)?;
    }
    Ok(())
}

/// Extract a `.tar.xz` archive.
///
/// Decoded as a stream, so the memory this needs does not depend on how big the
/// archive is. That is not a micro-optimisation: the obvious pure-Rust decoder
/// accumulates its entire output before writing any of it — `LzAccumBuffer` with
/// no bound — which made unpacking MySQL's 66 MB tarball peak at 918 MB of
/// resident memory no matter where the output was pointed.
pub fn extract_tar_xz(
    archive: &Path,
    dest: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), RuntimeError> {
    let file = io::BufReader::new(fs::File::open(archive)?);
    let decoded = xz4rust::XzReader::new(file);
    unpack_tar(tar::Archive::new(decoded), dest, strip_prefix)
}

/// Extract a `.tar.gz` into `dest`, applying `strip_prefix` and rejecting unsafe paths.
pub fn extract_tar_gz(
    archive: &Path,
    dest: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), RuntimeError> {
    let file = fs::File::open(archive)?;
    let gz = flate2::read::GzDecoder::new(file);
    unpack_tar(tar::Archive::new(gz), dest, strip_prefix)
}

/// Unpack tar entries into `dest`, rejecting any path that escapes it.
fn unpack_tar<R: io::Read>(
    mut ar: tar::Archive<R>,
    dest: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), RuntimeError> {
    for entry in ar.entries()? {
        let mut entry = entry?;
        let name = entry.path()?.to_string_lossy().into_owned();
        let rel = safe_rel(&name, strip_prefix).ok_or_else(|| unsafe_path(&name))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if let Some(p) = out.parent() {
            fs::create_dir_all(p)?;
        }
        entry.unpack(&out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_drive_letters() {
        assert!(safe_rel("../etc/passwd", None).is_none());
        assert!(safe_rel("a/../../b", None).is_none());
        assert!(safe_rel("C:/windows/system32", None).is_none());
        assert!(safe_rel("C:evil", None).is_none());
    }

    #[test]
    fn keeps_colons_in_ordinary_unix_names() {
        // Perl man pages ship names like this; rejecting them aborted the
        // extraction of packages that merely happened to include docs.
        let rel = safe_rel("./usr/share/man/man3/Defoma::Common.3pm.gz", None);
        if cfg!(windows) {
            assert!(rel.is_none(), "a colon is not a legal filename on Windows");
        } else {
            assert_eq!(
                rel.unwrap(),
                PathBuf::from("usr/share/man/man3/Defoma::Common.3pm.gz")
            );
        }
    }

    #[test]
    fn strips_the_leading_directory() {
        assert_eq!(
            safe_rel("nginx-1.30.2/conf/nginx.conf", Some("nginx-1.30.2/")).unwrap(),
            PathBuf::from("conf/nginx.conf")
        );
    }

    /// WordPress 7.1 has a path longer than ustar's 100-byte name field, which
    /// PHP's PharData mangles into a name Windows cannot create. This reader is
    /// what WordPress core is unpacked with instead, so it must keep the name.
    #[test]
    fn keeps_tar_names_longer_than_100_bytes() {
        let long = "wordpress/wp-includes/php-ai-client/src/Providers/Http/Contracts/\
                    WithRequestAuthenticationInterface.php";
        assert!(long.len() > 100);
        let base = std::env::temp_dir().join(format!("wppond-longtar-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let archive = base.join("wordpress.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                fs::File::create(&archive).unwrap(),
                flate2::Compression::fast(),
            );
            let mut tb = tar::Builder::new(gz);
            let body = b"<?php interface WithRequestAuthenticationInterface {}";
            let mut h = tar::Header::new_ustar();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            tb.append_data(&mut h, long, &body[..]).unwrap();
            tb.into_inner().unwrap().finish().unwrap();
        }
        let dest = base.join("site");
        extract_tar_gz(&archive, &dest, Some("wordpress/")).unwrap();
        assert!(dest
            .join("wp-includes/php-ai-client/src/Providers/Http/Contracts")
            .join("WithRequestAuthenticationInterface.php")
            .is_file());
        let _ = fs::remove_dir_all(&base);
    }
}
