use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use crate::RuntimeError;

/// A ureq agent that terminates TLS via the OS (SChannel on Windows) — no
/// rustls/ring/aws-lc build dependencies.
fn agent() -> Result<ureq::Agent, RuntimeError> {
    let connector = native_tls::TlsConnector::new()
        .map_err(|e| RuntimeError::Other(format!("tls connector: {e}")))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(connector))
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
