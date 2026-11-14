//! One owner of the data directory at a time.
//!
//! Two processes managing the same sites is not a race to be tuned but a
//! contradiction: both drive the front proxy on ports 80/443 and both supervise
//! the same services, so the second to start takes the ports from the first and
//! the first goes on believing it owns them. A CLI command run while the window
//! was open was seen doing exactly that.
//!
//! The lock is a pid file created exclusively. That is deliberately not a
//! `flock`: this crate needs no new dependency for it, the same code works on
//! Windows, and a lock left behind by a killed process is detectable.
//!
//! Detectable, but not from the pid alone. The file survives a reboot, after
//! which its pid belongs to whatever the system handed it next, so it records
//! the owner's start time as well — a value that cannot survive the pid being
//! reused — and the program behind it, so the refusal can name what is
//! supposedly holding the directory.

use std::path::{Path, PathBuf};

use wppond_core::Paths;

/// Held for as long as this process is the owner.
#[derive(Debug)]
pub struct InstanceLock {
    path: PathBuf,
    pid: u32,
}

/// Why the lock could not be taken.
#[derive(Debug)]
pub enum LockError {
    /// Another live process owns the data directory.
    Held {
        pid: u32,
        /// What that pid is running, when the OS will say. Named in the
        /// message so a real second instance can be told from a pid that was
        /// recycled — the old wording asserted "WP Pond is already running"
        /// about whatever process happened to hold the number.
        program: Option<String>,
    },
    Io(std::io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held { pid, program } => match program {
                Some(p) => write!(
                    f,
                    "WP Pond is already running (pid {pid}, {p}) and owns the sites. \
                     Close it and try again."
                ),
                None => write!(
                    f,
                    "WP Pond is already running (pid {pid}) and owns the sites. \
                     Close it and try again."
                ),
            },
            LockError::Io(e) => write!(f, "could not take the instance lock: {e}"),
        }
    }
}

impl std::error::Error for LockError {}

fn lock_path(paths: &Paths) -> PathBuf {
    paths.data_dir().join("run").join("wppond.lock")
}

impl InstanceLock {
    /// Take ownership of the data directory, or report who has it.
    pub fn acquire(paths: &Paths) -> Result<Self, LockError> {
        let path = lock_path(paths);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(LockError::Io)?;
        }
        let pid = std::process::id();
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write as _;
                    file.write_all(lock_record(pid).as_bytes())
                        .map_err(LockError::Io)?;
                    return Ok(Self { path, pid });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    match holder_at(&path) {
                        // A live owner: nothing to do but say so.
                        Some(other) => {
                            return Err(LockError::Held {
                                pid: other,
                                program: wppond_supervisor::pid_exe(other)
                                    .map(|p| p.display().to_string()),
                            })
                        }
                        // Stale — the owner was killed before it could clean up.
                        None if attempt == 0 => {
                            let _ = std::fs::remove_file(&path);
                        }
                        None => return Err(LockError::Io(e)),
                    }
                }
                Err(e) => return Err(LockError::Io(e)),
            }
        }
        Err(LockError::Io(std::io::Error::other(
            "the instance lock changed hands while being taken",
        )))
    }

    /// Who owns the data directory, if anyone.
    pub fn holder(paths: &Paths) -> Option<u32> {
        holder_at(&lock_path(paths))
    }
}

/// What a lock file holds: the pid, the owner's start time, and its program.
fn lock_record(pid: u32) -> String {
    let token = wppond_supervisor::pid_start_token(pid)
        .map(|t| t.to_string())
        .unwrap_or_default();
    let program = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    format!("{pid}\n{token}\n{program}\n")
}

/// The pid in a lock file, if it still names the process that took the lock.
///
/// `pid_alive` on its own was not enough. After an unclean exit — power loss,
/// the OOM killer, "End task" — the file survived naming pid 5231, and on the
/// next boot some unrelated process was given that number. Every later run was
/// then told "WP Pond is already running (pid 5231)" about a process that was
/// not WP Pond, with no takeover path and no way out but deleting a file inside
/// the data directory by hand.
fn holder_at(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let pid: u32 = lines.next()?.trim().parse().ok()?;
    let token = lines.next().and_then(|l| l.trim().parse::<u64>().ok());
    if !wppond_supervisor::pid_alive(pid) {
        return None;
    }
    if let Some(token) = token {
        // The start time pins the pid to one process for the life of that
        // process, so a mismatch is a recycled pid and the lock is stale.
        return (wppond_supervisor::pid_start_token(pid) == Some(token)).then_some(pid);
    }
    // A single-line file from an older version. The program behind the pid is
    // all there is to go on: another WP Pond really does own the directory,
    // while anything else inherited the number after a reboot.
    let looks_like_wppond = wppond_supervisor::pid_exe(pid)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .is_some_and(|n| n.starts_with("wppond"));
    looks_like_wppond.then_some(pid)
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Only ever remove our own: a lock this process did not take must
        // survive it, or releasing would hand the directory to two owners.
        if holder_at(&self.path) == Some(self.pid) || !self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let base = std::env::temp_dir().join(format!("wppond-lock-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let p = Paths::with_roots(base.join("data"), base.join("config"), base.join("cache"));
        p.ensure_all().unwrap();
        p
    }

    #[test]
    fn a_second_owner_is_refused_and_told_who_has_it() {
        let paths = temp_paths("second");
        let first = InstanceLock::acquire(&paths).expect("first owner");
        assert_eq!(InstanceLock::holder(&paths), Some(std::process::id()));

        match InstanceLock::acquire(&paths) {
            Err(LockError::Held { pid, program }) => {
                assert_eq!(pid, std::process::id());
                // The refusal names what is holding it, so a recycled pid can
                // be told from a real second instance.
                if let Some(p) = program {
                    assert!(!p.is_empty());
                }
            }
            other => panic!("a second owner must be refused, got {other:?}"),
        }

        // Releasing hands it back.
        drop(first);
        assert_eq!(InstanceLock::holder(&paths), None);
        let _again = InstanceLock::acquire(&paths).expect("free again");
    }

    #[test]
    fn a_lock_left_by_a_killed_process_does_not_block_forever() {
        let paths = temp_paths("stale");
        // pid 1 exists, so use a pid that cannot: 0 is never a live process.
        std::fs::write(lock_path(&paths), "0").unwrap();
        assert_eq!(InstanceLock::holder(&paths), None, "pid 0 is not alive");
        let _lock = InstanceLock::acquire(&paths).expect("a stale lock is taken over");
        assert_eq!(InstanceLock::holder(&paths), Some(std::process::id()));
    }

    #[test]
    fn a_lock_whose_pid_was_recycled_is_taken_over() {
        let paths = temp_paths("recycled");
        // A live pid — this very process — recorded with somebody else's start
        // time. That is exactly what a lock file looks like after a reboot gave
        // its pid to something new, and it used to block every later run for
        // good with no way out but deleting the file by hand.
        std::fs::write(
            lock_path(&paths),
            format!("{}\n1\n/nowhere/wppond-app\n", std::process::id()),
        )
        .unwrap();
        assert_eq!(
            InstanceLock::holder(&paths),
            None,
            "a recycled pid does not own the data directory"
        );
        let _lock = InstanceLock::acquire(&paths).expect("a recycled pid is taken over");
        assert_eq!(InstanceLock::holder(&paths), Some(std::process::id()));
    }

    #[test]
    fn a_lock_written_by_this_version_records_an_identity() {
        let paths = temp_paths("record");
        let _lock = InstanceLock::acquire(&paths).expect("owner");
        let text = std::fs::read_to_string(lock_path(&paths)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], std::process::id().to_string());
        // The token is what makes a recycled pid detectable; on a platform that
        // cannot report one the line is empty and the pid falls back to the
        // program check.
        if wppond_supervisor::pid_start_token(std::process::id()).is_some() {
            assert!(!lines[1].is_empty(), "no start time recorded");
        }
        assert!(
            lines.len() >= 3 && !lines[2].is_empty(),
            "no program recorded"
        );
    }

    #[test]
    fn a_lock_naming_nothing_useful_is_treated_as_stale() {
        let paths = temp_paths("garbage");
        std::fs::write(lock_path(&paths), "not-a-pid").unwrap();
        assert_eq!(InstanceLock::holder(&paths), None);
        let _lock = InstanceLock::acquire(&paths).expect("garbage does not own anything");
    }
}
