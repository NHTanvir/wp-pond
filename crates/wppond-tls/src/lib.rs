//! Local TLS: generate one root CA, issue per-site leaf certs signed by it, and
//! install **the CA cert only** into the Windows machine trust store via the
//! privileged helper. Phase 0 contract; rcgen impl in Phase 2. See plan §6.
#![allow(dead_code, unused_variables)]

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("certificate generation failed: {0}")]
    Gen(String),
    #[error("trust install failed: {0}")]
    Trust(String),
    #[error("{0}")]
    Other(String),
}

/// Filesystem layout of the CA root and per-site leaf material.
#[derive(Debug, Clone)]
pub struct TlsPaths {
    root: PathBuf,
}

impl TlsPaths {
    /// `ca_dir` is typically `wppond_core::Paths::ca_dir()`.
    pub fn new(ca_dir: PathBuf) -> Self {
        Self { root: ca_dir }
    }
    pub fn ca_cert(&self) -> PathBuf {
        self.root.join("rootCA.pem")
    }
    pub fn ca_key(&self) -> PathBuf {
        self.root.join("rootCA-key.pem")
    }
    pub fn leaf_cert(&self, domain: &str) -> PathBuf {
        self.root.join("sites").join(domain).join("cert.pem")
    }
    pub fn leaf_key(&self, domain: &str) -> PathBuf {
        self.root.join("sites").join(domain).join("key.pem")
    }
}

/// A PEM-encoded leaf certificate + private key for one site.
pub struct LeafCert {
    pub cert_pem: String,
    pub key_pem: String,
}

/// The local root CA. Generated once, then signs per-site leaf certs.
pub struct Ca {
    // cert PEM + signing key + params are stored once rcgen lands (Phase 2).
}

impl Ca {
    /// Load the CA from disk, or generate and persist a new self-signed root.
    pub fn ensure_ca(paths: &TlsPaths) -> Result<Ca, TlsError> {
        todo!("load (KeyPair::from_pem + from_ca_cert_pem) or generate self_signed (plan §6)")
    }

    /// Issue (or reissue) a leaf for `domain` with SAN `<domain>` + `*.<domain>`.
    pub fn issue_leaf(&self, paths: &TlsPaths, domain: &str) -> Result<LeafCert, TlsError> {
        todo!("CertificateParams::signed_by(&leaf_key, &self.issuer()) (plan §6)")
    }
}

pub enum TrustStatus {
    Trusted,
    NotTrusted,
    Unknown,
}

/// Query whether the CA is present in the machine trust store (unprivileged).
pub fn trust_status(paths: &TlsPaths) -> Result<TrustStatus, TlsError> {
    Ok(TrustStatus::Unknown)
}
