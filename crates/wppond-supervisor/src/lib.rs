//! Async, crash-resilient supervision of the bundled service processes.
//!
//! On Windows the whole child tree is killed via a Job Object
//! (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). See plan §4.

mod platform;

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::sync::{broadcast, Mutex};

use platform::JobGroup;

pub use platform::{pid_alive, pid_exe, pid_start_token};

/// How many recent output lines to keep per service, so a startup failure can be
/// reported with the reason the process itself printed.
const OUTPUT_TAIL: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServiceId(pub String);

#[derive(Debug, Clone)]
pub struct ServiceSpec {
    pub id: ServiceId,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub readiness: Readiness,
    pub restart: RestartPolicy,
    pub stop_timeout: Duration,
    /// Where to record this service's pid, so a later run can recognise and
    /// reap a process left behind when the app exited without stopping it.
    pub pid_file: Option<PathBuf>,
}

/// How a service signals it is ready to serve.
#[derive(Debug, Clone)]
pub enum Readiness {
    TcpPort {
        host: IpAddr,
        port: u16,
        timeout: Duration,
    },
    StdoutPattern {
        pattern: String,
        timeout: Duration,
    },
    Both {
        host: IpAddr,
        port: u16,
        pattern: String,
        timeout: Duration,
    },
    Immediate,
}

#[derive(Debug, Clone)]
pub enum RestartPolicy {
    Never,
    OnCrash { max_retries: u32, backoff: Backoff },
}

#[derive(Debug, Clone)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    pub factor: f64,
    pub reset_after: Duration,
}

/// Events streamed from a supervised process (forwarded to the GUI as Tauri events).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProcEvent {
    Spawned {
        id: String,
        pid: u32,
    },
    Stdout {
        id: String,
        line: String,
    },
    Stderr {
        id: String,
        line: String,
    },
    Ready {
        id: String,
    },
    Exited {
        id: String,
        code: Option<i32>,
        expected: bool,
    },
    Restarting {
        id: String,
        attempt: u32,
    },
    Failed {
        id: String,
        reason: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum SupervisorError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("service {0} timed out waiting for readiness")]
    Timeout(String),
    #[error("service {id} exited immediately (code {code:?}): {output}")]
    ExitedAtStartup {
        id: String,
        code: Option<i32>,
        output: String,
    },
    #[error("no process handle available")]
    NoHandle,
    #[error("{0}")]
    Other(String),
}

fn readiness_timeout(r: &Readiness) -> Duration {
    match r {
        Readiness::TcpPort { timeout, .. }
        | Readiness::StdoutPattern { timeout, .. }
        | Readiness::Both { timeout, .. } => *timeout,
        Readiness::Immediate => Duration::ZERO,
    }
}

/// A single supervised process plus the job that owns its tree.
pub struct ManagedProcess {
    id: ServiceId,
    readiness: Readiness,
    /// Grace period allowed after a polite stop request before a forced kill.
    stop_timeout: Duration,
    child: Mutex<tokio::process::Child>,
    job: std::sync::Mutex<Option<JobGroup>>,
    tx: broadcast::Sender<ProcEvent>,
    pid_file: Option<PathBuf>,
    /// The tail of what the process printed, kept for failure reporting.
    output: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
}

impl ManagedProcess {
    /// Spawn the process, attach it to a job, and start streaming its output.
    pub async fn spawn(
        spec: ServiceSpec,
        tx: broadcast::Sender<ProcEvent>,
    ) -> Result<Self, SupervisorError> {
        // A service from a previous app run still holds this service's port. It
        // has to go first: otherwise the freshly spawned process dies on "address
        // in use" while the port stays open, so every readiness check passes and
        // the stale process keeps serving — the exact reason a PHP-version switch
        // could report success and change nothing.
        if let Some(pid_file) = &spec.pid_file {
            reap_stale(pid_file).await;
        }

        let mut cmd = tokio::process::Command::new(&spec.program);
        // No service reads stdin; inheriting it only ties the service to
        // whatever terminal or pipe started the app.
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // CREATE_NO_WINDOW: bundled services (mariadbd/php/nginx) must not flash a
        // console window on the desktop when the GUI starts a site.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        // Become the leader of a new process group so the whole service tree can
        // be signalled at once; without this, nginx workers survive the master.
        #[cfg(unix)]
        cmd.process_group(0);
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }

        platform::keep_std_handles_private();
        let mut child = cmd.spawn()?;
        let job = platform::new_job()?;
        job.assign(&child)?;

        let pid = child.id().unwrap_or(0);
        if let Some(pid_file) = &spec.pid_file {
            if let Some(dir) = pid_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(pid_file, pid_record(pid, &spec.program));
        }
        let _ = tx.send(ProcEvent::Spawned {
            id: spec.id.0.clone(),
            pid,
        });

        let output =
            std::sync::Arc::new(std::sync::Mutex::new(VecDeque::with_capacity(OUTPUT_TAIL)));
        if let Some(out) = child.stdout.take() {
            spawn_reader(out, spec.id.0.clone(), tx.clone(), false, output.clone());
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, spec.id.0.clone(), tx.clone(), true, output.clone());
        }

        Ok(Self {
            id: spec.id,
            readiness: spec.readiness,
            stop_timeout: spec.stop_timeout,
            child: Mutex::new(child),
            job: std::sync::Mutex::new(Some(job)),
            tx,
            pid_file: spec.pid_file,
            output,
        })
    }

    /// The tail of what this process printed, newest last.
    pub fn output_tail(&self) -> String {
        self.output
            .lock()
            .map(|q| q.iter().cloned().collect::<Vec<_>>().join("; "))
            .unwrap_or_default()
    }

    /// Resolve once the readiness criterion passes — or fail as soon as the
    /// process dies, or its timeout elapses.
    ///
    /// Watching for death is not a nicety. Readiness here is "something accepts
    /// on this port", which a leftover process from an earlier run satisfies
    /// just as well as ours; waiting only on the port turned an instantly
    /// crashed service into a reported success.
    pub async fn wait_ready(&self) -> Result<(), SupervisorError> {
        if matches!(self.readiness, Readiness::Immediate) {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + readiness_timeout(&self.readiness);
        let ready = self.ready_inner();
        tokio::pin!(ready);
        loop {
            tokio::select! {
                r = &mut ready => return r,
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if let Some(status) = self.exited().await {
                        return Err(SupervisorError::ExitedAtStartup {
                            id: self.id.0.clone(),
                            code: status.code(),
                            output: self.output_tail(),
                        });
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(SupervisorError::Timeout(self.id.0.clone()));
                    }
                }
            }
        }
    }

    /// The exit status if the process is already gone, without blocking.
    async fn exited(&self) -> Option<ExitStatus> {
        self.child.lock().await.try_wait().ok().flatten()
    }

    async fn ready_inner(&self) -> Result<(), SupervisorError> {
        match &self.readiness {
            Readiness::Immediate => Ok(()),
            Readiness::TcpPort { host, port, .. } => poll_tcp(*host, *port).await,
            Readiness::StdoutPattern { pattern, .. } => {
                wait_pattern(self.tx.subscribe(), pattern).await
            }
            Readiness::Both {
                host,
                port,
                pattern,
                ..
            } => {
                let a = poll_tcp(*host, *port);
                let b = wait_pattern(self.tx.subscribe(), pattern);
                // `Both` is ready only when the port accepts AND the pattern matches.
                let (a_res, b_res) = tokio::join!(a, b);
                a_res.and(b_res)
            }
        }
    }

    /// Stop the process tree: closing the job handle triggers kill-on-close,
    /// then we reap the child.
    pub async fn stop(&self) -> Result<ExitStatus, SupervisorError> {
        // Ask the tree to exit cleanly first. On Unix that is SIGTERM to the
        // process group, which lets mariadbd flush and close InnoDB properly;
        // on Windows there is no such signal, so this reports false and we go
        // straight to the forced path below.
        let asked = {
            let g = self.job.lock().expect("job mutex poisoned");
            g.as_ref().is_some_and(|j| j.request_terminate())
        };

        let mut child = self.child.lock().await;
        let mut exited = None;
        if asked {
            if let Ok(res) = tokio::time::timeout(self.stop_timeout, child.wait()).await {
                exited = Some(res?);
            }
        }

        {
            let mut g = self.job.lock().expect("job mutex poisoned");
            *g = None; // drop -> KILL_ON_JOB_CLOSE (Windows) / SIGKILL group (Unix)
        }
        let status = match exited {
            Some(s) => s,
            None => child.wait().await?,
        };
        if let Some(pid_file) = &self.pid_file {
            let _ = std::fs::remove_file(pid_file);
        }
        let _ = self.tx.send(ProcEvent::Exited {
            id: self.id.0.clone(),
            code: status.code(),
            expected: true,
        });
        Ok(status)
    }

    pub fn id(&self) -> &ServiceId {
        &self.id
    }
}

fn spawn_reader<R>(
    reader: R,
    id: String,
    tx: broadcast::Sender<ProcEvent>,
    is_err: bool,
    tail: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
) where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(service = %id, "{line}");
            if let Ok(mut q) = tail.lock() {
                if q.len() == OUTPUT_TAIL {
                    q.pop_front();
                }
                q.push_back(line.clone());
            }
            let ev = if is_err {
                ProcEvent::Stderr {
                    id: id.clone(),
                    line,
                }
            } else {
                ProcEvent::Stdout {
                    id: id.clone(),
                    line,
                }
            };
            let _ = tx.send(ev);
        }
    });
}

/// What goes into a pid file: the pid, a token saying *which* process that pid
/// was, and the program it is.
///
/// A bare pid is not an identity. These files live in the data directory, not in
/// a tmpfs a reboot clears, so one survives a power cut — and after the reboot
/// the pid it names is as likely to be the user's editor as the php this app
/// started. Both extra lines are optional on read, so a file written by an
/// older version still parses; it simply cannot be acted on.
fn pid_record(pid: u32, program: &Path) -> String {
    let token = platform::pid_start_token(pid)
        .map(|t| t.to_string())
        .unwrap_or_default();
    format!("{pid}\n{token}\n{}\n", program.display())
}

/// Whether `pid` is still the process a pid file recorded.
///
/// Without this, `pid_alive(pid)` was the only test before `signal_foreign`
/// SIGTERMed and then SIGKILLed it — the process *group* first, so an unrelated
/// group leader that happened to inherit the pid took its whole group down with
/// it, and the user lost unsaved work in something WP Pond has nothing to do
/// with.
fn is_recorded_process(pid: u32, token: Option<u64>, program: Option<&str>) -> bool {
    if let Some(token) = token {
        // A start time cannot survive the pid being reused, which makes this
        // the check that actually answers the question.
        return platform::pid_start_token(pid) == Some(token);
    }
    // No token: a file from an older version, or a platform that cannot report
    // one. The executable behind the pid is weaker — another copy of the same
    // program would pass — but it still rules out the case that matters.
    match (program, platform::pid_exe(pid)) {
        (Some(expected), Some(actual)) => actual == Path::new(expected),
        // Nothing to compare. Refusing costs an unreaped service, which the
        // next start reports as a busy port; signalling costs someone else's
        // process.
        _ => false,
    }
}

/// Terminate a service recorded in `pid_file` by an earlier run of the app.
///
/// The pid file is the only link across process boundaries: this run's
/// supervisor registry is empty, its Job Objects are gone, and nothing else
/// knows that an nginx or php from the last session is still holding a port.
pub async fn reap_stale(pid_file: &Path) {
    let Ok(text) = std::fs::read_to_string(pid_file) else {
        return;
    };
    let mut lines = text.lines();
    let Some(Ok(pid)) = lines.next().map(|l| l.trim().parse::<u32>()) else {
        let _ = std::fs::remove_file(pid_file);
        return;
    };
    let token = lines.next().and_then(|l| l.trim().parse::<u64>().ok());
    let program = lines
        .next()
        .map(|l| l.trim().to_string())
        .filter(|p| !p.is_empty());

    if !platform::pid_alive(pid) {
        let _ = std::fs::remove_file(pid_file);
        return;
    }
    if !is_recorded_process(pid, token, program.as_deref()) {
        // The file outlived its process and the pid now belongs to something
        // else. Dropping the file is the whole response: the service it named
        // is gone, and if something really is holding the port the start that
        // follows will say so — an error the user can act on, unlike having
        // their editor killed.
        tracing::warn!(
            pid,
            file = %pid_file.display(),
            "pid file names a process that is no longer ours; leaving that pid alone"
        );
        let _ = std::fs::remove_file(pid_file);
        return;
    }
    tracing::info!(pid, file = %pid_file.display(), "reaping a service left over from an earlier run");
    platform::signal_foreign(pid, true);
    for _ in 0..30 {
        if !platform::pid_alive(pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if platform::pid_alive(pid) {
        platform::signal_foreign(pid, false);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = std::fs::remove_file(pid_file);
}

async fn poll_tcp(host: IpAddr, port: u16) -> Result<(), SupervisorError> {
    loop {
        if tokio::net::TcpStream::connect((host, port)).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn wait_pattern(
    mut rx: broadcast::Receiver<ProcEvent>,
    pattern: &str,
) -> Result<(), SupervisorError> {
    let re = regex::Regex::new(pattern).map_err(|e| SupervisorError::Other(e.to_string()))?;
    loop {
        match rx.recv().await {
            Ok(ProcEvent::Stdout { line, .. }) | Ok(ProcEvent::Stderr { line, .. }) => {
                if re.is_match(&line) {
                    return Ok(());
                }
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => {
                return Err(SupervisorError::Other("event channel closed".into()))
            }
        }
    }
}

/// Registry of supervised services with a shared event stream.
pub struct Supervisor {
    tx: broadcast::Sender<ProcEvent>,
    procs: Mutex<HashMap<String, ManagedProcess>>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self {
            tx,
            procs: Mutex::new(HashMap::new()),
        }
    }

    /// Subscribe to the live event stream (logs, status, readiness).
    pub fn events(&self) -> broadcast::Receiver<ProcEvent> {
        self.tx.subscribe()
    }

    /// Spawn a service and wait until it is ready, then register it.
    pub async fn start(&self, spec: ServiceSpec) -> Result<(), SupervisorError> {
        let id = spec.id.0.clone();
        let mp = ManagedProcess::spawn(spec, self.tx.clone()).await?;
        if let Err(e) = mp.wait_ready().await {
            // Nothing half-started stays behind: the process (and its tree) is
            // torn down before the error propagates.
            let reason = e.to_string();
            let _ = mp.stop().await;
            let _ = self.tx.send(ProcEvent::Failed {
                id,
                reason: reason.clone(),
            });
            return Err(e);
        }
        let _ = self.tx.send(ProcEvent::Ready { id: id.clone() });
        self.procs.lock().await.insert(id, mp);
        Ok(())
    }

    pub async fn stop(&self, id: &ServiceId) -> Result<(), SupervisorError> {
        let mp = self.procs.lock().await.remove(&id.0);
        if let Some(mp) = mp {
            mp.stop().await?;
        }
        Ok(())
    }

    /// Stop every service (used in the app's shutdown handler).
    pub async fn stop_all(&self) -> Result<(), SupervisorError> {
        let drained: Vec<ManagedProcess> = {
            let mut g = self.procs.lock().await;
            g.drain().map(|(_, mp)| mp).collect()
        };
        for mp in drained {
            let _ = mp.stop().await;
        }
        Ok(())
    }

    /// Leave every supervised process running after this process exits.
    ///
    /// The GUI wants the opposite — closing the window must not orphan a
    /// database — so kill-on-drop is the default. A headless `start` is the
    /// other case entirely: the command exits immediately and the site is
    /// expected to stay up, so the handles are deliberately leaked rather than
    /// dropped. The pid files are what a later run uses to find these again.
    pub async fn detach_all(&self) {
        let drained: Vec<ManagedProcess> = {
            let mut g = self.procs.lock().await;
            g.drain().map(|(_, mp)| mp).collect()
        };
        for mp in drained {
            if let Some(job) = mp.job.lock().expect("job mutex poisoned").as_ref() {
                job.release();
            }
            // Dropping would close the Job Object (Windows) or signal the
            // process group (Unix); forgetting is how the child is kept.
            std::mem::forget(mp);
        }
    }

    pub async fn running_count(&self) -> usize {
        self.procs.lock().await.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pid_is_only_signalled_when_it_is_still_the_recorded_process() {
        let me = std::process::id();
        let token = platform::pid_start_token(me);

        // This very process, identified by its own start time.
        if token.is_some() {
            assert!(is_recorded_process(me, token, None));
            // The same pid with somebody else's start time: a recycled pid.
            assert!(!is_recorded_process(me, Some(u64::MAX), None));
        }

        // A pid file from an older version carries no token, and then nothing
        // may be signalled on the pid alone.
        assert!(!is_recorded_process(me, None, None));
        // ...unless the program behind the pid is the one recorded.
        if let Some(exe) = platform::pid_exe(me) {
            assert!(is_recorded_process(
                me,
                None,
                Some(&exe.display().to_string())
            ));
            assert!(!is_recorded_process(
                me,
                None,
                Some("/usr/bin/definitely-not-me")
            ));
        }
    }

    /// The reboot case, end to end: a pid file that outlived its process and
    /// whose pid now belongs to this very test. Nothing may be signalled — if
    /// it is, this test binary is the process that dies.
    #[tokio::test]
    async fn a_pid_file_from_before_a_reboot_does_not_get_its_pid_killed() {
        let dir = std::env::temp_dir().join(format!("wppond-reap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("php.pid");

        // A legacy one-line file (no identity at all) naming a live pid.
        std::fs::write(&pid_file, format!("{}\n", std::process::id())).unwrap();
        reap_stale(&pid_file).await;
        assert!(!pid_file.exists(), "the stale file is cleared away");

        // And a file with the wrong token for a live pid.
        std::fs::write(
            &pid_file,
            format!("{}\n1\n/nowhere/php\n", std::process::id()),
        )
        .unwrap();
        reap_stale(&pid_file).await;
        assert!(!pid_file.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A service that forks a grandchild and records its pid. If the group kill
    /// works, stopping the service must reap the grandchild too — that is the
    /// exact failure mode where nginx workers outlived the master.
    #[cfg(unix)]
    fn forks_a_grandchild(pidfile: &std::path::Path) -> ServiceSpec {
        ServiceSpec {
            id: ServiceId("test-tree".into()),
            program: "sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "sleep 300 & echo $! > '{}'; echo READY_WPPOND; wait",
                    pidfile.display()
                ),
            ],
            cwd: std::env::temp_dir(),
            env: vec![],
            readiness: Readiness::Immediate,
            restart: RestartPolicy::Never,
            stop_timeout: Duration::from_secs(3),
            pid_file: None,
        }
    }

    #[cfg(unix)]
    fn pid_alive(pid: i32) -> bool {
        // Signal 0 performs the permission/existence check without delivering.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_kills_the_whole_process_group() {
        let pidfile = std::env::temp_dir().join(format!("wppond-sup-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pidfile);

        let (tx, mut rx) = broadcast::channel(256);
        let mp = ManagedProcess::spawn(forks_a_grandchild(&pidfile), tx)
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut ready = false;
        while tokio::time::Instant::now() < deadline && !ready {
            if let Ok(Ok(ProcEvent::Stdout { line, .. })) =
                tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
            {
                ready = line.contains("READY_WPPOND");
            }
        }
        assert!(ready, "service should have reported readiness on stdout");

        let grandchild: i32 = std::fs::read_to_string(&pidfile)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("grandchild pid");
        assert!(pid_alive(grandchild), "grandchild should be running");

        // Bound the stop: if the group signal misses, sh sits in `wait` until the
        // grandchild finishes on its own and this hangs for the sleep's full
        // duration instead of failing.
        tokio::time::timeout(Duration::from_secs(15), mp.stop())
            .await
            .expect("stop must not block on a child it failed to signal")
            .unwrap();

        // The grandchild is reparented to init on death, so allow a moment for
        // it to be reaped before asserting it is gone.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline && pid_alive(grandchild) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !pid_alive(grandchild),
            "stopping the service must kill its whole process group, not just the direct child"
        );

        let _ = std::fs::remove_file(&pidfile);
    }

    #[cfg(windows)]
    fn echo_then_sleep(marker: &str) -> ServiceSpec {
        ServiceSpec {
            id: ServiceId("test".into()),
            program: "cmd".into(),
            args: vec![
                "/C".into(),
                format!("echo {marker} & ping -n 30 127.0.0.1 > nul"),
            ],
            cwd: std::env::temp_dir(),
            env: vec![],
            readiness: Readiness::Immediate,
            restart: RestartPolicy::Never,
            stop_timeout: Duration::from_secs(2),
            pid_file: None,
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn spawn_captures_stdout_then_job_kill_stops_it() {
        let (tx, mut rx) = broadcast::channel(256);
        let mp = ManagedProcess::spawn(echo_then_sleep("HELLO_WPPOND"), tx)
            .await
            .unwrap();

        // The receiver existed before spawn, so no early lines are missed.
        let mut saw = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
                Ok(Ok(ProcEvent::Stdout { line, .. })) if line.contains("HELLO_WPPOND") => {
                    saw = true;
                    break;
                }
                Ok(Ok(_)) => {}
                _ => {}
            }
        }
        assert!(saw, "should have captured stdout via the event stream");

        // Stop closes the job → the ping child tree is terminated and reaped.
        let status = mp.stop().await.unwrap();
        assert!(!status.success() || status.code().is_some());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn supervisor_start_and_stop_all() {
        let sup = Supervisor::new();
        sup.start(echo_then_sleep("READY1")).await.unwrap();
        assert_eq!(sup.running_count().await, 1);
        sup.stop_all().await.unwrap();
        assert_eq!(sup.running_count().await, 0);
    }
}
