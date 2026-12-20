//! Typed errors that cross the (eventual) IPC boundary to the frontend as
//! tagged JSON. Core/subsystem errors are mapped here; raw errors never leak.

use serde::Serialize;

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum CmdError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("already exists: {0}")]
    Conflict(String),
    #[error("validation: {0}")]
    Validation(String),
    #[error("no free port available")]
    PortBusy,
    #[error("runtime: {0}")]
    Runtime(String),
    #[error("tls: {0}")]
    Tls(String),
    #[error("provision: {0}")]
    Provision(String),
    #[error("service: {0}")]
    Service(String),
    #[error("internal: {0}")]
    Internal(String),
}

pub type CmdResult<T> = Result<T, CmdError>;

impl From<wppond_store::StoreError> for CmdError {
    fn from(e: wppond_store::StoreError) -> Self {
        CmdError::Internal(e.to_string())
    }
}
impl From<wppond_core::CoreError> for CmdError {
    fn from(e: wppond_core::CoreError) -> Self {
        CmdError::Internal(e.to_string())
    }
}
impl From<wppond_tls::TlsError> for CmdError {
    fn from(e: wppond_tls::TlsError) -> Self {
        CmdError::Tls(e.to_string())
    }
}
impl From<wppond_runtime::RuntimeError> for CmdError {
    fn from(e: wppond_runtime::RuntimeError) -> Self {
        match e {
            // Asking for a release that does not exist is something the user
            // can put right, and the text already says how.
            wppond_runtime::RuntimeError::NotPublished(sentence) => CmdError::Validation(sentence),
            e => CmdError::Runtime(e.to_string()),
        }
    }
}
impl From<wppond_services::ServiceError> for CmdError {
    fn from(e: wppond_services::ServiceError) -> Self {
        CmdError::Service(e.to_string())
    }
}
impl From<wppond_provision::ProvisionError> for CmdError {
    fn from(e: wppond_provision::ProvisionError) -> Self {
        CmdError::Provision(e.to_string())
    }
}
impl From<wppond_router::RouterError> for CmdError {
    fn from(e: wppond_router::RouterError) -> Self {
        CmdError::Service(e.to_string())
    }
}
