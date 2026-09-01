use std::path::{Path, PathBuf};

use crate::{Tool, ToolSpec};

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

    pub fn is_installed(&self, spec: &ToolSpec) -> bool {
        self.sentinel(spec.tool, &spec.version).exists()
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
