//! The upstream audit: every download WP Pond would offer, asked for.
//!
//! Each runtime is a URL on someone else's server, and those servers change
//! without telling anyone — php.net switched toolchain names, Oracle renamed
//! its Linux tarball, a preview release has a directory and no package. A
//! picker that guesses finds out when a user's download fails. This asks
//! first, for every platform at once, since none of the questions depends on
//! the machine asking.
//!
//! It is not part of `cargo test`: it makes a few thousand HEAD requests. The
//! scheduled workflow `.github/workflows/upstream-audit.yml` runs it weekly,
//! so drift shows up as a failed job rather than as a bug report:
//!
//! ```text
//! cargo test -p wppond-runtime -- --ignored --nocapture upstream_audit
//! ```

use std::collections::BTreeSet;
use std::time::Duration;

use crate::download::{fetch_text, probe_all, Probe};
use crate::versions::{self, parse_semver};
use crate::{apachebundle, candidates, debbundle, mysqlbundle, Manifest, Platform, Tool};

/// Ask about `urls`, once more for any that gave no answer, and record the
/// ones that are gone or could not be reached. Returns how many exist.
fn check(what: &str, urls: &[String], problems: &mut Vec<String>) -> usize {
    let mut answers = probe_all(urls);
    let unsure: Vec<usize> = (0..urls.len())
        .filter(|i| matches!(answers[*i], Probe::Unknown(_)))
        .collect();
    if !unsure.is_empty() {
        let again: Vec<String> = unsure.iter().map(|i| urls[*i].clone()).collect();
        for (i, answer) in unsure.into_iter().zip(probe_all(&again)) {
            answers[i] = answer;
        }
    }
    let mut exist = 0;
    for (url, answer) in urls.iter().zip(&answers) {
        match answer {
            Probe::Exists => exist += 1,
            Probe::Absent => problems.push(format!("{what}: gone: {url}")),
            Probe::Unknown(why) => problems.push(format!("{what}: no answer ({why}): {url}")),
        }
    }
    exist
}

fn row(table: &mut Vec<String>, what: &str, offered: usize, hidden: &[String]) {
    let shown: Vec<&str> = hidden.iter().take(12).map(String::as_str).collect();
    let more = if hidden.len() > shown.len() {
        ", …"
    } else {
        ""
    };
    table.push(format!(
        "{what:<34} offered {offered:>4}   hidden {:>3}  {}{more}",
        hidden.len(),
        shown.join(" ")
    ));
}

#[test]
#[ignore = "asks upstream about every download; run by the scheduled audit"]
fn upstream_audit() {
    let dir = std::env::temp_dir().join(format!("wppond-audit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fresh = Duration::from_secs(0);
    let mut problems: Vec<String> = Vec::new();
    let mut table: Vec<String> = Vec::new();

    // Pinned downloads have no fallback: a row that is gone is a tool that
    // cannot be installed at all.
    let pinned: Vec<String> = Manifest::embedded()
        .specs()
        .iter()
        .map(|s| s.url.clone())
        .collect();
    let n = check("pinned manifest row", &pinned, &mut problems);
    row(&mut table, "pinned manifest rows", n, &[]);

    let mut debs: BTreeSet<String> = BTreeSet::new();
    for version in debbundle::all_versions() {
        debs.extend(debbundle::bundle_for(&version).expect("listed bundle").debs);
    }
    debs.extend(apachebundle::bundle().expect("apache bundle").debs);
    debs.extend(mysqlbundle::EXTRA_DEBS.iter().map(|s| s.to_string()));
    let debs: Vec<String> = debs.into_iter().collect();
    let n = check("pinned package", &debs, &mut problems);
    row(&mut table, "pinned packages (.deb)", n, &[]);

    // PHP: every release in the listing, under the name the installer would
    // use for it.
    for platform in [
        Platform::WindowsX64,
        Platform::WindowsX86,
        Platform::LinuxX64,
    ] {
        let what = format!("PHP {platform:?}");
        // The package bundles are covered above; what is left is the listing.
        let listed: Vec<String> = match versions::php_versions(platform, &dir, fresh) {
            Ok(list) => list
                .into_iter()
                .filter(|v| platform.is_windows() || debbundle::bundle_for(v).is_none())
                .collect(),
            Err(e) => {
                problems.push(format!("{what}: the listing could not be read: {e}"));
                continue;
            }
        };
        let manifest = Manifest::embedded();
        let mut urls = Vec::new();
        for version in &listed {
            if manifest.find(Tool::Php, version, platform).is_some() {
                continue; // pinned, and checked as such
            }
            let Some(mut spec) = candidates(Tool::Php, version, platform).into_iter().next() else {
                problems.push(format!(
                    "{what} {version}: listed, but no download is known"
                ));
                continue;
            };
            if platform.is_windows() {
                match versions::php_archive(platform, version, &dir) {
                    Ok(Some(file)) => spec.url = format!("{}{file}", crate::PHP_WINDOWS_ARCHIVE),
                    other => problems.push(format!("{what} {version}: no archive name: {other:?}")),
                }
            }
            urls.push(spec.url);
        }
        let n = check(&what, &urls, &mut problems);
        row(&mut table, &what, n, &[]);
        if let Some(newest) = listed.first() {
            println!("{what}: newest is {newest}");
        }
    }

    // The databases: what the archives list against what can be downloaded.
    // Hidden releases are expected — previews, and series with no minimal
    // tarball — except at the top: a release newer than everything on offer
    // that cannot be found means upstream has started naming its files some
    // way this build does not know, which is how the two newest MySQL
    // releases went missing.
    for (tool, platform) in [
        (Tool::MariaDb, Platform::LinuxX64),
        (Tool::MariaDb, Platform::WindowsX64),
        (Tool::MariaDb, Platform::WindowsX86),
        (Tool::MySql, Platform::LinuxX64),
        (Tool::MySql, Platform::WindowsX64),
        (Tool::MySql, Platform::WindowsX86),
    ] {
        let what = format!("{tool:?} {platform:?}");
        let listed = match tool {
            Tool::MariaDb => versions::listed_mariadb(platform, &dir, fresh),
            _ => versions::listed_mysql(platform, &dir, fresh),
        };
        let listed = match listed {
            Ok(list) => list,
            Err(e) => {
                problems.push(format!("{what}: the listing could not be read: {e}"));
                continue;
            }
        };
        // A release that gave no answer is asked for again by the next call,
        // so ask twice, and count what is still unanswered as a failure of the
        // audit rather than as a release that is hidden.
        let unanswered = std::cell::RefCell::new(BTreeSet::new());
        let ask = |urls: &[String]| {
            let answers = probe_all(urls);
            for (url, answer) in urls.iter().zip(&answers) {
                if let Probe::Unknown(why) = answer {
                    unanswered.borrow_mut().insert(format!("{url} ({why})"));
                }
            }
            answers
        };
        // No glibc: the question is what exists, not what this runner loads.
        let mut offered = Vec::new();
        for _ in 0..2 {
            unanswered.borrow_mut().clear();
            offered = versions::verify(
                tool,
                platform,
                listed.clone(),
                &dir,
                versions::DEFAULT_TTL,
                None,
                &ask,
            );
            if unanswered.borrow().is_empty() {
                break;
            }
        }
        for url in unanswered.borrow().iter() {
            problems.push(format!("{what}: no answer: {url}"));
        }
        let hidden: Vec<String> = listed
            .iter()
            .filter(|v| !offered.contains(v))
            .cloned()
            .collect();
        row(&mut table, &what, offered.len(), &hidden);
        let Some(newest) = offered.first().map(|v| parse_semver(v)) else {
            problems.push(format!("{what}: nothing on offer could be confirmed"));
            continue;
        };
        for version in &hidden {
            let v = parse_semver(version);
            // MariaDB's `x.y.0` is a preview, published without packages for
            // some platforms; it is superseded, not renamed.
            let preview = tool == Tool::MariaDb && v.2 == 0;
            if v > newest && !preview {
                problems.push(format!(
                    "{what} {version}: newer than anything on offer, and not found under any \
                     name the installer tries"
                ));
            }
        }
    }

    // WordPress: every release has a tarball, or failing that a zip.
    match fetch_text("https://api.wordpress.org/core/stable-check/1.0/") {
        Ok(body) => {
            let releases: BTreeSet<String> = body
                .split('"')
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 12
                        && s.contains('.')
                        && s.chars().all(|c| c.is_ascii_digit() || c == '.')
                })
                .map(str::to_string)
                .collect();
            let releases: Vec<String> = releases.into_iter().collect();
            let url = |v: &String, ext: &str| format!("https://wordpress.org/wordpress-{v}.{ext}");
            let tarballs: Vec<String> = releases.iter().map(|v| url(v, "tar.gz")).collect();
            let answers = probe_all(&tarballs);
            let zip_only: Vec<String> = releases
                .iter()
                .zip(&answers)
                .filter(|(_, a)| **a != Probe::Exists)
                .map(|(v, _)| v.clone())
                .collect();
            let zips: Vec<String> = zip_only.iter().map(|v| url(v, "zip")).collect();
            let n = check("WordPress", &zips, &mut problems);
            row(
                &mut table,
                "WordPress",
                releases.len() - zip_only.len() + n,
                &[],
            );
            if !zip_only.is_empty() {
                println!("WordPress: zip only: {}", zip_only.join(" "));
            }
        }
        Err(e) => problems.push(format!(
            "WordPress: the release list could not be read: {e}"
        )),
    }

    let _ = std::fs::remove_dir_all(&dir);
    println!("\n{}", table.join("\n"));
    assert!(
        problems.is_empty(),
        "{} problem(s) upstream:\n  {}",
        problems.len(),
        problems.join("\n  ")
    );
}
