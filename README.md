# WP Pond

A native, **host-based (non-Docker)** local WordPress development tool, written in Rust — an open-source clone of Local/LocalWP.

WP Pond supervises bundled **PHP, MariaDB, and nginx** binaries directly on the host (no Docker, no VM), routes `*.local` domains through a reverse proxy on ports 80/443, terminates TLS with a locally-trusted CA, and provisions WordPress with WP-CLI — all from a single desktop app. The goals are fast cold-start, a small footprint, single-binary distribution, and zero daemons.

> **Status: feature-complete on Windows, verified live end-to-end.** All thirteen crates are implemented — no stubbed bodies remain — and the Tauri 2 desktop GUI ships with the app. Site create/start/stop, clone, export/import, blueprints, one-click WP admin login, Xdebug toggle, Adminer, and Mailpit mail capture all work against real bundled binaries.
>
> Working today: any PHP from **5.6 through 8.5** and any WordPress version, chosen per site and downloaded on demand; nginx reverse proxy on 80/443 with a locally-trusted CA; hosts-file and CA-trust changes brokered through the elevated helper.

## Platform

**Windows** is the primary platform, verified end-to-end.

**Linux (x86_64)** now builds and runs natively. Every crate except the GUI
compiles, the test suite passes, and `wppond create` was verified live on
Ubuntu 26.04: it downloads the bundled PHP/MariaDB/nginx/WP-CLI, bootstraps the
database, provisions WordPress, and serves it through nginx → PHP → MariaDB.
Not yet exercised on Linux: the desktop GUI (needs the system libraries below),
and the two privileged paths — `/etc/hosts` edits and CA trust — which the
helper implements but which need root to try.

**macOS** has CA-trust arms in the helper but no runtime artifacts yet.

PHP is not run under php-fpm on any platform. The static PHP builds are
CLI-only, so nginx reverse-proxies to PHP's built-in web server (`php -S`).
On Linux, static PHP builds exist for **8.0+ only** — the 7.x/5.6 versions
available on Windows have no static Linux equivalent.

## Workspace layout

| crate | role |
|---|---|
| `wppond-core` | paths, global config, errors, logging (the shared foundation) |
| `wppond-store` | SQLite site metadata (rusqlite, bundled) + migrations + repositories |
| `wppond-proto` | privileged-helper IPC contract (shared request/response types) |
| `wppond-runtime` | download-on-demand, checksummed bundled-binary manager |
| `wppond-supervisor` | async process supervision + Windows Job-Object tree-kill |
| `wppond-services` | per-site config generation + service lifecycle (nginx/php-cgi/MariaDB) |
| `wppond-tls` | local root CA + per-site leaf certificates (rcgen) |
| `wppond-router` | front reverse-proxy router on 80/443 (`Router` trait; nginx impl) |
| `wppond-provision` | WordPress provisioning via the bundled WP-CLI |
| `wppond-helper` | tiny elevated helper: hosts-file edits + CA trust (enumerated actions only) |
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
