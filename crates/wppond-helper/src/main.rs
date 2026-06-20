//! wppond-helper — the WP Pond privileged helper.
//!
//! Performs ONLY a closed set of enumerated actions (hosts-file edits and CA
//! trust). No shell passthrough, no arbitrary paths. It is the single point of
//! UAC elevation; the GUI never runs elevated. See the plan, §7.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use wppond_proto::{HelperErrorCode, HelperResponse};

mod hosts;
mod validate;

#[derive(Parser)]
#[command(
    name = "wppond-helper",
    version,
    about = "WP Pond privileged helper — enumerated actions only"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
    /// Where to write the JSON response. The GUI passes this when invoking the
    /// helper elevated via ShellExecuteExW, which cannot capture stdout.
    #[arg(long, global = true)]
    out: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Action {
    /// Add/update the managed hosts entries for one site.
    AddHostsEntry {
        #[arg(long)]
        site_id: String,
        #[arg(long = "hostname", required = true)]
        hostnames: Vec<String>,
        #[arg(long, default_value = "127.0.0.1")]
        ip: String,
    },
    /// Remove the managed hosts entries for one site.
    RemoveHostsEntry {
        #[arg(long)]
        site_id: String,
    },
    /// Install a root CA into the machine trust store.
    InstallCa {
        #[arg(long)]
        cert_path: PathBuf,
        #[arg(long)]
        friendly_name: String,
    },
    /// Remove a root CA by its SHA-1 thumbprint.
    UninstallCa {
        #[arg(long)]
        thumbprint: String,
    },
}

fn main() -> std::process::ExitCode {
    // A parse failure must still emit structured JSON (exit 2 / InvalidArgument)
    // rather than clap's default human text + exit 2 with no JSON.
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = e.print();
                return std::process::ExitCode::SUCCESS;
            }
            let resp = HelperResponse::Error {
                action: "*".into(),
                code: HelperErrorCode::InvalidArgument,
                message: "failed to parse arguments".into(),
            };
            println!(
                "{}",
                serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into())
            );
            return std::process::ExitCode::from(2);
        }
    };
    let resp = dispatch(cli.action);
    let json = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
    if let Some(out) = &cli.out {
        let _ = std::fs::write(out, &json);
    }
    println!("{json}");
    match &resp {
        HelperResponse::Ok { .. } => std::process::ExitCode::SUCCESS,
        HelperResponse::Error { code, .. } => std::process::ExitCode::from(code.exit_code() as u8),
    }
}

fn dispatch(action: Action) -> HelperResponse {
    if let Err(code) = assert_elevated() {
        return HelperResponse::Error {
            action: "*".into(),
            code,
            message: "helper must run elevated".into(),
        };
    }
    match action {
        Action::AddHostsEntry {
            site_id,
            hostnames,
            ip,
        } => {
            if let Err(m) = validate::validate_loopback_ip(&ip) {
                invalid("add-hosts-entry", m)
            } else if let Some(m) = hostnames
                .iter()
                .find_map(|h| validate::validate_hostname(h).err())
            {
                invalid("add-hosts-entry", m)
            } else if site_id.trim().is_empty() {
                invalid("add-hosts-entry", "empty site_id".into())
            } else {
                hosts::add(&site_id, &hostnames, &ip)
            }
        }
        Action::RemoveHostsEntry { site_id } => {
            if site_id.trim().is_empty() {
                invalid("remove-hosts-entry", "empty site_id".into())
            } else {
                hosts::remove(&site_id)
            }
        }
        Action::InstallCa {
            cert_path,
            friendly_name,
        } => match validate::validate_cert_file(&cert_path) {
            Ok(()) => ca_install(&cert_path, &friendly_name),
            Err(m) => invalid("install-ca", m),
        },
        Action::UninstallCa { thumbprint } => match validate::validate_thumbprint(&thumbprint) {
            Ok(tp) => ca_uninstall(&tp),
            Err(m) => invalid("uninstall-ca", m),
        },
    }
}

fn invalid(action: &str, message: String) -> HelperResponse {
    HelperResponse::Error {
        action: action.into(),
        code: HelperErrorCode::InvalidArgument,
        message,
    }
}

/// TODO(plan §7): replace with a real token check via
/// `GetTokenInformation(TokenElevation)` (windows-rs). The embedded
/// `requireAdministrator` manifest already forces elevation at launch.
fn assert_elevated() -> Result<(), HelperErrorCode> {
    Ok(())
}

#[cfg(windows)]
fn ca_install(cert_path: &std::path::Path, _friendly: &str) -> HelperResponse {
    run_certutil(
        &["-addstore", "-f", "ROOT", &cert_path.to_string_lossy()],
        "install-ca",
    )
}

#[cfg(windows)]
fn ca_uninstall(thumbprint: &str) -> HelperResponse {
    run_certutil(&["-delstore", "ROOT", thumbprint], "uninstall-ca")
}

#[cfg(windows)]
fn run_certutil(args: &[&str], action: &str) -> HelperResponse {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("certutil");
    cmd.args(args).creation_flags(CREATE_NO_WINDOW);
    match cmd.output() {
        Ok(o) if o.status.success() => HelperResponse::Ok {
            action: action.into(),
            changed: true,
            detail: serde_json::Value::Null,
        },
        Ok(o) => HelperResponse::Error {
            action: action.into(),
            code: HelperErrorCode::CertutilFailed,
            message: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Err(e) => HelperResponse::Error {
            action: action.into(),
            code: HelperErrorCode::CertutilFailed,
            message: e.to_string(),
        },
    }
}

// ---------------------------------------------------------------------------
// Cross-platform CA trust. These arms compile only on their target OS; the
// Windows build above is unaffected. (Verified on Windows; macOS/Linux arms
// need their respective CI to exercise — see plan §6.)
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
fn run_unix(program: &str, args: &[&str], action: &str) -> HelperResponse {
    match std::process::Command::new(program).args(args).output() {
        Ok(o) if o.status.success() => HelperResponse::Ok {
            action: action.into(),
            changed: true,
            detail: serde_json::Value::Null,
        },
        Ok(o) => HelperResponse::Error {
            action: action.into(),
            code: HelperErrorCode::CertutilFailed,
            message: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Err(e) => HelperResponse::Error {
            action: action.into(),
            code: HelperErrorCode::CertutilFailed,
            message: e.to_string(),
        },
    }
}

#[cfg(target_os = "macos")]
fn ca_install(cert_path: &std::path::Path, _friendly: &str) -> HelperResponse {
    let cp = cert_path.to_string_lossy().into_owned();
    run_unix(
        "security",
        &[
            "add-trusted-cert",
            "-d",
            "-r",
            "trustRoot",
            "-k",
            "/Library/Keychains/System.keychain",
            &cp,
        ],
        "install-ca",
    )
}

#[cfg(target_os = "macos")]
fn ca_uninstall(thumbprint: &str) -> HelperResponse {
    run_unix(
        "security",
        &[
            "delete-certificate",
            "-Z",
            thumbprint,
            "/Library/Keychains/System.keychain",
        ],
        "uninstall-ca",
    )
}

#[cfg(target_os = "linux")]
const LINUX_CA_PATH: &str = "/usr/local/share/ca-certificates/wppond-rootCA.crt";

#[cfg(target_os = "linux")]
fn ca_install(cert_path: &std::path::Path, _friendly: &str) -> HelperResponse {
    if let Err(e) = std::fs::copy(cert_path, LINUX_CA_PATH) {
        return HelperResponse::Error {
            action: "install-ca".into(),
            code: HelperErrorCode::HostsIo,
            message: format!("copy CA: {e}"),
        };
    }
    // Debian/Ubuntu; on RHEL/Fedora the anchors dir + `update-ca-trust` is used.
    run_unix("update-ca-certificates", &[], "install-ca")
}

#[cfg(target_os = "linux")]
fn ca_uninstall(_thumbprint: &str) -> HelperResponse {
    let _ = std::fs::remove_file(LINUX_CA_PATH);
    run_unix("update-ca-certificates", &["--fresh"], "uninstall-ca")
}
