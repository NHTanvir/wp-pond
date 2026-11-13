//! Reaching the privileged helper: finding the binary, and getting it run with
//! the privileges its actions need.
//!
//! On Windows a plain spawn does not elevate: `CreateProcess` refuses an image
//! carrying a `requireAdministrator` manifest with ERROR_ELEVATION_REQUIRED and
//! shows no prompt at all, so the launch goes through `ShellExecuteExW` with the
//! `runas` verb, which is the one call that asks for consent. Nothing on Unix
//! raises a prompt for us either — a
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
    /// The process is already root, or already holds an elevated Windows token:
    /// the helper can simply be spawned.
    Direct,
    /// Windows, not yet elevated: `ShellExecuteExW` with the `runas` verb. It
    /// is the only launch that raises the UAC consent prompt, and it cannot
    /// redirect stdout, so the reply comes back through a response file.
    RunAs,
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
    if win::is_elevated() {
        Elevator::Direct
    } else {
        Elevator::RunAs
    }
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
        #[cfg(windows)]
        Elevator::RunAs => return win::run_elevated(&exe, args, &manual).await,
        #[cfg(not(windows))]
        Elevator::RunAs => unreachable!("RunAs is only ever detected on Windows"),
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

/// Quote one argument so `CommandLineToArgvW` parses it back unchanged.
///
/// `ShellExecuteExW` takes the arguments as one string, not a vector, so the
/// quoting the process spawner normally does has to happen here — a site
/// directory with a space in it would otherwise arrive as two arguments.
#[cfg_attr(not(windows), allow(dead_code))]
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut pending_backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => {
                pending_backslashes += 1;
                out.push('\\');
            }
            '"' => {
                // A quote needs 2n+1 backslashes before it: the n already
                // emitted are doubled, and one more escapes the quote itself.
                for _ in 0..=pending_backslashes {
                    out.push('\\');
                }
                out.push('"');
                pending_backslashes = 0;
            }
            _ => {
                pending_backslashes = 0;
                out.push(c);
            }
        }
    }
    // Trailing backslashes would escape the closing quote, so double them.
    for _ in 0..pending_backslashes {
        out.push('\\');
    }
    out.push('"');
    out
}

/// The Windows elevation path.
#[cfg(windows)]
mod win {
    use std::path::Path;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcessToken, WaitForSingleObject,
    };
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use wppond_proto::HelperResponse;

    use super::{fail, quote_win_arg, ElevateError};

    /// How long to wait for the elevated helper. The actions are a hosts-file
    /// rewrite or a trust-store call, all of them quick; the long pole is the
    /// user answering the prompt, which Windows itself gives up on.
    const WAIT_MS: u32 = 180_000;

    /// Whether this process already holds an elevated token.
    ///
    /// Without this an already-elevated app would prompt again for every
    /// action, and `Elevator::Direct` would be chosen on a medium-integrity
    /// process where a plain spawn cannot work.
    pub fn is_elevated() -> bool {
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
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
        }
    }

    /// Launch the helper elevated, wait for it, and read its reply.
    pub async fn run_elevated(
        exe: &Path,
        args: &[String],
        manual: &str,
    ) -> Result<HelperResponse, ElevateError> {
        let failed = |m: String| fail(m, Some(manual.to_string()));
        // A directory created fresh for this one call: the elevated helper
        // writes its reply where no other process on the machine can have
        // pre-created or swapped the path, which a fixed name in %TEMP% could
        // not promise.
        let dir = std::env::temp_dir().join(format!(
            "wppond-helper-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir(&dir)
            .map_err(|e| failed(format!("could not prepare a response file: {e}")))?;
        let out = dir.join("response.json");

        let mut argv = args.to_vec();
        // The helper already takes `--out` for exactly this: the runas verb
        // cannot redirect stdout, so the JSON cannot come back on a pipe.
        argv.push("--out".into());
        argv.push(out.display().to_string());
        let params = argv
            .iter()
            .map(|a| quote_win_arg(a))
            .collect::<Vec<_>>()
            .join(" ");

        let program = exe.to_path_buf();
        let launched =
            tokio::task::spawn_blocking(move || shell_execute_runas(&program, &params)).await;

        let result = match launched {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) if e.code() == ERROR_CANCELLED.to_hresult() => {
                Err(failed("the administrator prompt was dismissed".into()))
            }
            Ok(Err(e)) => Err(failed(format!(
                "could not launch the helper with administrator rights: {e}"
            ))),
            Err(e) => Err(failed(format!("the elevation task did not finish: {e}"))),
        };

        let reply = std::fs::read_to_string(&out).ok();
        // Both the file and its directory go, however this turned out: a
        // response left behind would accumulate under %TEMP% for every action.
        let _ = std::fs::remove_dir_all(&dir);
        result?;

        let parsed = reply.as_deref().and_then(|t| {
            t.lines()
                .rev()
                .find(|l| l.trim_start().starts_with('{'))
                .and_then(|l| serde_json::from_str::<HelperResponse>(l).ok())
        });
        parsed.ok_or_else(|| {
            failed("the helper ran with administrator rights but wrote no usable response".into())
        })
    }

    /// Blocking: launch `exe` with the `runas` verb and wait for it to exit.
    fn shell_execute_runas(exe: &Path, params: &str) -> Result<(), windows::core::Error> {
        let file = HSTRING::from(exe.as_os_str());
        let verb = HSTRING::from("runas");
        let params = HSTRING::from(params);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            // NOCLOSEPROCESS is what makes `hProcess` usable: without a handle
            // to wait on, the response file would be read before the helper has
            // written it. NOASYNC keeps the shell from returning early.
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            // The helper is a console program; hiding its window keeps a black
            // box from flashing up behind the consent prompt.
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        unsafe {
            ShellExecuteExW(&mut info)?;
            // The handle is copied out before anything is done with it:
            // `SHELLEXECUTEINFOW` is `packed(1)` on 32-bit Windows, where a
            // reference to one of its fields does not compile at all.
            let process = info.hProcess;
            if !process.is_invalid() {
                let waited = WaitForSingleObject(process, WAIT_MS);
                let _ = CloseHandle(process);
                if waited != WAIT_OBJECT_0 {
                    return Err(windows::core::Error::from(
                        windows::Win32::Foundation::ERROR_TIMEOUT,
                    ));
                }
            }
        }
        Ok(())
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
    fn arguments_survive_shell_execute_quoting() {
        // ShellExecuteExW takes one string, so a path with a space has to come
        // out of CommandLineToArgvW as one argument again.
        assert_eq!(quote_win_arg("add-hosts-entry"), "add-hosts-entry");
        assert_eq!(
            quote_win_arg(r"C:\Program Files\WP Pond\ca.crt"),
            "\"C:\\Program Files\\WP Pond\\ca.crt\""
        );
        // A trailing backslash must not escape the closing quote.
        assert_eq!(
            quote_win_arg(r"C:\dir with space\"),
            r#""C:\dir with space\\""#
        );
        // A quote inside needs 2n+1 backslashes before it.
        assert_eq!(quote_win_arg(r#"a "b" c"#), r#""a \"b\" c""#);
        assert_eq!(quote_win_arg(""), "\"\"");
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
