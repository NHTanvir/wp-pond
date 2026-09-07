use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use crate::RuntimeError;

/// The User-Agent every request carries.
///
/// Not vanity: Oracle's CDN in front of `downloads.mysql.com` answers 403 to
/// any agent string it does not recognise — ureq's own default, a browser
/// string and `WP-Pond/0.1` are all rejected, while the strings of well-known
/// command-line clients pass. Without this the MySQL version list cannot be
/// read at all, so the picker has nothing to offer. Measured, not guessed:
///
/// ```text
/// ureq/2.12.1              403      curl/8.5.0               200
/// Mozilla/5.0 (…Chrome…)   403      Wget/1.20.3              200
/// WP-Pond/0.1              403      python-requests/2.31.0   200
/// ```
///
/// Every other host used here (nginx.org, archive.mariadb.org, windows.php.net,
/// dl.static-php.dev, github.com, cdn.mysql.com, the Ubuntu/Debian archives)
/// serves this string too, so it is set once on the shared agent.
const USER_AGENT: &str = "curl/8.5.0";

/// A ureq agent that terminates TLS via the OS (SChannel on Windows) — no
/// rustls/ring/aws-lc build dependencies.
fn agent() -> Result<ureq::Agent, RuntimeError> {
    let connector = native_tls::TlsConnector::new()
        .map_err(|e| RuntimeError::Other(format!("tls connector: {e}")))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(connector))
        .user_agent(USER_AGENT)
        .build())
}

/// Fetch a URL as text. Used for the upstream directory indexes that list which
/// runtime versions exist; the body is a listing, not a payload, so it is read
/// into memory rather than streamed to disk.
pub fn fetch_text(url: &str) -> Result<String, RuntimeError> {
    agent()?
        .get(url)
        .call()
        .map_err(|e| RuntimeError::Other(format!("fetch {url}: {e}")))?
        .into_string()
        .map_err(|e| RuntimeError::Other(format!("read {url}: {e}")))
}

/// Stream a URL to `dest`, invoking `on_progress(downloaded, total)` as bytes arrive.
pub fn download_to(
    url: &str,
    dest: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), RuntimeError> {
    let resp = agent()?
        .get(url)
        .call()
        .map_err(|e| RuntimeError::Other(format!("download {url}: {e}")))?;

    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(dest)?;
    let mut buf = [0u8; 16384];
    let mut downloaded = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        downloaded += n as u64;
        on_progress(downloaded, total);
    }
    file.flush()?;
    Ok(())
}
