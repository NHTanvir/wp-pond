//! Recursively zip a directory (used for site export/clone). Extraction reuses
//! [`crate::extract::extract_zip`].

use std::fs;
use std::io::{self, Seek, Write};
use std::path::Path;

use crate::RuntimeError;

/// Zip the contents of `src` (recursively) into the file `dest`.
pub fn zip_dir(src: &Path, dest: &Path) -> Result<(), RuntimeError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = fs::File::create(dest)?;
    let mut zw = zip::ZipWriter::new(file);
    let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
    add_dir(&mut zw, src, src, opts)?;
    zw.finish()
        .map_err(|e| RuntimeError::Other(e.to_string()))?;
    Ok(())
}

fn add_dir<W: Write + Seek>(
    zw: &mut zip::ZipWriter<W>,
    base: &Path,
    dir: &Path,
    opts: zip::write::SimpleFileOptions,
) -> Result<(), RuntimeError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(base)
            .map_err(|e| RuntimeError::Other(e.to_string()))?
            .to_string_lossy()
            .replace('\\', "/");
        if path.is_dir() {
            zw.add_directory(format!("{rel}/"), opts)
                .map_err(|e| RuntimeError::Other(e.to_string()))?;
            add_dir(zw, base, &path, opts)?;
        } else {
            zw.start_file(rel, opts)
                .map_err(|e| RuntimeError::Other(e.to_string()))?;
            let mut f = fs::File::open(&path)?;
            io::copy(&mut f, zw)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_dir_then_extract_roundtrips() {
        let base = std::env::temp_dir().join(format!("wppond-arc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("site");
        fs::create_dir_all(src.join("app/wp-content")).unwrap();
        fs::write(src.join("app/index.php"), b"<?php echo 1;").unwrap();
        fs::write(src.join("app/wp-content/x.txt"), b"hello").unwrap();

        let zip = base.join("export.zip");
        zip_dir(&src, &zip).unwrap();
        assert!(zip.exists());

        let out = base.join("restored");
        crate::extract::extract_zip(&zip, &out, None).unwrap();
        assert_eq!(
            fs::read(out.join("app/index.php")).unwrap(),
            b"<?php echo 1;"
        );
        assert_eq!(
            fs::read(out.join("app/wp-content/x.txt")).unwrap(),
            b"hello"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
