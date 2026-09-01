# Work in progress — session of 2026-08-31

Four problems were reported: a created site (`qqq.local`) does not load, there is
no way to change a created site's WordPress version, no way to change its
database, no way to change its web server, and the PHP switch does not take
effect. This file records what was diagnosed, what has been built, and what is
left.

---

## 1. Why `https://qqq.local/` shows DNS_PROBE_FINISHED_NXDOMAIN

Three independent causes, all confirmed on this machine:

1. **The privileged helper was never installed.** `wppond-app` looks for
   `wppond-helper` next to its own executable; only `~/.local/bin/wppond-app`
   existed. Every hosts-file update therefore failed with "could not launch
   helper", and the failure was swallowed by a `tracing::warn!`.
2. **Nothing elevates the helper on Linux.** On Windows its embedded
   `requireAdministrator` manifest raises the UAC prompt at launch; on Linux a
   plain spawn runs as the user and `/etc/hosts` writes fail with EACCES.
3. **The front proxy can never bind 80/443.** `net.ipv4.ip_unprivileged_port_start`
   is 1024, so the app's bind test failed with EACCES — which the router treated
   as "ports occupied" and silently downgraded to localhost mode, starting no
   proxy at all while the UI kept advertising `https://qqq.local`.

Also found: **WordPress was never installed into the site's database.** The
`qqq` schema held only `db.opt` — `wp core install` had failed during creation,
so every request redirected to `/wp-admin/install.php`. Re-running the install
with the bundled PHP 8.5.7 + WP-CLI succeeded, and the tables now exist.

## 2. Why the PHP-version switch appeared to do nothing

`Supervisor::start` spawned the process and then waited for its readiness
condition — "something is accepting on this port". A service left over from an
earlier app run satisfies that condition, so when the switch stopped the site
(the supervisor's in-memory registry is empty after a restart, so nothing was
actually stopped), the newly spawned PHP died instantly on "address in use"
while the *old* PHP kept serving. Start reported success, the UI showed the new
version, and the site still ran the old one. `sites/qqq/logs/nginx-error.log`
has the matching `bind() to 127.0.0.1:10000 failed (98: Address in use)`.

---

## 3. Done in this session (compiles, `cargo test --workspace` green, clippy clean)

### Reachability
- `crates/wppond-app/src/elevate.rs` (new): finds the helper (`WPPOND_HELPER`,
  next to the exe, `libexec/`, `PATH`) and runs it elevated — `pkexec` (GUI
  password prompt via the desktop's polkit agent), else passwordless `sudo`,
  else an error carrying the exact command to run by hand.
- `crates/wppond-app/src/access.rs` (new): inspect / repair / best-effort ensure
  of everything a site needs to load — hosts entry, name resolution, front proxy
  on 443, backend up. New commands `site_access` and `fix_site_access`.
- Helper: new `allow-port-bind --exe <path>` action granting
  `CAP_NET_BIND_SERVICE` to the bundled nginx (so the app stays unprivileged);
  a real `geteuid` check on Unix instead of the always-`Ok` stub; DNS-cache
  flush after hosts edits on Linux (`resolvectl`) and macOS.
- Helper: `validate_cert_file` required both a `codexpert` *and* a `wppond` path
  component, which is Windows-only — it rejected every Linux path, so
  "Trust certificate" could not have worked. Now keyed on the `wppond`
  component, which holds on all platforms.
- Router: `probe_port` distinguishes EACCES from EADDRINUSE; a spawned master is
  now waited on until it actually accepts on 443 and its error-log tail is
  reported when it dies; a stale master from an earlier run is asked to quit
  before the mode is decided; the generated conf names its own `error_log` and
  `pid`.
- UI: a banner in the site detail view listing exactly what is missing, with a
  "Fix site access" button; warnings from create/start are carried on `SiteDto`.
- `open_shell` used `cmd /k` — it did nothing on Linux. Now tries the desktop's
  terminal emulators.

### Reliability of any switch
- Supervisor: readiness now races the child's death, so a service that exits
  during startup fails loudly with its own output instead of passing on a port a
  stale process holds; each service records a pid file under `<site>/run/`, and
  a stale pid from a previous app run is reaped before spawning. `SiteRuntime::stop`
  sweeps those pid files, so "Stop site" works after an app restart.

### Groundwork for the three new switches
- `wppond_runtime::versions::mariadb_versions` — live index scraped from
  archive.mariadb.org (10.4+); `dynamic_mariadb_spec` resolves *any* MariaDB
  version to its download URL (Linux `bintar-linux-systemd-x86_64`, Windows
  `winx64-packages`), verified against upstream for 10.4 → 11.8.
- `wppond_provision::versions` — live WordPress release list from
  api.wordpress.org (current latest is **7.1**; the hardcoded
  `WP_PINNED_LATEST` is 6.8.2 and the UI's list stops at 6.8.1).
- `Provisioner::change_core_version` — `wp core update --version=X --force` plus
  `wp core update-db`, with a legacy path (unpack + `wp_upgrade()`) for PHP too
  old to run WP-CLI.
- Services: MariaDB binaries are resolved with fallbacks (`mariadbd`→`mysqld`,
  `mariadb`→`mysql`, `mariadb-install-db`→`mysql_install_db`) so pre-10.5
  releases work.
- **Apache** is now installable: `scripts/gen-apache-linux-manifest.py` +
  `dist/manifests/apache-linux-deb.json` pin httpd 2.4.52 and its 46-package
  dependency closure from Ubuntu jammy; `wppond_runtime::apachebundle` installs
  and locates it; `config::render_apache_site` generates a per-site `httpd.conf`;
  `build_service_specs` starts Apache instead of nginx when the site says so.
  **Verified live**: the bundled httpd runs, serves the real `qqq` site's static
  files itself (`Server: Apache/2.4.52`) and proxies PHP to the site's
  `php -S` backend.

### Second batch (commit 2)
- `router.php` rewritten: https is forced before the static-file bail-out, and a
  `.php` request is executed by the router itself with `SCRIPT_FILENAME`,
  `SCRIPT_NAME` and `PHP_SELF` corrected — previously those requests skipped the
  router entirely, so WordPress saw a plain-http request and emitted `http://`
  URLs and canonical redirects out of https.
- Store: `update_db_version`, `update_web_server`, `mark_all_stopped`, with tests.
- Ops: the WordPress pre-download and the provisioner construction are factored
  into `precache_wordpress`, `resolve_wp_version` and `provisioner_for`, ready
  for the change commands to reuse. `resolve_wp_version` resolves "latest"
  through the live index instead of the build-time constant.
- Tests for the Apache config renderer and for web-server selection in
  `build_service_specs` (including the case where Apache is selected but not
  installed, which falls back to nginx rather than failing to start).

---

## 4. Left to do

### Must happen before the site loads (needs your password, once)
The app can now do this from the UI — select the site, click **Fix site access** —
or run these two by hand:

```sh
sudo ~/.local/bin/wppond-helper add-hosts-entry --site-id 17 \
     --hostname qqq.local --ip 127.0.0.1
sudo ~/.local/bin/wppond-helper allow-port-bind \
     --exe ~/.local/share/wppond/runtimes/nginx/1.30.4/nginx
```

The rebuilt `wppond-app` and `wppond-helper` are already installed in
`~/.local/bin`. Nothing above has been run yet, so `https://qqq.local` is still
expected to fail until it is.

### Code still to write

Nothing from the original list. Since it was written, the three switches, the
engine choice, the start-up reconcile and the router fix all landed:

- WordPress version change, fed by wordpress.org's live release index.
- Database **engine and version** change — MariaDB ↔ MySQL, migrated through
  SQL, with the old data directory kept until the new one is proven.
- Web server change — nginx ↔ Apache (Linux; Apache has no Windows bundle yet).
- `router.php` forces https for direct `.php` requests.
- Start-up reconcile: stale pids reaped, statuses reset.
- Every bundled closure re-pinned from 16.04 per `CLAUDE.md`'s golden rule.

What is genuinely left:

1. **Drive the switches through the GUI once.** Each piece was verified on its
   own — MySQL initialises and starts from the bundle, a MariaDB dump restores
   into it with all tables intact and the bundled PHP reads it back, the xenial
   Apache serves a real site — but the orchestration in `ops` has only been
   exercised by its unit tests, not by clicking the buttons.
2. **Windows and 32-bit verification.** All of it is written to the golden rule
   and none of it has been run on Windows, let alone on a 32-bit host.
3. **Apache on Windows.** No archival URL for an httpd build is pinned, so the
   picker offers only nginx there and says so.

### Known limits of what was built
- Apache is Linux-only (no upstream Windows/macOS artifact is pinned) and only
  serves *sites*; the front proxy on 80/443 is still always nginx.
- macOS cannot be granted privileged ports per binary (no file capabilities), so
  `allow-port-bind` returns `Unsupported` there — and no macOS runtime artifacts
  are wired up at all.
- The MySQL tarball is decompressed in memory during install (~450 MB peak): the
  pure-Rust xz decoder is whole-buffer, and a streaming one would mean a liblzma
  C build the runtime crate is deliberately free of.
- The elevation prompt needs a person at the keyboard, so the one-time hosts
  entry and port grant still have to be triggered from the UI or by hand.
