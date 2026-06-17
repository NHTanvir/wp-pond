//! Async, crash-resilient supervision of the bundled service processes.
//!
//! On Windows the whole child tree is killed via a Job Object
//! (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, spawn suspended → assign → resume).
//! Phase 0 defines the contract; bodies land in Phase 1. See plan §4.
#![allow(dead_code, unused_variables)]

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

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
    TcpPort { host: IpAddr, port: u16, timeout: Duration },
    StdoutPattern { pattern: String, timeout: Duration },
    Both { host: IpAddr, port: u16, pattern: String, timeout: Duration },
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
    Spawned { id: String, pid: u32 },
    Stdout { id: String, line: String },
    Stderr { id: String, line: String },
    Ready { id: String },
    Exited { id: String, code: Option<i32>, expected: bool },
    Restarting { id: String, attempt: u32 },
    Failed { id: String, reason: String },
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

/// Registry of supervised services with crash-restart and graceful stop.
#[derive(Default)]
pub struct Supervisor {
    // registry + broadcast channel are added in Phase 1.
}

impl Supervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn start(&self, spec: ServiceSpec) -> Result<(), SupervisorError> {
        todo!("spawn under Job Object, wait_ready, install crash-restart loop (plan §4)")
    }

    pub async fn stop(&self, id: &ServiceId) -> Result<(), SupervisorError> {
        todo!("graceful stop then Job-Object kill (plan §4)")
    }

    pub async fn stop_all(&self) -> Result<(), SupervisorError> {
        todo!("stop every service in reverse dependency order")
    }
}
