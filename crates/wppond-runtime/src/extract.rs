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
        if comp == ".." || comp.contains(':') {
            return None; // path traversal / absolute / NTFS ADS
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

/// Extract a `.tar.gz` into `dest`, applying `strip_prefix` and rejecting unsafe paths.
pub fn extract_tar_gz(
    archive: &Path,
    dest: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), RuntimeError> {
    let file = fs::File::open(archive)?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut ar = tar::Archive::new(gz);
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
