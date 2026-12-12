use std::path::{Path, PathBuf};

use crate::{verify, ArchiveKind, Tool, ToolSpec};

/// Maps tools/versions to their on-disk cache location under `<data>/runtimes`.
pub struct Resolver {
    runtimes: PathBuf,
}

impl Resolver {
    pub fn new(runtimes_root: PathBuf) -> Self {
        Self {
            runtimes: runtimes_root,
        }
    }

    pub fn runtimes_dir(&self) -> &Path {
        &self.runtimes
    }

    pub fn install_dir(&self, tool: Tool, ver: &str) -> PathBuf {
        self.runtimes.join(tool_dir(tool)).join(ver)
    }

    pub fn exe_path(&self, spec: &ToolSpec) -> PathBuf {
        self.install_dir(spec.tool, &spec.version)
            .join(&spec.exe_rel)
    }

    /// `.complete` sentinel written after a successful, fully-verified install.
    pub fn sentinel(&self, tool: Tool, ver: &str) -> PathBuf {
        self.install_dir(tool, ver).join(".complete")
    }

    /// Whether this exact spec is in the cache.
    ///
    /// A single-file tool with a pinned checksum is compared against it, since
    /// the file on disk *is* the download: a cache filled from a URL that moved
    /// holds another release under this version's name, and its sentinel says
    /// nothing about that. Extracted archives have no such file to compare.
    pub fn is_installed(&self, spec: &ToolSpec) -> bool {
        if !self.sentinel(spec.tool, &spec.version).exists() {
            return false;
        }
        let single_file = matches!(
            spec.kind,
            ArchiveKind::RawExe | ArchiveKind::RawPhar | ArchiveKind::RawPhp
        );
        if !single_file || spec.sha256.is_empty() {
            return true;
        }
        verify::sha256_file(&self.exe_path(spec))
            .is_ok_and(|got| got.eq_ignore_ascii_case(&spec.sha256))
    }
}

pub fn tool_dir(tool: Tool) -> &'static str {
    match tool {
        Tool::Php => "php",
        Tool::MariaDb => "mariadb",
        Tool::MySql => "mysql",
        Tool::Nginx => "nginx",
        Tool::Apache => "apache",
        Tool::WpCli => "wp-cli",
        Tool::Mailpit => "mailpit",
        Tool::Adminer => "adminer",
    }
}
