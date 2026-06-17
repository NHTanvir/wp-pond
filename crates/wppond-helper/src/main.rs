//! wppond-helper — the WP Pond privileged helper.
//!
//! Performs ONLY a closed set of enumerated actions (hosts-file edits and CA
//! trust). No shell passthrough, no arbitrary paths. It is the single point of
//! UAC elevation; the GUI never runs elevated. See the plan, §7.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use wppond_proto::{HelperErrorCode, HelperResponse};

mod hosts;

#[derive(Parser)]
#[command(name = "wppond-helper", version, about = "WP Pond privileged helper — enumerated actions only")]
struct Cli {
    #[command(subcommand)]
    action: Action,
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
    let cli = Cli::parse();
    let resp = dispatch(cli.action);
    println!("{}", serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into()));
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
        Action::AddHostsEntry { site_id, hostnames, ip } => hosts::add(&site_id, &hostnames, &ip),
        Action::RemoveHostsEntry { site_id } => hosts::remove(&site_id),
        Action::InstallCa { cert_path, friendly_name } => ca_install(&cert_path, &friendly_name),
        Action::UninstallCa { thumbprint } => ca_uninstall(&thumbprint),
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
    run_certutil(&["-addstore", "-f", "ROOT", &cert_path.to_string_lossy()], "install-ca")
}

#[cfg(windows)]
fn ca_uninstall(thumbprint: &str) -> HelperResponse {
    run_certutil(&["-delstore", "ROOT", thumbprint], "uninstall-ca")
}

#[cfg(windows)]
fn run_certutil(args: &[&str], action: &str) -> HelperResponse {
    match std::process::Command::new("certutil").args(args).output() {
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

#[cfg(not(windows))]
fn ca_install(_cert_path: &std::path::Path, _friendly: &str) -> HelperResponse {
    HelperResponse::Error {
        action: "install-ca".into(),
        code: HelperErrorCode::Unsupported,
        message: "CA install is Windows-only in the MVP".into(),
    }
}

#[cfg(not(windows))]
fn ca_uninstall(_thumbprint: &str) -> HelperResponse {
    HelperResponse::Error {
        action: "uninstall-ca".into(),
        code: HelperErrorCode::Unsupported,
        message: "CA uninstall is Windows-only in the MVP".into(),
    }
}
