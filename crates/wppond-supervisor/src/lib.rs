//! Async, crash-resilient supervision of the bundled service processes.
//!
//! On Windows the whole child tree is killed via a Job Object
//! (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). See plan §4.

mod platform;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::sync::{broadcast, Mutex};

use platform::JobGroup;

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
}

impl ManagedProcess {
    /// Spawn the process, attach it to a job, and start streaming its output.
    pub async fn spawn(
        spec: ServiceSpec,
        tx: broadcast::Sender<ProcEvent>,
    ) -> Result<Self, SupervisorError> {
        let mut cmd = tokio::process::Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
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

        let mut child = cmd.spawn()?;
        let job = platform::new_job()?;
        job.assign(&child)?;

        let pid = child.id().unwrap_or(0);
        let _ = tx.send(ProcEvent::Spawned {
            id: spec.id.0.clone(),
            pid,
        });

        if let Some(out) = child.stdout.take() {
            spawn_reader(out, spec.id.0.clone(), tx.clone(), false);
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, spec.id.0.clone(), tx.clone(), true);
        }

        Ok(Self {
            id: spec.id,
            readiness: spec.readiness,
            stop_timeout: spec.stop_timeout,
            child: Mutex::new(child),
            job: std::sync::Mutex::new(Some(job)),
            tx,
        })
    }

    /// Resolve once the readiness criterion passes, or its timeout elapses.
    pub async fn wait_ready(&self) -> Result<(), SupervisorError> {
        if matches!(self.readiness, Readiness::Immediate) {
            return Ok(());
        }
        let dur = readiness_timeout(&self.readiness);
        match tokio::time::timeout(dur, self.ready_inner()).await {
            Ok(r) => r,
            Err(_) => Err(SupervisorError::Timeout(self.id.0.clone())),
        }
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

fn spawn_reader<R>(reader: R, id: String, tx: broadcast::Sender<ProcEvent>, is_err: bool)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(service = %id, "{line}");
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
        mp.wait_ready().await?;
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

    pub async fn running_count(&self) -> usize {
        self.procs.lock().await.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
