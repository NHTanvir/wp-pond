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
    #[error("could not restrict access to the private key {path}: {reason}")]
    KeyPermissions { path: String, reason: String },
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
            // A key written by an older build is 0644 on disk and stays that
            // way for the life of the installation, so loading is the moment to
            // narrow it.
            restrict_private_key(&paths.ca_key())?;
            (cert_pem, key)
        } else {
            let key = KeyPair::generate()?;
            let cert = build_ca_params()?.self_signed(&key)?;
            let cert_pem = cert.pem();
            if let Some(parent) = paths.ca_cert().parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(paths.ca_cert(), &cert_pem)?;
            // The root of trust for every local certificate. It is created with
            // 0600 rather than narrowed afterwards: `fs::write` made it 0644
            // under the usual umask, and any other local account could read it
            // in the window before `set_permissions` ran.
            write_private_key(&paths.ca_key(), &key.serialize_pem())?;
            (cert_pem, key)
        };

        // Every site's key, not just the CA's. `issue_leaf` creates new keys
        // unreadable, but an installation that predates that has a 0644 key for
        // every site it has ever issued one for, and nothing rewrites them
        // until that site's certificate happens to be reissued. Loading the CA
        // is the one moment that happens on every start.
        narrow_existing_leaf_keys(paths)?;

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
        // A leaf key was never restricted at all. Whoever can read one can
        // impersonate `https://<domain>` to every browser that trusts the CA
        // this app installed machine-wide.
        write_private_key(&paths.leaf_key(domain), &out.key_pem)?;
        Ok(out)
    }
}

/// Write a private key so that it is never, at any moment, readable by another
/// account on the machine.
///
/// The order matters on both platforms: on Unix the mode is part of the
/// `open(2)` that creates the file, and on Windows the ACL is applied to an
/// empty file before the key bytes go into it. A failure to restrict is
/// returned rather than dropped — a world-readable private key is not a
/// "best-effort" outcome worth continuing from.
fn write_private_key(path: &std::path::Path, pem: &str) -> Result<(), TlsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Reissue is normal (the CA is regenerated, a site's cert is refreshed), and
    // `create_new` is what keeps the mode from being decided by an existing
    // file's permissions, so any previous key is removed first.
    if path.exists() {
        fs::remove_file(path)?;
    }

    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(pem.as_bytes())?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::File::create(path)?;
        restrict_private_key(path)?;
        fs::write(path, pem)?;
    }
    Ok(())
}

/// Narrow every per-site key already on disk that another account can read.
///
/// Only the keys that need it are touched, so the usual case costs one `stat`
/// per site. A key that cannot be narrowed is an error rather than a warning,
/// for the same reason the write path treats one that way: a private key other
/// accounts can read is not an outcome to carry on from, and the message names
/// the file so it can be fixed or deleted.
fn narrow_existing_leaf_keys(paths: &TlsPaths) -> Result<(), TlsError> {
    let Some(sites) = paths
        .leaf_key("x")
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
    else {
        return Ok(());
    };
    let Ok(entries) = fs::read_dir(&sites) else {
        // No site has been issued a certificate yet.
        return Ok(());
    };
    for entry in entries.flatten() {
        let key = entry.path().join("key.pem");
        if !key.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let Ok(meta) = fs::metadata(&key) else {
                continue;
            };
            // Group or other has some access: 0640, 0644, 0664 — all of them
            // readable by another local account.
            if meta.permissions().mode() & 0o077 == 0 {
                continue;
            }
            tracing::warn!(
                key = %key.display(),
                "a private key from an earlier version was readable by other accounts; narrowing it"
            );
            restrict_private_key(&key)?;
        }
        // On Windows there is no cheap way to ask whether the ACL is already
        // narrow, and re-applying it on every start would mean one `icacls`
        // process per site. New keys get their ACL before they hold any bytes,
        // which is where that platform's exposure was.
        #[cfg(not(unix))]
        {
            let _ = &key;
        }
    }
    Ok(())
}

/// Narrow an existing private-key file to this user alone.
fn restrict_private_key(path: &std::path::Path) -> Result<(), TlsError> {
    let fail = |reason: String| TlsError::KeyPermissions {
        path: path.display().to_string(),
        reason,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| fail(e.to_string()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // `%USERNAME%` is unset in a service or other non-interactive context,
        // where the restriction used to be skipped silently. The well-known
        // OWNER RIGHTS SID names the file's owner without needing a name at
        // all, so there is always a grantee.
        let grantee = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
            (Ok(d), Ok(u)) if !d.is_empty() && !u.is_empty() => format!("{d}\\{u}"),
            (_, Ok(u)) if !u.is_empty() => u,
            _ => "*S-1-3-4".to_string(),
        };
        let out = std::process::Command::new("icacls")
            .arg(path)
            .arg("/inheritance:r")
            .arg("/grant:r")
            .arg(format!("{grantee}:F"))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| fail(format!("icacls could not be run: {e}")))?;
        if !out.status.success() {
            return Err(fail(format!(
                "icacls failed: {}{}",
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(fail(
            "no way to restrict file access on this platform".into(),
        ))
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

    #[cfg(unix)]
    #[test]
    fn every_private_key_is_unreadable_to_other_accounts() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wppond-tls-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = TlsPaths::new(dir.clone());

        let ca = Ca::ensure_ca(&paths).unwrap();
        ca.issue_leaf(&paths, "demo.local").unwrap();
        // Reissue: the mode has to survive being written a second time.
        ca.issue_leaf(&paths, "demo.local").unwrap();

        for key in [paths.ca_key(), paths.leaf_key("demo.local")] {
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} is mode {mode:o}", key.display());
        }

        // Keys left 0644 by an older build are narrowed when the CA is loaded —
        // the CA's own, and every site's, which nothing else ever rewrites.
        for key in [paths.ca_key(), paths.leaf_key("demo.local")] {
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        Ca::ensure_ca(&paths).unwrap();
        for key in [paths.ca_key(), paths.leaf_key("demo.local")] {
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} is mode {mode:o}", key.display());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
