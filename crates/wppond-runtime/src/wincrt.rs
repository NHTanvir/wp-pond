//! The Microsoft C runtimes that php.net's and MySQL's Windows builds link
//! against, deployed app-locally beside each binary.
//!
//! None of them is part of Windows. A clean Windows 10/11 has the universal
//! CRT (`api-ms-win-crt-*`, `ucrtbase.dll`) and nothing else, so without this
//! a php.exe fails to start with "VCRUNTIME140.dll was not found" on exactly
//! the machines that never installed a Visual C++ redistributable. What each
//! toolchain needs, read from the builds' import tables:
//!
//! | PHP toolchain | runtime |
//! |---|---|
//! | VC14, VC15, vs16, vs17 (7.0 – 8.x), MySQL | `vcruntime140.dll`, `vcruntime140_1.dll` (x64), `msvcp140.dll` |
//! | VC11 (5.5, 5.6) | `msvcr110.dll`, `msvcp110.dll` |
//! | VC9 (5.3, 5.4) | the `Microsoft.VC90.CRT` side-by-side assembly |
//! | VC6 (5.2) | `msvcrt.dll`, which Windows does ship |
//!
//! The release build collects them from Microsoft's redistributables into a
//! `vcruntime` directory installed beside the app (see the Windows CI job), and
//! this copies them next to each binary that needs them. App-local deployment
//! is the arrangement Microsoft documents for these files, and a DLL beside the
//! exe is the first place the loader looks, so it wins over any older copy in
//! System32 — which matters for vs17 builds, which need a 14.3x runtime.
//!
//! VC9 is different: its binaries bind `Microsoft.VC90.CRT` through an embedded
//! manifest, so the DLL alone is refused (R6034). It is shipped as a private
//! assembly, a folder of that name with its manifest, and copied both beside
//! php.exe and into `ext/`, because an extension DLL resolves its own manifest
//! relative to its own directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Directory name of the bundled runtimes, beside the running executable.
pub const CRT_DIR_NAME: &str = "vcruntime";

/// Folder name of the VC9 private assembly.
pub const VC90_ASSEMBLY: &str = "Microsoft.VC90.CRT";

/// Where the bundled runtimes are: `<dir of the running exe>/vcruntime`.
pub fn bundled_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join(CRT_DIR_NAME);
    dir.is_dir().then_some(dir)
}

/// Copy the runtimes from `source` into `bin_dir`, and the VC9 assembly into
/// `bin_dir/ext` as well when that exists. Files already present are left
/// alone, so this is cheap to call on every `ensure`.
///
/// Returns how many files were copied.
pub fn deploy_from(source: &Path, bin_dir: &Path) -> io::Result<usize> {
    let mut copied = 0;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_dll(&path) {
            copied += copy_if_missing(&path, &bin_dir.join(entry.file_name()))?;
        }
    }
    let assembly = source.join(VC90_ASSEMBLY);
    if assembly.is_dir() {
        copied += copy_dir_if_missing(&assembly, &bin_dir.join(VC90_ASSEMBLY))?;
        let ext = bin_dir.join("ext");
        if ext.is_dir() {
            copied += copy_dir_if_missing(&assembly, &ext.join(VC90_ASSEMBLY))?;
        }
    }
    Ok(copied)
}

/// Deploy the bundled runtimes beside `exe`.
///
/// A build with no `vcruntime` directory (a developer's `cargo run`, which has
/// the redistributable installed by Visual Studio) is not an error; the files
/// are a guarantee for machines that lack them, not a requirement here.
pub fn deploy_beside(exe: &Path) -> io::Result<usize> {
    match (bundled_dir(), exe.parent()) {
        (Some(src), Some(bin)) => deploy_from(&src, bin),
        _ => Ok(0),
    }
}

fn is_dll(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dll"))
}

fn copy_if_missing(from: &Path, to: &Path) -> io::Result<usize> {
    if to.exists() {
        return Ok(0);
    }
    fs::copy(from, to)?;
    Ok(1)
}

fn copy_dir_if_missing(from: &Path, to: &Path) -> io::Result<usize> {
    fs::create_dir_all(to)?;
    let mut n = 0;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.path().is_file() {
            n += copy_if_missing(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploys_runtimes_and_the_vc9_assembly_into_ext() {
        let base = std::env::temp_dir().join(format!("wppond-crt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("vcruntime");
        let asm = src.join(VC90_ASSEMBLY);
        fs::create_dir_all(&asm).unwrap();
        fs::write(src.join("vcruntime140.dll"), b"a").unwrap();
        fs::write(src.join("MSVCR110.DLL"), b"b").unwrap();
        fs::write(src.join("README.txt"), b"not a dll").unwrap();
        fs::write(asm.join("msvcr90.dll"), b"c").unwrap();
        fs::write(asm.join("Microsoft.VC90.CRT.manifest"), b"d").unwrap();

        let php = base.join("php");
        fs::create_dir_all(php.join("ext")).unwrap();
        // A runtime the archive already carries is not overwritten.
        fs::write(php.join("vcruntime140.dll"), b"shipped").unwrap();

        let n = deploy_from(&src, &php).unwrap();
        assert_eq!(n, 5);
        assert_eq!(fs::read(php.join("vcruntime140.dll")).unwrap(), b"shipped");
        assert!(php.join("MSVCR110.DLL").exists());
        assert!(!php.join("README.txt").exists());
        assert!(php.join(VC90_ASSEMBLY).join("msvcr90.dll").exists());
        assert!(php
            .join("ext")
            .join(VC90_ASSEMBLY)
            .join("Microsoft.VC90.CRT.manifest")
            .exists());

        // Idempotent.
        assert_eq!(deploy_from(&src, &php).unwrap(), 0);
        let _ = fs::remove_dir_all(&base);
    }
}
