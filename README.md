# WP Pond

A native, **host-based (non-Docker)** local WordPress development tool, written in Rust — an open-source clone of Local/LocalWP.

WP Pond supervises bundled **PHP, MariaDB or MySQL, and nginx or Apache** binaries directly on the host (no Docker, no VM), routes `*.local` domains through a reverse proxy on ports 80/443, terminates TLS with a locally-trusted CA, and provisions WordPress with WP-CLI — all from a single desktop app. The goals are fast cold-start, a small footprint, single-binary distribution, and zero daemons.

> **Status: feature-complete; the site lifecycle is verified live on Linux, and on Windows the GUI is verified only as far as launching.** All thirteen crates are implemented — no stubbed bodies remain — and the Tauri 2 desktop GUI ships with the app. Site create/start/stop, clone, export/import, blueprints, one-click WP admin login, Xdebug toggle, Adminer, and Mailpit mail capture are implemented against real bundled binaries, and were exercised end to end on Linux.
>
> Working today: any PHP from **5.6 through 8.5**, any WordPress release, either database engine (**MariaDB** or **MySQL**) at any version, and either web server (**nginx** or **Apache**) — each chosen per site, changeable on an existing site, and downloaded on demand. nginx reverse proxy on 80/443 with a locally-trusted CA; hosts-file edits, CA trust and the privileged-port grant brokered through the elevated helper.

## Platform

Supported targets are **Ubuntu/Debian-family x86_64 from 16.04 onwards** and
**Windows 10 and 11, every version, 32-bit and 64-bit**. Every bundled binary
and library closure is pinned from the *oldest* supported release, because glibc
is forward compatible and not backward compatible — see `CLAUDE.md`.

32-bit Windows changes which runtime versions exist: upstream stopped publishing
`win32` builds of MariaDB after 10.1.48 and of MySQL after 5.7.44 (both still
above WordPress's minimum), so the version pickers offer what that architecture
actually has.

The *GUI* has a narrower Linux floor than the CLI: Tauri 2 renders through
`webkit2gtk-4.1`, which no release before 22.04 ships, and the bundle built on
22.04 needs glibc 2.34. The command-line build keeps the 16.04 floor proven
below; the desktop `.deb` starts at 22.04.

### What has been proven, and what has not

The Linux floor is verified by running it, not by reasoning about it.
`scripts/verify-oldest-target.sh [image]` executes every installed bundle inside
a container of a given release and reports, per binary, whether it runs, is
filtered out there, or is missing a library it should have carried:

| target | result |
|---|---|
| Ubuntu 16.04 (glibc 2.23) | 10 bundles run, 0 fail, 4 correctly not offered |
| Ubuntu 18.04 (2.27) | 10 run, 0 fail, 4 not offered |
| Ubuntu 24.04 (2.39) | 14 run, 0 fail, nothing filtered |

The versions "not offered" on an older host are the ones built against a newer
system, and the app filters them there rather than letting a user choose a site
that cannot start: PHP 7.3/7.4 (Debian buster and bullseye) and MariaDB 11.5 and
newer, whose tarballs need glibc 2.28. Measured per series: 10.5 needs 2.16,
10.11 through 11.4 need 2.17, 11.8 needs 2.28. Creating a site falls back to the
newest database the machine can actually load.

**Windows runs as far as the window, and no further.** `.github/workflows/build-gui.yml`
builds the GUI on a Windows runner for `x86_64-pc-windows-msvc` and
`i686-pc-windows-msvc`, installs the NSIS bundle silently, asserts that
`wppond-app.exe` and `wppond-helper.exe` both landed in
`%LOCALAPPDATA%\WP Pond`, launches the app, requires it to still be alive 25
seconds later, and uploads a screenshot of the running window. Both
architectures pass. What that does *not* cover is everything after startup:
no site has been created, started or served on Windows, so the per-architecture
version ceilings and the `x86` PHP archives remain unit-tested only.

Apache has no Windows bundle, since no archival URL for an httpd
build exists to pin; the picker offers only nginx there and says so. PHP 7.1 is
unavailable on Linux because no frozen archive carries it — every other release
from 5.2 to 8.5 installs. macOS has no runtime artifacts at all.

**Windows** is the primary target, but Linux is the platform with the most
evidence behind it.

**Linux (x86_64)** now builds and runs natively, GUI included. The whole
workspace compiles, the test suite passes, and `wppond create` was verified
live on Ubuntu 26.04: it downloads the bundled PHP/MariaDB/nginx/WP-CLI,
bootstraps the database, provisions WordPress, and serves it through
nginx → PHP → MariaDB. The desktop `.deb` built on 22.04 installs
`usr/bin/wppond-app` alongside the helper and opens its 1100x720 window on a
real display. Still unexercised on Linux: the two privileged paths —
`/etc/hosts` edits and CA trust — which the helper implements but which need
root to try, and the site lifecycle driven from the GUI rather than the CLI.

**macOS** has CA-trust arms in the helper but no runtime artifacts yet.

PHP is not run under php-fpm on any platform. The static PHP builds are
CLI-only, so the site's web server reverse-proxies to PHP's built-in web server
(`php -S`), or speaks FastCGI to `php-cgi` for releases older than 5.4, which
predate that server. On Linux, static PHP builds exist for **8.0+ only**; 5.6 and
7.x are assembled from a pinned set of Debian packages instead.

Apache is offered on Linux, where it is bundled the same way — a pinned package
closure extracted into one prefix and run against its own libraries. It serves
the webroot itself, so the site's `.htaccess` governs static files, and hands PHP
to the same backend nginx uses. The front proxy on 80/443 is always nginx.

On Linux, binding 80/443 is privileged. Rather than run anything as root, the
elevated helper grants `CAP_NET_BIND_SERVICE` to the bundled nginx once, and the
app stays unprivileged. That grant and the `/etc/hosts` entry are what "Fix site
access" performs; elevation goes through `pkexec`, falling back to passwordless
`sudo`, and otherwise reports the exact command to run by hand.

## Workspace layout

| crate | role |
|---|---|
| `wppond-core` | paths, global config, errors, logging (the shared foundation) |
| `wppond-store` | SQLite site metadata (rusqlite, bundled) + migrations + repositories |
| `wppond-proto` | privileged-helper IPC contract (shared request/response types) |
| `wppond-runtime` | download-on-demand, checksummed bundled-binary manager (PHP, MariaDB, MySQL, nginx, Apache, WP-CLI, …) |
| `wppond-supervisor` | async process supervision + Windows Job-Object tree-kill |
| `wppond-services` | per-site config generation + service lifecycle (nginx/Apache, php, MariaDB/MySQL) |
| `wppond-tls` | local root CA + per-site leaf certificates (rcgen) |
| `wppond-router` | front reverse-proxy router on 80/443 (`Router` trait; nginx impl) |
| `wppond-provision` | WordPress provisioning via the bundled WP-CLI |
| `wppond-helper` | tiny elevated helper: hosts-file edits, CA trust, privileged-port grant (enumerated actions only) |
| `wppond-app` | the desktop app — Tauri 2 GUI, command handlers, site orchestration |
| `wppond-cli` | headless CLI over the core libraries |
| `xtask` | developer task runner |

## Build

```sh
cargo build --workspace
cargo test  --workspace
cargo run -p wppond-cli -- info      # show resolved paths/config
cargo run -p wppond-app              # initialize the environment
```

On Windows this requires a stable Rust toolchain on the `x86_64-pc-windows-msvc`
target (MSVC build tools, for the bundled SQLite C compile).

On Linux the CLI and libraries need only a stable toolchain and a C compiler.
The Tauri GUI additionally needs its system libraries — on Ubuntu:

```sh
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev patchelf
```

Without them `cargo build -p wppond-app` stops at `libdbus-sys`; the rest of the
workspace still builds, so use `--exclude wppond-app` to skip the GUI.

## License

MIT — see [LICENSE](LICENSE). Bundled third-party binaries (PHP, MariaDB, nginx, WP-CLI, …) retain their own licenses and are fetched from official sources at runtime; a `THIRD-PARTY-NOTICES` file aggregates them.
