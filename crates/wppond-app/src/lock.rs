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
//! Windows, and a lock left behind by a killed process is detectable — the pid
//! it names is simply not alive any more.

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
    Held(u32),
    Io(std::io::Error),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LockError::Held(pid) => write!(
                f,
                "WP Pond is already running (pid {pid}) and owns the sites. \
                 Close it and try again."
            ),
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
                    file.write_all(pid.to_string().as_bytes())
                        .map_err(LockError::Io)?;
                    return Ok(Self { path, pid });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    match holder_at(&path) {
                        // A live owner: nothing to do but say so.
                        Some(other) => return Err(LockError::Held(other)),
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

/// The pid in a lock file, if it names a process that is still alive.
fn holder_at(path: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    wppond_supervisor::pid_alive(pid).then_some(pid)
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
            Err(LockError::Held(pid)) => assert_eq!(pid, std::process::id()),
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
    fn a_lock_naming_nothing_useful_is_treated_as_stale() {
        let paths = temp_paths("garbage");
        std::fs::write(lock_path(&paths), "not-a-pid").unwrap();
        assert_eq!(InstanceLock::holder(&paths), None);
        let _lock = InstanceLock::acquire(&paths).expect("garbage does not own anything");
    }
}
