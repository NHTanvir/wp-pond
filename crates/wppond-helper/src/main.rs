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
    /// Let a bundled web server bind ports 80/443 without running as root.
    AllowPortBind {
        #[arg(long)]
        exe: PathBuf,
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
        // Both of these pass on the *validated* path, not the caller's
        // argument: resolving the name a second time inside the privileged
        // operation reopens a window a symlink can be repointed in.
        Action::InstallCa {
            cert_path,
            friendly_name,
        } => match validate::validate_cert_file(&cert_path) {
            Ok(checked) => ca_install(&checked, &friendly_name),
            Err(m) => invalid("install-ca", m),
        },
        Action::UninstallCa { thumbprint } => match validate::validate_thumbprint(&thumbprint) {
            Ok(tp) => ca_uninstall(&tp),
            Err(m) => invalid("uninstall-ca", m),
        },
        Action::AllowPortBind { exe } => match validate::validate_server_exe(&exe) {
            Ok(checked) => allow_port_bind(&checked),
            Err(m) => invalid("allow-port-bind", m),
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

/// On Windows, ask the process token rather than trusting the launch.
///
/// The `requireAdministrator` manifest is embedded in release builds only, and
/// a manifest is in any case a request to the launcher, not a guarantee: a
/// debug build, or a build launched with anything other than the `runas` verb,
/// runs at medium integrity. Without this check such a helper half-works — it
/// reports success for a hosts rewrite that silently failed with EACCES.
#[cfg(windows)]
fn assert_elevated() -> Result<(), HelperErrorCode> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let elevated = unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return Err(HelperErrorCode::NotElevated);
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let queried = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        queried && elevation.TokenIsElevated != 0
    };
    if elevated {
        Ok(())
    } else {
        Err(HelperErrorCode::NotElevated)
    }
}

/// On Unix there is no launch-time manifest to force elevation, so the check is
/// made here: without it a `/etc/hosts` write fails deep inside with a bare
/// EACCES that tells the caller nothing about what to do.
#[cfg(unix)]
fn assert_elevated() -> Result<(), HelperErrorCode> {
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err(HelperErrorCode::NotElevated)
    }
}

/// Grant the bundled web server the right to bind ports below 1024.
///
/// The alternative — running the front proxy as root — would leave a root
/// process writing logs into the user's data directory. A file capability keeps
/// the whole stack unprivileged and survives restarts, so this is asked for once
/// per bundled nginx rather than at every launch.
#[cfg(target_os = "linux")]
fn allow_port_bind(exe: &std::path::Path) -> HelperResponse {
    let target = format!("cap_net_bind_service=+ep {}", exe.display());
    match std::process::Command::new("setcap")
        .arg("cap_net_bind_service=+ep")
        .arg(exe)
        .output()
    {
        Ok(o) if o.status.success() => HelperResponse::Ok {
            action: "allow-port-bind".into(),
            changed: true,
            detail: serde_json::json!({ "granted": target }),
        },
        Ok(o) => HelperResponse::Error {
            action: "allow-port-bind".into(),
            code: HelperErrorCode::PortBindFailed,
            message: format!(
                "setcap failed: {}{}",
                String::from_utf8_lossy(&o.stdout).trim(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        },
        Err(e) => HelperResponse::Error {
            action: "allow-port-bind".into(),
            code: HelperErrorCode::PortBindFailed,
            message: format!("setcap could not be run ({e}); install libcap2-bin"),
        },
    }
}

/// Windows places no restriction on binding ports below 1024, so there is
/// nothing to grant.
#[cfg(windows)]
fn allow_port_bind(_exe: &std::path::Path) -> HelperResponse {
    HelperResponse::Ok {
        action: "allow-port-bind".into(),
        changed: false,
        detail: serde_json::json!({ "granted": "not required on windows" }),
    }
}

/// macOS has no file capabilities: only root may bind below 1024, so the front
/// proxy cannot be granted the ports without running elevated.
#[cfg(target_os = "macos")]
fn allow_port_bind(_exe: &std::path::Path) -> HelperResponse {
    HelperResponse::Error {
        action: "allow-port-bind".into(),
        code: HelperErrorCode::Unsupported,
        message: "macOS has no per-binary port capability".into(),
    }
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
