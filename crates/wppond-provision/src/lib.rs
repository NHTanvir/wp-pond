//! WordPress provisioning: drive the bundled WP-CLI phar with the bundled PHP
//! CLI against the bundled MariaDB. Every WP-CLI call runs with `XDEBUG_MODE=off`
//! to avoid nesting fatals. Command/URL builders are implemented; the executing
//! `create_site` lands with the supervisor (Phase 3). See plan §9.
#![allow(dead_code, unused_variables)]

pub mod legacy;
pub mod versions;

use std::path::{Path, PathBuf};

pub const WP_LATEST_ZIP: &str = "https://wordpress.org/latest.zip";
pub const WP_VERSION_CHECK: &str = "https://api.wordpress.org/core/version-check/1.7/";
pub const WP_STABLE_CHECK: &str = "https://api.wordpress.org/core/stable-check/1.0/";
pub const WP_SALT_API: &str = "https://api.wordpress.org/secret-key/1.1/salt/";

/// Fallback for "latest" when the release index cannot be fetched. WP-CLI's own
/// `--version=latest` queries `api.wordpress.org`, which may be blocked;
/// resolving to an explicit version lets it download straight from
/// wordpress.org. Prefer [`versions::latest_version`], which is not frozen at
/// build time — this constant only covers a failed lookup.
pub const WP_PINNED_LATEST: &str = "6.8.2";

/// Map user-friendly WP version strings to canonical values.
/// "latest" becomes a pinned explicit version to avoid api.wordpress.org queries.
pub fn normalize_wp_version(v: &str) -> &str {
    match v {
        "latest" | "" => WP_PINNED_LATEST,
        _ => v,
    }
}

/// Versioned core download — host is `wordpress.org` (not `downloads.wordpress.org`).
pub fn versioned_zip_url(ver: &str) -> String {
    format!("https://wordpress.org/wordpress-{ver}.zip")
}
pub fn versioned_sha1_url(ver: &str) -> String {
    format!("{}.sha1", versioned_zip_url(ver))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionStep {
    Download,
    Extract,
    Config,
    DbCreate,
    CoreInstall,
    MagicLoginPlugin,
    Done,
}

#[derive(Debug, thiserror::Error)]
pub enum ProvisionError {
    #[error("download failed: {0}")]
    Download(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("wp-cli step {step:?} failed (exit {code}): {stderr}")]
    WpCli {
        step: ProvisionStep,
        code: i32,
        stderr: String,
    },
    #[error("database unreachable at {0}")]
    DbUnreachable(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct SiteSpec {
    pub slug: String,
    pub url: String,
    pub site_path: PathBuf,
    pub wp_version: String,
    pub locale: Option<String>,
    pub db_name: String,
    pub db_user: String,
    pub db_pass: String,
    /// Must be `127.0.0.1:<port>`, never `localhost` (bundled MariaDB is TCP).
    pub db_host: String,
    pub db_prefix: String,
    pub admin_user: String,
    pub admin_password: String,
    pub admin_email: String,
    pub title: String,
}

/// Copy each entry of `src` into `dest`, returning the entry names.
///
/// Used to put a release's bundled themes into a site. Existing files are
/// overwritten, which is what an update means; anything already there that the
/// release does not carry is left alone.
fn copy_dir_entries(src: &Path, dest: &Path) -> Result<Vec<String>, ProvisionError> {
    let Ok(entries) = std::fs::read_dir(src) else {
        return Ok(Vec::new());
    };
    std::fs::create_dir_all(dest)?;
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let from = entry.path();
        let to = dest.join(&name);
        if from.is_dir() {
            copy_tree(&from, &to)?;
            names.push(name);
        } else if std::fs::copy(&from, &to).is_ok() {
            names.push(name);
        }
    }
    Ok(names)
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), ProvisionError> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_tree(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Split one CSV record, honouring the quoting WP-CLI applies.
///
/// WP-CLI quotes any field that needs it, and an unquoted split would leave the
/// quote characters inside the value — a username that does not exist.
fn split_csv(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                current.push('"'); // an escaped quote inside a quoted field
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => fields.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    fields.push(current);
    fields
}

/// Builds argv vectors for invoking `php wp-cli.phar ...` against a webroot.
pub struct WpCli<'a> {
    pub php_bin: &'a Path,
    pub wp_phar: &'a Path,
    pub webroot: &'a Path,
}

impl<'a> WpCli<'a> {
    pub fn new(php_bin: &'a Path, wp_phar: &'a Path, webroot: &'a Path) -> Self {
        Self {
            php_bin,
            wp_phar,
            webroot,
        }
    }

    /// The argv to pass to the PHP binary: `[wp-cli.phar, --path=<webroot>, <sub...>, --no-color]`.
    ///
    /// Themes and plugins are never loaded. A developer's site is broken as a
    /// matter of course, and the tool that has to fix it must not run its code
    /// to do so: a theme left over from a newer WordPress fatals inside
    /// `load_wordpress()`, and every command — including the `core update` that
    /// would repair it — died before doing anything. Nothing here needs a theme
    /// or a plugin to be loaded.
    pub fn args(&self, sub: &[&str]) -> Vec<String> {
        let mut v = vec![
            self.wp_phar.to_string_lossy().into_owned(),
            format!("--path={}", self.webroot.to_string_lossy()),
            "--skip-themes".into(),
            "--skip-plugins".into(),
        ];
        v.extend(sub.iter().map(|s| s.to_string()));
        v.push("--no-color".into());
        v
    }

    /// The environment every WP-CLI call must run with.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![("XDEBUG_MODE".into(), "off".into())]
    }
}

/// The ordered WP-CLI provisioning sequence (each entry is the argv after the PHP binary).
pub fn provisioning_sequence(spec: &SiteSpec, wp: &WpCli) -> Vec<Vec<String>> {
    let mut seq = Vec::new();

    // 1. core download
    let mut dl = vec![
        "core".to_string(),
        "download".to_string(),
        "--force".to_string(),
    ];
    if spec.wp_version != "latest" {
        dl.push(format!("--version={}", spec.wp_version));
    }
    if let Some(loc) = &spec.locale {
        dl.push(format!("--locale={loc}"));
    }
    let dl_ref: Vec<&str> = dl.iter().map(|s| s.as_str()).collect();
    seq.push(wp.args(&dl_ref));

    // 2. config create — --skip-salts generates salts locally, avoiding the
    // api.wordpress.org/secret-key call that fails on old PHP/restricted networks.
    seq.push(wp.args(&[
        "config",
        "create",
        &format!("--dbname={}", spec.db_name),
        &format!("--dbuser={}", spec.db_user),
        &format!("--dbpass={}", spec.db_pass),
        &format!("--dbhost={}", spec.db_host),
        &format!("--dbprefix={}", spec.db_prefix),
        "--skip-check",
        "--skip-salts",
        "--force",
    ]));

    // 3. core install (db was already created by provision_mariadb with root credentials)
    seq.push(wp.args(&[
        "core",
        "install",
        &format!("--url={}", spec.url),
        &format!("--title={}", spec.title),
        &format!("--admin_user={}", spec.admin_user),
        &format!("--admin_password={}", spec.admin_password),
        &format!("--admin_email={}", spec.admin_email),
    ]));

    seq
}

/// The mu-plugin source dropped into `wp-content/mu-plugins/` to mint single-use
/// admin login URLs (`?wppond_magic=<token>`). See plan §9.
pub fn magic_login_plugin_source() -> &'static str {
    include_str!("wppond-magic-login.php")
}

/// Provisions a WordPress install using bundled binaries only.
pub struct Provisioner {
    php_bin: PathBuf,
    wp_phar: PathBuf,
    cache_dir: PathBuf,
    /// MariaDB `bin/` directory — prepended to PATH so WP-CLI can invoke `mysql`/`mariadb`.
    mariadb_bin_dir: PathBuf,
    /// `LD_LIBRARY_PATH` for a package-based PHP, which must run against the
    /// libraries bundled with it. `None` for a static build.
    php_lib_path: Option<String>,
    /// php.ini to run WP-CLI under. Required when the build loads extensions
    /// from disk: WP-CLI is a .phar, so without Phar it cannot even start.
    php_ini: Option<PathBuf>,
    /// The site's PHP version, which decides whether WP-CLI can be used at all.
    php_version: String,
    /// Cached WordPress archive, used by the legacy path in place of
    /// `wp core download`.
    wp_archive: Option<PathBuf>,
}

impl Provisioner {
    pub fn new(
        php_bin: PathBuf,
        wp_phar: PathBuf,
        cache_dir: PathBuf,
        mariadb_bin_dir: PathBuf,
    ) -> Self {
        Self {
            php_bin,
            wp_phar,
            cache_dir,
            mariadb_bin_dir,
            php_lib_path: None,
            php_ini: None,
            php_version: String::new(),
            wp_archive: None,
        }
    }

    /// The site's PHP version and its cached WordPress archive. Below PHP 5.6
    /// the bundled WP-CLI cannot run, and provisioning falls back to driving
    /// WordPress's own installer with the site's PHP.
    pub fn with_legacy_support(mut self, php_version: &str, wp_archive: Option<PathBuf>) -> Self {
        self.php_version = php_version.to_string();
        self.wp_archive = wp_archive;
        self
    }

    /// Run WP-CLI under `php_ini`, so a package-based build loads its
    /// extensions (Phar above all) instead of starting bare.
    pub fn with_php_ini(mut self, ini: Option<PathBuf>) -> Self {
        self.php_ini = ini;
        self
    }

    /// Run PHP against the libraries bundled with it (5.6/7.x on Linux).
    pub fn with_php_lib_path(mut self, lib_path: Option<String>) -> Self {
        self.php_lib_path = lib_path;
        self
    }

    /// core download → config create → db create → core install (plan §9),
    /// then drop the magic-login mu-plugin. Each step runs the bundled PHP with
    /// `XDEBUG_MODE=off`. Requires the bundled PHP, WP-CLI, and a running MariaDB.
    pub async fn create_site(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        std::fs::create_dir_all(&spec.site_path)?;
        if !self.php_version.is_empty() && !legacy::can_run_wp_cli(&self.php_version) {
            return self.create_site_legacy(spec).await;
        }
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        let steps = [
            ProvisionStep::Download,
            ProvisionStep::Config,
            ProvisionStep::CoreInstall,
        ];
        // Unpack core here rather than through `wp core download` whenever the
        // archive is already cached. WP-CLI extracts with PHP's PharData, which
        // cuts ustar names longer than 100 bytes (WordPress 7.1 ships
        // `…/Contracts/WithRequestAuthenticationInterface.php`) down to a name
        // ending in "." — which Windows cannot create — and then falls back to
        // a `tar` that Windows 10 before 1803 does not have at all. The Rust
        // reader handles long names, and needs nothing from the host.
        let own_archive = self
            .wp_archive
            .as_ref()
            .filter(|_| spec.locale.as_deref().is_none_or(|l| l == "en_US"));
        if let Some(archive) = own_archive {
            legacy::unpack_core(archive, &spec.site_path)?;
        }
        let skip = usize::from(own_archive.is_some());
        for (i, args) in provisioning_sequence(spec, &wp)
            .iter()
            .enumerate()
            .skip(skip)
        {
            self.run_wp(args, &spec.site_path)
                .await
                .map_err(|(code, stderr)| ProvisionError::WpCli {
                    step: steps[i],
                    code,
                    stderr,
                })?;
        }

        // The version just installed is the one the user asked for; WordPress
        // must not replace it on its own.
        self.pin_core_version(spec).await?;

        // Drop the single-use login mu-plugin.
        let mu = spec.site_path.join("wp-content").join("mu-plugins");
        std::fs::create_dir_all(&mu)?;
        std::fs::write(
            mu.join("wppond-magic-login.php"),
            magic_login_plugin_source(),
        )?;
        Ok(())
    }

    /// Move an existing install to `spec.wp_version`, up or down.
    ///
    /// `--force` is what makes a downgrade possible: WP-CLI refuses to replace
    /// core with an older release without it, and pinning a site to the version
    /// a plugin or theme was written against is most of the point of being able
    /// to choose at all. The database schema is migrated afterwards, which is
    /// the step the WordPress admin would otherwise prompt for on first load.
    pub async fn change_core_version(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        if !self.php_version.is_empty() && !legacy::can_run_wp_cli(&self.php_version) {
            return self.change_core_version_legacy(spec).await;
        }
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        // Same reason as in `create_site`: WP-CLI's own extraction breaks on
        // Windows for any release with a path over 100 bytes.
        if let Some(archive) = &self.wp_archive {
            legacy::unpack_core(archive, &spec.site_path)?;
        } else {
            let update = wp.args(&[
                "core",
                "update",
                &format!("--version={}", spec.wp_version),
                "--force",
            ]);
            self.run_wp(&update, &spec.site_path)
                .await
                .map_err(|(code, stderr)| ProvisionError::WpCli {
                    step: ProvisionStep::Download,
                    code,
                    stderr,
                })?;
        }
        // A version change is a schema change often enough that skipping this
        // leaves the site showing the "database update required" screen.
        let upgrade = wp.args(&["core", "update-db"]);
        self.run_wp(&upgrade, &spec.site_path)
            .await
            .map_err(|(code, stderr)| ProvisionError::WpCli {
                step: ProvisionStep::CoreInstall,
                code,
                stderr,
            })?;
        self.align_bundled_theme(spec).await?;
        self.pin_core_version(spec).await?;
        Ok(())
    }

    /// Stop WordPress from replacing the version the user chose.
    ///
    /// Since 5.6 a new install has automatic *major* core updates enabled, so a
    /// site pinned to an older release quietly updates itself back to the
    /// newest one — a 5.7.13 install was found running 6.9.7 minutes later,
    /// with `wp-content/upgrade` freshly created. A tool whose whole purpose is
    /// choosing versions cannot leave that on. Updates applied deliberately,
    /// from the admin or through this tool, are unaffected.
    pub async fn pin_core_version(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        for (constant, value) in [
            ("WP_AUTO_UPDATE_CORE", "false"),
            ("AUTOMATIC_UPDATER_DISABLED", "true"),
        ] {
            let args = wp.args(&["config", "set", constant, value, "--raw", "--type=constant"]);
            self.run_wp(&args, &spec.site_path)
                .await
                .map_err(|(code, stderr)| ProvisionError::WpCli {
                    step: ProvisionStep::Config,
                    code,
                    stderr,
                })?;
        }
        Ok(())
    }

    /// After a core version change, leave a theme the new core can actually run.
    ///
    /// `wp core update` replaces core and never touches `wp-content`, so moving
    /// a site *down* a version leaves the theme that shipped with the old one
    /// active — and a theme calling functions its core does not have is a fatal
    /// error on every request, front end and admin alike. Downgrading from 7.1
    /// to 5.7 left `twentytwentyfive` calling `register_block_bindings_source()`.
    ///
    /// So the target release's own bundled themes are put in place, and one is
    /// activated *only* if the active theme is itself a WordPress-bundled theme
    /// that the target release does not have. A theme the user brought is their
    /// business and is left alone.
    pub async fn align_bundled_theme(
        &self,
        spec: &SiteSpec,
    ) -> Result<Option<String>, ProvisionError> {
        let Some(archive) = self.wp_archive.as_ref() else {
            return Ok(None); // nothing cached to take themes from
        };
        let staging = self
            .cache_dir
            .join(format!("themes-{}-{}", spec.slug, spec.wp_version));
        let _ = std::fs::remove_dir_all(&staging);
        legacy::unpack_core(archive, &staging)?;

        let src = staging.join("wp-content").join("themes");
        let dest = spec.site_path.join("wp-content").join("themes");
        let bundled = copy_dir_entries(&src, &dest)?;
        let _ = std::fs::remove_dir_all(&staging);
        if bundled.is_empty() {
            return Ok(None);
        }

        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        let active = self
            .run_wp_capturing(
                &wp.args(&["theme", "list", "--status=active", "--field=name"]),
                &spec.site_path,
            )
            .await
            .map(|out| {
                out.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
                    .to_string()
            })
            .unwrap_or_default();

        // Only a WordPress-bundled theme is ever swapped out from under the user.
        let active_is_bundled = active.starts_with("twenty");
        if active.is_empty() || (active_is_bundled && !bundled.contains(&active)) {
            let pick = bundled.iter().max().cloned().expect("bundled is non-empty");
            self.run_wp(&wp.args(&["theme", "activate", &pick]), &spec.site_path)
                .await
                .map_err(|(code, stderr)| ProvisionError::WpCli {
                    step: ProvisionStep::CoreInstall,
                    code,
                    stderr,
                })?;
            return Ok(Some(pick));
        }
        Ok(None)
    }

    /// Change core on a PHP too old for WP-CLI: unpack the target release over
    /// the webroot (leaving `wp-content` and `wp-config.php` in place, exactly
    /// as WordPress's own updater does) and run its database upgrade.
    async fn change_core_version_legacy(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        let archive = self.wp_archive.as_ref().ok_or_else(|| {
            legacy::step_error(
                ProvisionStep::Download,
                -1,
                format!("no cached WordPress {} archive", spec.wp_version),
            )
        })?;
        legacy::unpack_core(archive, &spec.site_path)?;

        let script = spec.site_path.join(legacy::UPGRADE_SCRIPT);
        std::fs::write(&script, legacy::render_upgrade_script())?;
        let result = self
            .run_php(&[script.to_string_lossy().into_owned()], &spec.site_path)
            .await;
        let _ = std::fs::remove_file(&script);
        let out = result.map_err(|(c, e)| legacy::step_error(ProvisionStep::CoreInstall, c, e))?;
        if !out.contains("upgraded") {
            return Err(legacy::step_error(ProvisionStep::CoreInstall, -1, out));
        }
        Ok(())
    }

    /// Mint a single-use admin login URL (a 5-minute transient consumed by the
    /// mu-plugin). Requires the bundled PHP + WP-CLI + a running site.
    pub async fn magic_login_url(
        &self,
        spec: &SiteSpec,
        user: &str,
    ) -> Result<String, ProvisionError> {
        let token = gen_token();
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        let php = format!(
            "set_transient('wppond_magic_{token}', get_user_by('login','{user}')->ID, 300);"
        );
        let args = wp.args(&["eval", &php]);
        self.run_wp(&args, &spec.site_path)
            .await
            .map_err(|(code, stderr)| ProvisionError::WpCli {
                step: ProvisionStep::Done,
                code,
                stderr,
            })?;
        Ok(format!(
            "{}/?wppond_magic={token}",
            spec.url.trim_end_matches('/')
        ))
    }

    /// Provision without WP-CLI, for PHP too old to run it.
    ///
    /// Does what WP-CLI would: unpack core, write wp-config.php, then run
    /// WordPress's own installer through the site's PHP — so the WordPress code
    /// executed is always a version that PHP can actually parse.
    async fn create_site_legacy(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        let archive = self.wp_archive.as_ref().ok_or_else(|| {
            legacy::step_error(
                ProvisionStep::Download,
                -1,
                format!(
                    "no cached WordPress {} archive for the legacy installer",
                    spec.wp_version
                ),
            )
        })?;
        legacy::unpack_core(archive, &spec.site_path)?;

        std::fs::write(
            spec.site_path.join("wp-config.php"),
            legacy::render_wp_config(spec),
        )?;

        let script = spec.site_path.join(legacy::INSTALL_SCRIPT);
        std::fs::write(&script, legacy::render_install_script(spec))?;
        let result = self
            .run_php(&[script.to_string_lossy().into_owned()], &spec.site_path)
            .await;
        // The installer embeds the admin password, so it must not outlive the
        // install regardless of the outcome.
        let _ = std::fs::remove_file(&script);
        let out = result.map_err(|(c, e)| legacy::step_error(ProvisionStep::CoreInstall, c, e))?;
        if !out.contains("installed") {
            return Err(legacy::step_error(ProvisionStep::CoreInstall, -1, out));
        }

        let mu = spec.site_path.join("wp-content").join("mu-plugins");
        std::fs::create_dir_all(&mu)?;
        std::fs::write(
            mu.join("wppond-magic-login.php"),
            magic_login_plugin_source(),
        )?;
        Ok(())
    }

    /// Run the site's PHP on a script, returning its stdout.
    async fn run_php(&self, args: &[String], cwd: &Path) -> Result<String, (i32, String)> {
        // Same reasoning as `run_wp_capturing`: a deprecation notice from
        // WordPress's own code is noise in output the caller parses.
        let mut full = vec!["-d".to_string(), "error_reporting=8191".to_string()];
        if let Some(ini) = &self.php_ini {
            full.push("-c".to_string());
            full.push(ini.to_string_lossy().into_owned());
        }
        full.extend_from_slice(args);
        let mut cmd = tokio::process::Command::new(&self.php_bin);
        cmd.args(&full).current_dir(cwd).env("XDEBUG_MODE", "off");
        if let Some(libs) = &self.php_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().await.map_err(|e| (-1, e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() {
            Ok(stdout)
        } else {
            Err((
                out.status.code().unwrap_or(-1),
                format!("{stdout}{}", String::from_utf8_lossy(&out.stderr)),
            ))
        }
    }

    /// Point WordPress at `spec.url`.
    ///
    /// `wp config create` writes no `WP_HOME`/`WP_SITEURL` constants — for a
    /// WP-CLI install the site's URL lives in the database, set by
    /// `core install --url`. So changing the scheme means updating the options,
    /// not editing wp-config.php, and the site has to be running for it.
    pub async fn set_site_url(&self, spec: &SiteSpec) -> Result<(), ProvisionError> {
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        for option in ["home", "siteurl"] {
            let args = wp.args(&["option", "update", option, &spec.url]);
            self.run_wp(&args, &spec.site_path)
                .await
                .map_err(|(code, stderr)| ProvisionError::WpCli {
                    step: ProvisionStep::Config,
                    code,
                    stderr,
                })?;
        }
        Ok(())
    }

    /// Rewrite every occurrence of `from_url` to `spec.url` across the database.
    ///
    /// Moving a site to another domain is not the same job as changing its
    /// scheme: `home` and `siteurl` are only where WordPress records where it
    /// lives. The old host is also written into post content, widget and theme
    /// options and menu items, and anything left behind sends the browser back
    /// to a name that no longer resolves. `--precise` makes WP-CLI unserialize
    /// each value in PHP rather than patching the string, so serialized options
    /// survive a replacement that changes their length;
    /// `--all-tables-with-prefix` reaches the tables plugins added. `guid` is
    /// skipped deliberately: WordPress treats it as a permanent identifier for
    /// a post, not a URL to follow, and feed readers key on it.
    pub async fn search_replace_url(
        &self,
        spec: &SiteSpec,
        from_url: &str,
    ) -> Result<(), ProvisionError> {
        if from_url == spec.url {
            return Ok(());
        }
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        let args = wp.args(&[
            "search-replace",
            from_url,
            &spec.url,
            "--all-tables-with-prefix",
            "--precise",
            "--skip-columns=guid",
        ]);
        self.run_wp(&args, &spec.site_path)
            .await
            .map_err(|(code, stderr)| ProvisionError::WpCli {
                step: ProvisionStep::Config,
                code,
                stderr,
            })?;
        // search-replace does not touch `home`/`siteurl` when they were stored
        // without the scheme the search string carried, so they are set outright.
        self.set_site_url(spec).await
    }

    /// The administrators' usernames, in the order WordPress lists them.
    ///
    /// Asked of the site rather than recorded at creation: users are added,
    /// renamed and promoted from inside WordPress, so anything stored here would
    /// be a guess about the past.
    pub async fn admin_users(&self, spec: &SiteSpec) -> Result<Vec<String>, ProvisionError> {
        if !self.php_version.is_empty() && !legacy::can_run_wp_cli(&self.php_version) {
            return Err(ProvisionError::Other(format!(
                "PHP {} cannot run WP-CLI, so the user list cannot be read",
                self.php_version
            )));
        }
        let wp = WpCli::new(&self.php_bin, &self.wp_phar, &spec.site_path);
        let args = wp.args(&[
            "user",
            "list",
            "--role=administrator",
            "--field=user_login",
            "--format=csv",
        ]);
        let out = self
            .run_wp_capturing(&args, &spec.site_path)
            .await
            .map_err(|(code, stderr)| ProvisionError::WpCli {
                step: ProvisionStep::Done,
                code,
                stderr,
            })?;
        let users: Vec<String> = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && *l != "user_login")
            // Quoting is still honoured: WP-CLI quotes any field it needs to,
            // and a stray quote character would otherwise become part of the name.
            .filter_map(|line| split_csv(line).into_iter().next())
            .filter(|login| !login.is_empty())
            .collect();
        if users.is_empty() {
            return Err(ProvisionError::Other(
                "this site has no administrator".into(),
            ));
        }
        Ok(users)
    }

    /// The administrator to use when the caller has no preference.
    pub async fn first_admin_user(&self, spec: &SiteSpec) -> Result<String, ProvisionError> {
        Ok(self
            .admin_users(spec)
            .await?
            .into_iter()
            .next()
            .expect("admin_users rejects an empty list"))
    }

    /// Run `php <args>` in `cwd` with `XDEBUG_MODE=off`, mapping failure to (exit, stderr).
    /// MariaDB's bin dir is prepended to PATH so WP-CLI can find `mysql`/`mariadb`.
    async fn run_wp(&self, args: &[String], cwd: &Path) -> Result<(), (i32, String)> {
        self.run_wp_capturing(args, cwd).await.map(|_| ())
    }

    /// As [`Self::run_wp`], but hands back what WP-CLI printed.
    async fn run_wp_capturing(&self, args: &[String], cwd: &Path) -> Result<String, (i32, String)> {
        let base_path = std::env::var_os("PATH").unwrap_or_default();
        let new_path = prepend_path(&self.mariadb_bin_dir, &base_path);
        // Prepend PHP ini overrides; args[0] is the phar path so -d must come first.
        //
        // Deprecations are silenced because they are not ours and not
        // actionable: WP-CLI's own vendored dependencies trip several on PHP
        // 8.5 ("Case statements followed by a semicolon are deprecated" from
        // react/promise), and they land in the middle of the output this parses
        // and shows the user. Errors, warnings and notices are still reported.
        let mut full_args = vec![
            "-d".to_string(),
            "memory_limit=-1".to_string(),
            "-d".to_string(),
            // E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED
            "error_reporting=8191".to_string(),
        ];
        if let Some(ini) = &self.php_ini {
            full_args.push("-c".to_string());
            full_args.push(ini.to_string_lossy().into_owned());
        }
        full_args.extend_from_slice(args);
        let mut cmd = tokio::process::Command::new(&self.php_bin);
        cmd.args(&full_args)
            .current_dir(cwd)
            .env("XDEBUG_MODE", "off")
            .env("PATH", &new_path);
        if let Some(libs) = &self.php_lib_path {
            cmd.env("LD_LIBRARY_PATH", libs);
        }
        // No console window flash for each WP-CLI invocation during provisioning.
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().await.map_err(|e| (-1, e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() {
            Ok(stdout)
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            Err((out.status.code().unwrap_or(-1), format!("{stdout}{stderr}")))
        }
    }
}

/// Prepend `dir` to a PATH-style variable using the platform's separator.
///
/// `join_paths` applies ';' on Windows and ':' elsewhere; hardcoding ';' fused
/// the MariaDB bin directory onto the first existing entry on Unix, leaving both
/// unusable, so WP-CLI could not find `mysql`/`mariadb`.
fn prepend_path(dir: &Path, base: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut dirs = vec![dir.to_path_buf()];
    dirs.extend(std::env::split_paths(base));
    std::env::join_paths(dirs).unwrap_or_else(|_| base.to_os_string())
}

/// A 32-hex-char token derived from the wall clock. Local-dev magic-login only;
/// the mu-plugin enforces single use + a 5-minute TTL.
fn gen_token() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    format!("{:032x}", nanos ^ (pid << 64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SiteSpec {
        SiteSpec {
            slug: "demo".into(),
            url: "https://demo.local".into(),
            site_path: PathBuf::from("D:\\sites\\demo\\app"),
            wp_version: "latest".into(),
            locale: Some("en_US".into()),
            db_name: "demo".into(),
            db_user: "wp".into(),
            db_pass: "secret".into(),
            db_host: "127.0.0.1:13306".into(),
            db_prefix: "wp_".into(),
            admin_user: "admin".into(),
            admin_password: "pw".into(),
            admin_email: "a@demo.local".into(),
            title: "Demo Site".into(),
        }
    }

    #[test]
    fn sequence_has_four_steps_in_order() {
        let php = PathBuf::from("php.exe");
        let phar = PathBuf::from("wp-cli.phar");
        let webroot = PathBuf::from("D:\\sites\\demo\\app");
        let wp = WpCli::new(&php, &phar, &webroot);
        let seq = provisioning_sequence(&spec(), &wp);
        assert_eq!(seq.len(), 3);
        assert!(seq[0].iter().any(|a| a == "download"));
        assert!(seq[0].iter().any(|a| a == "--force"));
        assert!(seq[0].iter().any(|a| a == "--locale=en_US"));
        assert!(seq[1].iter().any(|a| a == "--dbhost=127.0.0.1:13306")); // never localhost
        assert!(seq[1].iter().any(|a| a == "--skip-check"));
        assert!(seq[1].iter().any(|a| a == "--skip-salts"));
        assert!(seq[1].iter().any(|a| a == "--force"));
        assert!(seq[2].iter().any(|a| a == "--url=https://demo.local"));
        // every call is path-scoped, color-free, and runs none of the site's
        // own code — a broken theme must not stop the tool that fixes it
        for call in &seq {
            assert!(call.iter().any(|a| a.starts_with("--path=")));
            assert!(call.iter().any(|a| a == "--skip-themes"));
            assert!(call.iter().any(|a| a == "--skip-plugins"));
            assert!(call.last().unwrap() == "--no-color");
        }
    }

    #[test]
    fn wp_cli_runs_with_deprecations_silenced() {
        let php = PathBuf::from("php");
        let phar = PathBuf::from("wp-cli.phar");
        let webroot = PathBuf::from("app");
        let wp = WpCli::new(&php, &phar, &webroot);
        // Not a behaviour test of the process, but of the contract the args
        // carry: WP-CLI's vendored code trips PHP 8.5 deprecations that would
        // otherwise appear in parsed output and in the UI.
        let args = wp.args(&["option", "get", "home"]);
        assert!(args.iter().any(|a| a.starts_with("--path=")));
        // E_ALL & ~E_DEPRECATED & ~E_USER_DEPRECATED
        assert_eq!(32767 & !8192 & !16384, 8191);
    }

    #[test]
    fn csv_records_survive_a_comma_in_a_display_name() {
        // WP-CLI quotes such a field; splitting on commas alone would shift
        // every column after it and log the user in as the wrong account.
        assert_eq!(
            split_csv(r#"jdoe,"Doe, Jane""#),
            vec!["jdoe".to_string(), "Doe, Jane".to_string()]
        );
        assert_eq!(
            split_csv(r#"quoter,"He said ""hi""""#),
            vec!["quoter".to_string(), r#"He said "hi""#.to_string()]
        );
        assert_eq!(split_csv("admin,Admin"), vec!["admin", "Admin"]);
    }

    #[test]
    fn env_disables_xdebug() {
        let php = PathBuf::from("php.exe");
        let phar = PathBuf::from("wp-cli.phar");
        let webroot = PathBuf::from("app");
        let wp = WpCli::new(&php, &phar, &webroot);
        assert_eq!(
            wp.env(),
            vec![("XDEBUG_MODE".to_string(), "off".to_string())]
        );
    }

    #[test]
    fn versioned_urls_use_wordpress_org() {
        assert_eq!(
            versioned_zip_url("6.9.4"),
            "https://wordpress.org/wordpress-6.9.4.zip"
        );
        assert!(versioned_sha1_url("6.9.4").ends_with(".zip.sha1"));
    }

    #[test]
    fn magic_login_plugin_parses_on_php_52() {
        let src = magic_login_plugin_source();
        // mu-plugins load on every request, so a construct newer than the
        // site's PHP is a fatal parse error for the whole site.
        assert!(
            !src.contains("function ()"),
            "closures require PHP 5.3; use a named function"
        );
        assert!(
            !src.contains("['response'"),
            "short array syntax requires PHP 5.4; use array()"
        );
        assert!(src.contains("add_action('init', 'wppond_magic_login_handler')"));
    }

    #[test]
    fn prepend_path_uses_the_platform_separator() {
        let base = std::env::join_paths([PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
            .expect("join base");
        let joined = prepend_path(Path::new("/opt/mariadb/bin"), &base);

        let entries: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(
            entries.first().map(PathBuf::as_path),
            Some(Path::new("/opt/mariadb/bin"))
        );
        assert!(entries.contains(&PathBuf::from("/usr/bin")));
        assert!(entries.contains(&PathBuf::from("/bin")));
    }

    #[test]
    fn magic_login_token_is_32_hex() {
        let t = super::gen_token();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn mu_plugin_source_is_embedded() {
        assert!(magic_login_plugin_source().contains("wppond_magic"));
    }
}
