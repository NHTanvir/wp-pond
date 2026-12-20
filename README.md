<p align="center">
  <img src="crates/wppond-app/icons/128x128.png" width="88" height="88" alt="WP Pond logo">
</p>

<h1 align="center">WP Pond — local WordPress development without Docker</h1>

<p align="center">
  A free, open-source alternative to <b>LocalWP</b> (Local by Flywheel), <b>XAMPP</b> and <b>Laragon</b> for Linux and Windows.<br>
  Per-site PHP, MySQL or MariaDB, and nginx or Apache. No Docker, no virtual machine.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2ea44f" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20Windows-1f6feb" alt="Platforms: Linux and Windows">
  <img src="https://img.shields.io/badge/Docker-not%20required-1bb577" alt="Docker not required">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%202-dea584" alt="Built with Rust and Tauri 2">
  <img src="https://img.shields.io/badge/status-beta-orange" alt="Status: beta">
</p>

<p align="center">
  <img src="docs/screenshot.png" width="760" alt="WP Pond desktop app listing local WordPress sites on .local domains">
</p>

**WP Pond** is a free, open-source desktop app for building WordPress sites on
your own computer. It downloads PHP, a MySQL or MariaDB database and an nginx or
Apache web server, runs them as ordinary processes (no Docker, no virtual
machine, no system service), and gives every site its own versions, its own
local domain and optional HTTPS. It is written in Rust with Tauri 2 and runs on
Linux and Windows, including 32-bit Windows 10.

| WP Pond at a glance | |
|---|---|
| What it is | A desktop app, plus the `wppond` CLI, for local WordPress development |
| Price and license | Free and open source (MIT). No account needed |
| Platforms | Linux x86_64 (Ubuntu 22.04 or newer); Windows 10 (64-bit or 32-bit) and Windows 11, in beta |
| PHP | 5.2 up to the newest 8.x release, chosen per site |
| Database | MariaDB 10.4+ or MySQL 8.0+, chosen per site (32-bit Windows: MariaDB 10.0–10.1, MySQL 5.5–5.7) |
| Web server | nginx, or Apache 2.4 on Linux |
| Docker or VM | Not needed |
| Status | Beta, version 0.1.0. No packaged release yet |

## Features

- **No Docker, no VM.** PHP, the database and the web server are downloaded on
  demand and run as normal processes. Each site has its own folder and its own ports.
- **A PHP version per site.** Any PHP from 5.2 to the newest 8.x release, and you
  can switch an existing site to another version.
- **MySQL or MariaDB.** New sites start on MariaDB. Move any site to MySQL, or to
  another version, and WP Pond dumps and restores the database for you, rolling
  back if a step fails.
- **nginx or Apache.** nginx by default; Apache 2.4 on Linux, where the site's
  `.htaccess` applies.
- **Any WordPress release.** Choose a version or the latest, and change it later.
- **Local domains and HTTPS.** Each site gets `<name>.local`, or any domain you
  pick. Turn on HTTPS per site with certificates from a local certificate authority
  that WP Pond can add to your system's trusted list.
- **One-click admin login.** Open wp-admin already signed in through a single-use,
  five-minute login link. Optional, per site.
- **Adminer** opens the site's database already signed in.
- **Mailpit** catches every email a site sends (Linux and 64-bit Windows).
- **Clone, export and import** sites as zip archives.
- **Blueprints** save a PHP and WordPress version pair to reuse for new sites.
- **Open the site, its folder or a terminal** in the site's folder from the app.
- **A command-line interface**, `wppond`, for most of the same jobs from a terminal.
- **32-bit Windows** is supported, with version lists limited to what upstream
  still publishes for x86.

## Install

WP Pond has **no packaged release yet**. Until the first one, there are two ways
to try it:

- **Test builds.** Each successful run of the
  [Build GUI bundles](https://github.com/NHTanvir/wp-pond/actions/workflows/build-gui.yml)
  workflow produces a Windows installer and a portable zip (each 64-bit and
  32-bit), a `.deb` for Ubuntu 22.04 or newer, and an untested AppImage.
  Downloading them needs a GitHub account, and they expire after 90 days.
- **Build from source.** See [Build from source](#build-from-source).

Star the repository and choose **Watch → Custom → Releases** to hear when the
first release ships.

### Requirements

- **Linux:** x86_64, Ubuntu 22.04 or newer, or another Debian-family release with
  `webkit2gtk-4.1`. To make a site reachable by its name, WP Pond adds a hosts
  entry and, the first time, lets its nginx use ports 80 and 443. Both need root,
  through `pkexec` or passwordless `sudo`; otherwise WP Pond shows the exact
  command to run. For browsers to trust HTTPS sites, install `libnss3-tools`.
- **Windows:** Windows 10 (64-bit or 32-bit) or Windows 11. The installer is
  per-user and needs no admin rights; it fetches WebView2 if it is missing. Hosts
  file and certificate changes show a UAC prompt.
- **Both:** an internet connection the first time each PHP, database or
  WordPress version is downloaded. After that it is cached.

## Quick start

**In the app:**

1. Click **+ New** or **Create site**.
2. Enter a site name, choose the PHP and WordPress versions (or a saved
   blueprint), and set the admin username, password and email.
3. WP Pond downloads what the site needs, installs WordPress and starts it.
4. If a banner asks you to **Fix site access**, click it once. It adds the site's
   domain to your hosts file and, on Linux, lets nginx use ports 80 and 443.
5. Open `http://<name>.local`, or use the site's **WP Admin** button.

**From the command line:**

```sh
wppond create mysite            # PHP 8.5.5 and the latest WordPress
wppond fix-access mysite        # hosts entry and ports 80/443; may ask for your password
wppond login mysite             # prints a single-use wp-admin login URL
wppond versions php             # PHP releases you can use
wppond php mysite <version>     # switch the site's PHP
wppond db mysite mysql <version>
wppond https mysite on
wppond stop mysite
```

`wppond --help` lists every command, including `server`, `domain`, `adminer`,
`export`, `import`, `blueprints`, `access` and `prune`. Commands that change
anything refuse to run while the desktop app is open, and sites started from
the CLI keep running after the command exits.

## How WP Pond compares

| | WP Pond | Local (LocalWP) | WordPress Studio | DevKinsta | XAMPP | DDEV / Lando |
|---|---|---|---|---|---|---|
| Open source | Yes (MIT) | No | Yes (GPL) | No | Yes | Yes |
| Needs Docker | No | No | No | Yes | No | Yes |
| Linux | Yes | Yes | Yes | Yes (Ubuntu) | Yes | Yes |
| Windows | Yes, beta (incl. 32-bit) | Yes | Yes | Yes | Yes | Yes |
| macOS | No | Yes | Yes | Yes | Yes | Yes |
| PHP version per site | Yes | Yes | Yes | Yes | No, one per install | Yes |
| Database | MySQL or MariaDB | MySQL (MariaDB on Windows) | SQLite | MariaDB | MariaDB | MySQL, MariaDB or PostgreSQL |
| Push/pull to a host | No | WP Engine, Flywheel | WordPress.com, Pressable | Kinsta | No | Through provider integrations |

Checked in December 2026. Is something out of date?
[Open an issue](https://github.com/NHTanvir/wp-pond/issues/new/choose).

## FAQ

### What is WP Pond?

WP Pond (also written `wp-pond`; the CLI is `wppond`) is a free, open-source
desktop app for local WordPress development on Linux and Windows. It runs PHP,
MySQL or MariaDB, and nginx or Apache natively, without Docker, and lets each
site use its own versions.

### Is WP Pond free?

Yes. WP Pond is MIT licensed, has no paid tier and needs no account.

### Does WP Pond need Docker?

No. WP Pond downloads PHP, the database and the web server as ready-built
binaries and runs them as ordinary processes. No Docker, virtual machine or
system service is involved.

### Is WP Pond an alternative to LocalWP (Local by Flywheel)?

Yes. Like Local, it creates WordPress sites in a few clicks, with a PHP version,
database and web server per site, a local domain, HTTPS and one-click admin
login. Unlike Local, it is open source and runs on 32-bit Windows. It does not
run on macOS and has no push or pull to a hosting company.

### Is WP Pond an alternative to XAMPP or Laragon?

Yes, for WordPress work. XAMPP runs one PHP version for every project, while WP
Pond gives each site its own PHP, database and web server and installs WordPress
for you. Laragon runs only on Windows; WP Pond also runs on Linux.

### Which operating systems does WP Pond support?

Linux x86_64 (Ubuntu 22.04 or newer, or another Debian-family release with
`webkit2gtk-4.1`) and Windows 10 and 11, both 64-bit and 32-bit Windows 10.
Windows support is in beta. macOS is not supported yet.

### Which PHP, MySQL and MariaDB versions can I use?

PHP 5.2 up to the newest 8.x release. On Linux, PHP below 8.0 comes as nine
fixed builds: 5.2.0, 5.2.6, 5.3.3, 5.4.45, 5.6.33, 7.0.33, 7.2.24, 7.3.31 and
7.4.33. MariaDB 10.4 or newer and MySQL 8.0 or newer. On 32-bit Windows, MariaDB
runs up to 10.1.48 and MySQL up to 5.7.44, the last builds upstream published
for x86.

### Does WP Pond support HTTPS?

Yes, per site. Turn HTTPS on for a site and WP Pond issues it a certificate from
its own local certificate authority. Click **Trust certificate** once to add
that authority to your system, and on Linux to Chrome and Firefox (this needs
`libnss3-tools`).

### Do I need admin or root rights?

Not to run it. The app runs as your user. Only three actions go through a small
helper that asks for permission: editing the hosts file, trusting the local
certificate authority, and, on Linux, letting nginx bind ports 80 and 443.
Installing the `.deb` itself needs `sudo`, like any package.

### Where are my sites stored?

On Linux, in `~/.local/share/wppond/sites/<name>/app`. On Windows, in
`%APPDATA%\codexpert\wppond\data\sites\<name>\app`.

### Do sites keep running when I close WP Pond?

No. Closing the app window stops every site and the local proxy. Sites started
with the `wppond` CLI keep running after the command exits.

### Can I debug with Xdebug?

Not yet. The app has an Xdebug toggle, but no Xdebug extension is shipped yet,
so turning it on has no effect.

### Can I run WP-CLI commands?

Not directly yet. WP Pond uses WP-CLI internally to install WordPress, but it
does not put a `wp` command on your PATH.

## Known limitations

- No packaged release yet. See [Install](#install).
- No macOS support.
- The Xdebug toggle has no effect yet.
- Apache is available on Linux only, and the nginx version is fixed.
- If another program already uses ports 80 or 443, sites cannot be reached by
  their domain name. There is no fallback port yet.
- On Windows, hosts-file edits, ports 80/443 and certificate trust have not been
  tested yet.

## Platform support in detail

Supported targets are **Ubuntu/Debian-family x86_64 from 16.04 onwards** and
**Windows 10 and 11, every version, 32-bit and 64-bit**. Every bundled binary
and library closure is pinned from the *oldest* supported release, because glibc
is forward compatible and not backward compatible. See `CLAUDE.md`.

32-bit Windows changes which runtime versions exist: upstream stopped publishing
`win32` builds of MariaDB after 10.1.48 and of MySQL after 5.7.44 (both still
above WordPress's minimum), so the version pickers offer what that architecture
actually has.

The app has a narrower Linux floor than the runtimes. The runtime bundles keep
the 16.04 floor proven below. The desktop app, and the `wppond` CLI because it
is built on the same engine crate, need `webkit2gtk-4.1`, which no release before
22.04 ships; the bundle is built on 22.04 and needs glibc 2.34.

### What has been proven, and what has not

The Linux floor is verified by running it, not by reasoning about it.
`scripts/verify-oldest-target.sh [image]` executes every installed bundle inside
a container of a given release and reports, per binary, whether it runs, is
filtered out there, or is missing a library it should have carried. With the
runtimes installed when it was last measured:

| target | result |
|---|---|
| Ubuntu 16.04 (glibc 2.23) | 10 bundles run, 0 fail, 4 correctly not offered |
| Ubuntu 18.04 (2.27) | 10 run, 0 fail, 4 not offered |
| Ubuntu 24.04 (2.39) | 14 run, 0 fail, nothing filtered |

The versions "not offered" on an older host are the ones built against a newer
system, and the app filters them there rather than letting a user choose a site
that cannot start: PHP 7.0, 7.2, 7.3 and 7.4 (built from Debian and Ubuntu
packages that need glibc 2.24, 2.27, 2.28 and 2.31) and MariaDB 11.5 and newer,
whose tarballs need glibc 2.28. Measured per MariaDB series: 10.5 needs 2.16,
10.11 through 11.4 need 2.17, 11.8 needs 2.28. Creating a site falls back to the
newest database the machine can actually load.

**Windows is tested in CI as far as serving real sites.**
`.github/workflows/build-gui.yml` builds the GUI on a Windows runner for
`x86_64-pc-windows-msvc` and `i686-pc-windows-msvc`, installs the NSIS bundle
silently, and asserts that `wppond-app.exe` and `wppond-helper.exe` both landed
in `%LOCALAPPDATA%\WP Pond`. `scripts/windows-e2e.ps1` then creates real sites
through the CLI (PHP 8.5, 8.2, 7.4, 7.0 and 5.6 on both architectures, plus 5.4,
5.3 and 5.2 on x86) and requires both `/` and `/wp-login.php` to answer. Last,
the job launches the app, requires it to still be alive 25 seconds later, and
uploads a screenshot of the running window. Both architectures pass. Not yet
exercised on Windows: hosts-file edits, the front proxy on 80/443, CA trust, and
the site lifecycle driven from the GUI.

Apache has no Windows bundle, since no archival URL for an httpd build exists to
pin; the picker offers only nginx there and says so. On Linux, PHP 7.1 is
unavailable because no frozen archive carries it, and there is no 5.5 build
either. macOS has no runtime artifacts at all.

**Windows** is the primary target, but Linux is the platform with the most
evidence behind it.

**Linux (x86_64)** builds and runs natively, GUI included. The whole workspace
compiles, the test suite passes, and `wppond create` was verified live on Ubuntu
26.04: it downloads the bundled PHP/MariaDB/nginx/WP-CLI, bootstraps the
database, provisions WordPress, and serves it through nginx → PHP → MariaDB. The
desktop `.deb` built on 22.04 installs `usr/bin/wppond-app` alongside the helper
and opens its 1100x720 window on a real display. Still unexercised on Linux: the
two privileged paths, `/etc/hosts` edits and CA trust, which the helper
implements but which need root to try, and the site lifecycle driven from the
GUI rather than the CLI.

**macOS** has CA-trust arms in the helper but no runtime artifacts yet.

PHP is not run under php-fpm on any platform. The static PHP builds are
CLI-only, so the site's web server reverse-proxies to PHP's built-in web server
(`php -S`), or speaks FastCGI to `php-cgi` for releases older than 5.4, which
predate that server. On Linux, static PHP builds exist for **8.0+ only**; 5.2
through 7.4 are assembled from a pinned set of Debian and Ubuntu packages
instead. Sites on PHP older than 5.6 are installed by a legacy installer rather
than WP-CLI.

Apache is offered on Linux, where it is bundled the same way: a pinned package
closure (Apache 2.4.18) extracted into one prefix and run against its own
libraries. It serves the webroot itself, so the site's `.htaccess` governs static
files, and hands PHP to the same backend nginx uses. The front proxy on 80/443 is
always nginx.

On Linux, binding 80/443 is privileged. Rather than run anything as root, the
elevated helper grants `CAP_NET_BIND_SERVICE` to the bundled nginx once, and the
app stays unprivileged. That grant and the `/etc/hosts` entry are what "Fix site
access" performs; elevation goes through `pkexec`, falling back to passwordless
`sudo`, and otherwise reports the exact command to run by hand.

## Build from source

You need Rust 1.90 or newer.

```sh
cargo build --workspace
cargo test  --workspace
cargo run -p wppond-cli -- info      # show resolved paths/config
cargo run -p wppond-app              # open the desktop app
```

On Linux the whole workspace needs Tauri 2's system libraries, the CLI
included, because `wppond-cli` depends on `wppond-app`. On Ubuntu 22.04 or
newer:

```sh
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev patchelf
```

On Windows this requires the `x86_64-pc-windows-msvc` (or
`i686-pc-windows-msvc`) target and the MSVC build tools, for the bundled SQLite
C compile.

The CLI's privileged commands, such as `fix-access`, need `wppond-helper` next
to the `wppond` binary, on `PATH`, or named by `$WPPOND_HELPER`.
`cargo build --release -p wppond-cli -p wppond-helper` puts both in
`target/release/`.

## Workspace layout

Twelve crates plus `xtask`:

| crate | role |
|---|---|
| `wppond-core` | paths, global config, errors, logging (the shared foundation) |
| `wppond-store` | SQLite site metadata (rusqlite, bundled) + migrations + repositories |
| `wppond-proto` | privileged-helper IPC contract (shared request/response types) |
| `wppond-runtime` | download-on-demand bundled-binary manager (PHP, MariaDB, MySQL, nginx, Apache, WP-CLI, …) |
| `wppond-supervisor` | async process supervision + Windows Job-Object tree-kill |
| `wppond-services` | per-site config generation + service lifecycle (nginx/Apache, php, MariaDB/MySQL) |
| `wppond-tls` | local root CA + per-site leaf certificates (rcgen) |
| `wppond-router` | front reverse-proxy router on 80/443 (`Router` trait; nginx impl) |
| `wppond-provision` | WordPress provisioning via the bundled WP-CLI |
| `wppond-helper` | tiny elevated helper: hosts-file edits, CA trust, privileged-port grant (enumerated actions only) |
| `wppond-app` | the desktop app: Tauri 2 GUI, command handlers, site orchestration |
| `wppond-cli` | headless CLI over the core libraries |
| `xtask` | developer task runner |

## Contributing and security

Bug reports, platform test results and pull requests are welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) first; questions go in
[Discussions](https://github.com/NHTanvir/wp-pond/discussions). Report security
problems privately, as described in [SECURITY.md](SECURITY.md).

## License

MIT. See [LICENSE](LICENSE). The runtimes WP Pond downloads (PHP, MariaDB,
MySQL, nginx, Apache, WP-CLI, …) keep their own licenses. They come from
upstream and third-party build sources at runtime: php.net, static-php.dev,
MariaDB, MySQL, nginx.org, a static nginx build for Linux, GitHub, and Debian
and Ubuntu package archives. `THIRD-PARTY-NOTICES.txt` lists the main ones.
