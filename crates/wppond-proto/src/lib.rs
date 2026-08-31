//! The wire contract between the unprivileged app and the elevated
//! `wppond-helper`. Single-sourced here so both sides agree. See the plan, §7.

use serde::{Deserialize, Serialize};

/// Markers that bound the block WP Pond manages in the system hosts file.
/// Only lines between these are ever touched.
pub const HOSTS_BLOCK_BEGIN: &str = "# BEGIN wppond managed block";
pub const HOSTS_BLOCK_END: &str = "# END wppond managed block";

/// A request for exactly one enumerated privileged action. The helper accepts
/// nothing outside this set (no arbitrary shell, no arbitrary paths).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum HelperRequest {
    AddHostsEntry {
        site_id: String,
        hostnames: Vec<String>,
        ip: String,
    },
    RemoveHostsEntry {
        site_id: String,
    },
    InstallCa {
        cert_path: String,
        friendly_name: String,
    },
    UninstallCa {
        thumbprint: String,
    },
    /// Let the bundled web server bind the privileged ports (80/443) while the
    /// app itself keeps running unprivileged. On Linux this grants
    /// `CAP_NET_BIND_SERVICE` on the binary; Windows needs nothing.
    AllowPortBind {
        exe: String,
    },
}

/// The helper's structured result, also emitted as JSON to stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HelperResponse {
    Ok {
        action: String,
        changed: bool,
        detail: serde_json::Value,
    },
    Error {
        action: String,
        code: HelperErrorCode,
        message: String,
    },
}

/// Stable error codes; also mapped to process exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperErrorCode {
    InvalidArgument,
    NotElevated,
    HostsIo,
    CertutilFailed,
    PortBindFailed,
    Unsupported,
}

impl HelperErrorCode {
    pub fn exit_code(self) -> i32 {
        match self {
            HelperErrorCode::InvalidArgument => 2,
            HelperErrorCode::NotElevated => 3,
            HelperErrorCode::HostsIo => 4,
            HelperErrorCode::CertutilFailed => 5,
            HelperErrorCode::Unsupported => 6,
            HelperErrorCode::PortBindFailed => 7,
        }
    }
}
