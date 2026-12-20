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

/// What a server says about whether a file is there, without downloading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Exists,
    /// The server answered that there is no such file.
    Absent,
    /// Nothing that settles it: no connection, a timeout, a 5xx, a refusal.
    /// Kept apart from `Absent` on purpose — a dropped connection must not be
    /// remembered as a release that does not exist.
    Unknown(String),
}

/// Whether a status code means "this file does not exist" rather than "ask
/// again later". Measured over every MariaDB and MySQL archive URL: the hosts
/// answer 200 or 404 and nothing else.
fn is_absent(status: u16) -> bool {
    matches!(status, 404 | 410)
}

/// How many HEAD requests run at once. Enough that checking a few hundred
/// releases takes seconds, few enough to stay polite to one host.
const PROBE_THREADS: usize = 16;

/// Ask, with one HEAD request each, whether `urls` exist. Answers come back
/// in the order asked.
pub fn probe_all(urls: &[String]) -> Vec<Probe> {
    if urls.is_empty() {
        return Vec::new();
    }
    // Deadlines, unlike the downloader: this runs while a version picker is
    // waiting, and one silent host must not hang it.
    let agent = match native_tls::TlsConnector::new() {
        Ok(connector) => ureq::AgentBuilder::new()
            .tls_connector(Arc::new(connector))
            .user_agent(USER_AGENT)
            .timeout_connect(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(30))
            .build(),
        Err(e) => return vec![Probe::Unknown(format!("tls connector: {e}")); urls.len()],
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Probe>> = urls
        .iter()
        .map(|_| std::sync::Mutex::new(Probe::Unknown("not asked".into())))
        .collect();
    std::thread::scope(|scope| {
        for _ in 0..PROBE_THREADS.min(urls.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(url) = urls.get(i) else { break };
                let ask = || match agent.head(url).call() {
                    Ok(_) => Probe::Exists,
                    Err(ureq::Error::Status(code, _)) if is_absent(code) => Probe::Absent,
                    Err(e) => Probe::Unknown(e.to_string()),
                };
                let mut answer = ask();
                // Once more for no answer. A pooled connection the server has
                // since closed, or a busy moment on its side, is the usual
                // cause, and a release missing from the picker for that is
                // worse than one more request.
                if matches!(answer, Probe::Unknown(_)) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    answer = ask();
                }
                if let Ok(mut slot) = results[i].lock() {
                    *slot = answer;
                }
            });
        }
    });
    results
        .into_iter()
        .map(|m| {
            m.into_inner()
                .unwrap_or_else(|_| Probe::Unknown("probe thread panicked".into()))
        })
        .collect()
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
    let resp = agent()?.get(url).call().map_err(|e| match e {
        // Told apart from every other failure: "no such file" means try the
        // next name this release may be published under, while a dropped
        // connection means stop and say so.
        ureq::Error::Status(code, _) if is_absent(code) => RuntimeError::Absent {
            url: url.to_string(),
        },
        e => RuntimeError::Other(format!("download {url}: {e}")),
    })?;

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
