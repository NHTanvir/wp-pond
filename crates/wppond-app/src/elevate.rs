//! Reaching the privileged helper: finding the binary, and getting it run with
//! the privileges its actions need.
//!
//! On Windows the helper carries a `requireAdministrator` manifest, so simply
//! launching it raises the UAC prompt. Nothing on Unix does that for us — a
//! plain spawn runs as the user and every write to `/etc/hosts` fails with
//! EACCES — so the launch goes through `pkexec` (which prompts through the
//! desktop's polkit agent) or passwordless `sudo`, and when neither exists the
//! error carries the exact command the user can run by hand.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use wppond_proto::HelperResponse;

/// A privileged action that could not be performed, with the manual fallback.
#[derive(Debug, Clone)]
pub struct ElevateError {
    pub message: String,
    /// The command the user can run in a terminal to do it themselves.
    pub manual: Option<String>,
}

impl std::fmt::Display for ElevateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.manual {
            Some(cmd) => write!(f, "{} — run this once: {cmd}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

fn fail(message: impl Into<String>, manual: Option<String>) -> ElevateError {
    ElevateError {
        message: message.into(),
        manual,
    }
}

/// How privileged actions are raised on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevator {
    /// The process is already root (or Windows, where the helper's manifest
    /// raises the UAC prompt on launch).
    Direct,
    /// polkit's `pkexec`, which prompts through the desktop's auth agent.
    PkExec,
    /// `sudo`, usable only when it needs no password (no TTY exists here).
    SudoNoPassword,
    /// Nothing available: the user has to run the command themselves.
    Manual,
}

/// Which launcher will be used, resolved once per process.
pub fn elevator() -> Elevator {
    static CACHE: OnceLock<Elevator> = OnceLock::new();
    *CACHE.get_or_init(detect_elevator)
}

#[cfg(windows)]
fn detect_elevator() -> Elevator {
    Elevator::Direct
}

#[cfg(unix)]
fn detect_elevator() -> Elevator {
    if unsafe { libc::geteuid() } == 0 {
        return Elevator::Direct;
    }
    if find_in_path("pkexec").is_some() {
        return Elevator::PkExec;
    }
    // `sudo -n` fails immediately rather than waiting on a password prompt that
    // nothing can answer from inside a GUI process.
    let passwordless = std::process::Command::new("sudo")
        .args(["-n", "true"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if passwordless {
        Elevator::SudoNoPassword
    } else {
        Elevator::Manual
    }
}

/// Locate the `wppond-helper` binary.
///
/// It normally ships beside the app, but a `cargo install`-style layout, a
/// packaged `libexec` directory and a plain `PATH` install are all common enough
/// to be worth looking in — a helper the app cannot find is indistinguishable
/// from a helper that refuses to work.
pub fn helper_exe() -> Result<PathBuf, ElevateError> {
    let name = wppond_services::exe_name("wppond-helper");
    let mut tried: Vec<PathBuf> = Vec::new();

    if let Some(p) = std::env::var_os("WPPOND_HELPER").map(PathBuf::from) {
        if p.is_file() {
            return Ok(p);
        }
        tried.push(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [
                dir.join(&name),
                dir.join("libexec").join(&name),
                // Packaged layout: <prefix>/bin/wppond-app + <prefix>/libexec/wppond-helper.
                dir.join("..").join("libexec").join(&name),
            ] {
                if cand.is_file() {
                    return Ok(cand);
                }
                tried.push(cand);
            }
        }
    }
    if let Some(p) = find_in_path(&name) {
        return Ok(p);
    }

    Err(fail(
        format!(
            "the privileged helper ({name}) is not installed; looked in {}",
            tried
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        None,
    ))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// The command a user can paste into a terminal to perform `args` themselves.
pub fn manual_command(exe: &Path, args: &[String]) -> String {
    let quoted = |s: &str| {
        if s.contains(' ') {
            format!("'{s}'")
        } else {
            s.to_string()
        }
    };
    let sudo = if cfg!(windows) { "" } else { "sudo " };
    format!(
        "{sudo}{} {}",
        quoted(&exe.display().to_string()),
        args.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(" ")
    )
}

/// Run one enumerated helper action, elevating as needed, and return its
/// structured response.
pub async fn run(args: &[String]) -> Result<HelperResponse, ElevateError> {
    let exe = helper_exe()?;
    let manual = manual_command(&exe, args);

    let (program, argv): (PathBuf, Vec<String>) = match elevator() {
        Elevator::Direct => (exe.clone(), args.to_vec()),
        Elevator::PkExec => {
            let mut v = vec![exe.display().to_string()];
            v.extend(args.iter().cloned());
            (PathBuf::from("pkexec"), v)
        }
        Elevator::SudoNoPassword => {
            let mut v = vec!["-n".to_string(), exe.display().to_string()];
            v.extend(args.iter().cloned());
            (PathBuf::from("sudo"), v)
        }
        Elevator::Manual => {
            return Err(fail(
                "this change needs administrator rights, and neither pkexec nor \
                 passwordless sudo is available",
                Some(manual),
            ))
        }
    };

    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&argv);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd.output().await.map_err(|e| {
        fail(
            format!("could not launch {}: {e}", program.display()),
            Some(manual.clone()),
        )
    })?;

    // pkexec's own failures are reported through its exit status, before the
    // helper ever runs, so they have to be told apart from the helper's own.
    if elevator() == Elevator::PkExec {
        match out.status.code() {
            Some(126) => return Err(fail("the administrator prompt was dismissed", Some(manual))),
            Some(127) => {
                return Err(fail(
                    "not authorized to elevate (polkit refused)",
                    Some(manual),
                ))
            }
            _ => {}
        }
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    // The helper prints exactly one JSON object; take the last non-empty line so
    // a launcher's own chatter cannot break parsing.
    let json = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'));
    match json.and_then(|l| serde_json::from_str::<HelperResponse>(l).ok()) {
        Some(resp) => Ok(resp),
        None => Err(fail(
            format!(
                "helper produced no usable response (exit {:?}): {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            Some(manual),
        )),
    }
}

/// Run an action and reduce it to `Ok(changed)` / `Err(reason)`.
pub async fn run_ok(args: &[String]) -> Result<bool, ElevateError> {
    match run(args).await? {
        HelperResponse::Ok { changed, .. } => Ok(changed),
        HelperResponse::Error { code, message, .. } => {
            let exe = helper_exe().map(|e| manual_command(&e, args)).ok();
            Err(fail(format!("{code:?}: {message}"), exe))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_command_is_copy_pasteable() {
        let cmd = manual_command(
            Path::new("/opt/wp pond/wppond-helper"),
            &[
                "add-hosts-entry".into(),
                "--hostname".into(),
                "a.local".into(),
            ],
        );
        assert!(cmd.contains("'/opt/wp pond/wppond-helper'"));
        assert!(cmd.ends_with("add-hosts-entry --hostname a.local"));
        if !cfg!(windows) {
            assert!(cmd.starts_with("sudo "));
        }
    }

    #[test]
    fn an_explicit_helper_path_wins_and_a_bad_one_is_skipped() {
        let dir = std::env::temp_dir().join(format!("wppond-helper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(wppond_services::exe_name("wppond-helper"));
        std::fs::write(&exe, b"#!/bin/true\n").unwrap();

        std::env::set_var("WPPOND_HELPER", &exe);
        assert_eq!(helper_exe().expect("override honored"), exe);

        // A path that does not exist must not be returned: the search falls
        // through to the install locations instead of handing back a dead path.
        std::env::set_var("WPPOND_HELPER", dir.join("absent"));
        let found = helper_exe();
        assert!(
            found.as_ref().map(|p| p.is_file()).unwrap_or(true),
            "a returned helper path must exist: {found:?}"
        );
        assert_ne!(found.ok(), Some(dir.join("absent")));

        std::env::remove_var("WPPOND_HELPER");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
