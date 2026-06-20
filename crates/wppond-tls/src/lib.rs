//! Local TLS: generate one root CA, issue per-site leaf certs signed by it, and
//! install **the CA cert only** into the Windows machine trust store via the
//! privileged helper. Implemented with rcgen (ring backend). See plan §6.

use std::fs;
use std::path::PathBuf;

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SanType,
};

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("certificate generation failed: {0}")]
    Gen(String),
    #[error("trust install failed: {0}")]
    Trust(String),
}

impl From<rcgen::Error> for TlsError {
    fn from(e: rcgen::Error) -> Self {
        TlsError::Gen(e.to_string())
    }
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
    pub cert_pem: String,
    issuer: Issuer<'static, KeyPair>,
}

fn build_ca_params() -> Result<CertificateParams, TlsError> {
    let mut p = CertificateParams::default();
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "WP Pond Development CA");
    dn.push(DnType::OrganizationName, "WP Pond");
    p.distinguished_name = dn;
    p.not_before = rcgen::date_time_ymd(2024, 1, 1);
    p.not_after = rcgen::date_time_ymd(2034, 1, 1);
    Ok(p)
}

impl Ca {
    /// Load the CA from disk, or generate and persist a new self-signed root.
    /// Idempotent: a second call returns the same certificate.
    pub fn ensure_ca(paths: &TlsPaths) -> Result<Ca, TlsError> {
        let (cert_pem, key) = if paths.ca_cert().exists() && paths.ca_key().exists() {
            let cert_pem = fs::read_to_string(paths.ca_cert())?;
            let key = KeyPair::from_pem(&fs::read_to_string(paths.ca_key())?)?;
            (cert_pem, key)
        } else {
            let key = KeyPair::generate()?;
            let cert = build_ca_params()?.self_signed(&key)?;
            let cert_pem = cert.pem();
            if let Some(parent) = paths.ca_cert().parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(paths.ca_cert(), &cert_pem)?;
            fs::write(paths.ca_key(), key.serialize_pem())?;
            // The CA private key is the root of trust for every local cert — lock it
            // down to the current user only (best-effort; never ship/copy this file).
            restrict_to_current_user(&paths.ca_key());
            (cert_pem, key)
        };

        // Reconstruct the issuer from the (loaded or freshly generated) CA so
        // issuance works identically on both paths.
        let issuer = Issuer::from_ca_cert_pem(&cert_pem, key)?;
        Ok(Ca { cert_pem, issuer })
    }

    /// Issue (or reissue) a leaf for `domain` with SAN `<domain>` + `*.<domain>`,
    /// signed by this CA, and persist it under `sites/<domain>/`.
    pub fn issue_leaf(&self, paths: &TlsPaths, domain: &str) -> Result<LeafCert, TlsError> {
        let leaf_key = KeyPair::generate()?;
        let mut p = CertificateParams::new(vec![domain.to_string()])?;
        p.is_ca = IsCa::NoCa;
        p.use_authority_key_identifier_extension = true;
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.not_before = rcgen::date_time_ymd(2024, 1, 1);
        p.not_after = rcgen::date_time_ymd(2034, 1, 1);
        p.subject_alt_names = vec![
            SanType::DnsName(
                domain
                    .try_into()
                    .map_err(|_| TlsError::Gen("invalid DNS name".into()))?,
            ),
            SanType::DnsName(
                format!("*.{domain}")
                    .try_into()
                    .map_err(|_| TlsError::Gen("invalid wildcard DNS name".into()))?,
            ),
        ];

        let cert = p.signed_by(&leaf_key, &self.issuer)?;
        let out = LeafCert {
            cert_pem: cert.pem(),
            key_pem: leaf_key.serialize_pem(),
        };

        if let Some(parent) = paths.leaf_cert(domain).parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(paths.leaf_cert(domain), &out.cert_pem)?;
        fs::write(paths.leaf_key(domain), &out.key_pem)?;
        Ok(out)
    }
}

/// Best-effort restriction of a private-key file to the current user.
/// On Windows: `icacls /inheritance:r /grant:r <user>:F`. On Unix: chmod 600.
fn restrict_to_current_user(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(user) = std::env::var("USERNAME") {
            let _ = std::process::Command::new("icacls")
                .arg(path)
                .arg("/inheritance:r")
                .arg("/grant:r")
                .arg(format!("{user}:F"))
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

pub enum TrustStatus {
    Trusted,
    NotTrusted,
    Unknown,
}

/// Query whether the CA is present in the machine trust store (unprivileged).
/// A full CryptoAPI thumbprint lookup lands with the helper wiring (plan §6).
pub fn trust_status(_paths: &TlsPaths) -> Result<TrustStatus, TlsError> {
    Ok(TrustStatus::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use x509_parser::prelude::*;

    #[test]
    fn ca_is_idempotent_and_leaf_chains_to_it() {
        let dir = std::env::temp_dir().join(format!("wppond-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = TlsPaths::new(dir.clone());

        let ca = Ca::ensure_ca(&paths).unwrap();
        assert!(ca.cert_pem.contains("BEGIN CERTIFICATE"));
        // Idempotent: reload returns the same certificate.
        let ca2 = Ca::ensure_ca(&paths).unwrap();
        assert_eq!(ca.cert_pem, ca2.cert_pem);

        let leaf = ca.issue_leaf(&paths, "demo.local").unwrap();
        assert!(paths.leaf_cert("demo.local").exists());

        // Parse and verify the chain cryptographically.
        let (_, ca_pem) = parse_x509_pem(ca.cert_pem.as_bytes()).unwrap();
        let ca_cert = ca_pem.parse_x509().unwrap();
        let (_, leaf_pem) = parse_x509_pem(leaf.cert_pem.as_bytes()).unwrap();
        let leaf_cert = leaf_pem.parse_x509().unwrap();

        // Issuer of the leaf equals the subject of the CA.
        assert_eq!(
            leaf_cert.issuer().to_string(),
            ca_cert.subject().to_string()
        );
        // The leaf's signature verifies against the CA's public key.
        assert!(leaf_cert
            .verify_signature(Some(ca_cert.public_key()))
            .is_ok());
        // The leaf carries a Subject Alternative Name extension.
        let has_san = leaf_cert
            .extensions()
            .iter()
            .any(|e| e.oid == x509_parser::oid_registry::OID_X509_EXT_SUBJECT_ALT_NAME);
        assert!(has_san);
        // The leaf is not itself a CA.
        assert!(!leaf_cert.is_ca());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
