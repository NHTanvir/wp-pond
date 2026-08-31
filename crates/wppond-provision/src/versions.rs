//! Which WordPress releases exist.
//!
//! The version list used to be a dozen hardcoded strings in the frontend, which
//! went stale the moment WordPress shipped again — a site could not be created
//! or moved to a release newer than the build. This asks wordpress.org instead,
//! and caches the answer the same way the PHP index is cached.

use std::path::Path;
use std::time::Duration;

use wppond_runtime::versions::cached_list;
use wppond_runtime::RuntimeError;

/// Every release wordpress.org knows about, with its support status.
const STABLE_CHECK: &str = "https://api.wordpress.org/core/stable-check/1.0/";

/// WordPress releases, newest first.
///
/// Versions are two- or three-part (`6.8` then `6.8.1`), so they are ordered by
/// their numeric components rather than as strings.
pub fn wordpress_versions(cache_dir: &Path, ttl: Duration) -> Result<Vec<String>, RuntimeError> {
    let path = cache_dir.join("wordpress-versions.json");
    cached_list(&path, ttl, || {
        let body = wppond_runtime::download::fetch_text(STABLE_CHECK)?;
        Ok(parse_stable_check(&body))
    })
}

/// The newest release, used to resolve "latest" without a second request.
pub fn latest_version(cache_dir: &Path, ttl: Duration) -> Option<String> {
    wordpress_versions(cache_dir, ttl).ok()?.into_iter().next()
}

/// Numeric ordering key for a WordPress version, tolerant of 2- and 4-part
/// releases (`6.8`, `1.5.1.3`).
fn version_key(v: &str) -> (u32, u32, u32, u32) {
    let mut it = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// Pull the version keys out of the stable-check payload.
///
/// The response is a flat `{"6.8.2": "latest", ...}` map. It is scanned rather
/// than deserialized so this crate needs no JSON dependency of its own.
fn parse_stable_check(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in body.split('"').skip(1).step_by(2) {
        // Keys are versions; values are status words like "latest"/"insecure".
        if part.is_empty()
            || part.len() > 12
            || !part.chars().all(|c| c.is_ascii_digit() || c == '.')
            || !part.contains('.')
        {
            continue;
        }
        if !out.iter().any(|v| v == part) {
            out.push(part.to_string());
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(version_key(v)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_the_stable_check_payload() {
        let body = r#"{
            "1.5.1.3" : "insecure",
            "6.8" : "outdated",
            "6.8.2" : "insecure",
            "6.10.1" : "outdated",
            "7.1" : "latest"
        }"#;
        let v = parse_stable_check(body);
        // Newest first, and 6.10 must outrank 6.8 (a string sort gets this wrong).
        assert_eq!(v, vec!["7.1", "6.10.1", "6.8.2", "6.8", "1.5.1.3"]);
    }

    #[test]
    fn status_words_are_not_mistaken_for_versions() {
        let v = parse_stable_check(r#"{"6.8.2":"latest","x.y":"insecure"}"#);
        assert_eq!(v, vec!["6.8.2"]);
    }
}
