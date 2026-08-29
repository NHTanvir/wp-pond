# WP Pond

A native, **host-based (non-Docker)** local WordPress development tool, written in Rust — an open-source clone of Local/LocalWP.

WP Pond supervises bundled **PHP, MariaDB, and nginx** binaries directly on the host (no Docker, no VM), routes `*.local` domains through a reverse proxy on ports 80/443, terminates TLS with a locally-trusted CA, and provisions WordPress with WP-CLI — all from a single desktop app. The goals are fast cold-start, a small footprint, single-binary distribution, and zero daemons.

> **Status: feature-complete on Windows, verified live end-to-end.** All thirteen crates are implemented — no stubbed bodies remain — and the Tauri 2 desktop GUI ships with the app. Site create/start/stop, clone, export/import, blueprints, one-click WP admin login, Xdebug toggle, Adminer, and Mailpit mail capture all work against real bundled binaries.
>
> Working today: any PHP from **5.6 through 8.5** and any WordPress version, chosen per site and downloaded on demand; nginx reverse proxy on 80/443 with a locally-trusted CA; hosts-file and CA-trust changes brokered through the elevated helper.

## Platform

**Windows** is the supported and tested platform. Note: there is **no php-fpm on Windows**, so the PHP stack runs as `php-cgi.exe` FastCGI workers behind nginx.

macOS and Linux are not yet supported: the privileged helper has CA-trust arms for both, but the rest of the workspace has no platform arms and neither target has been built or verified.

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

Requires a stable Rust toolchain on the `x86_64-pc-windows-msvc` target (MSVC build tools, for the bundled SQLite C compile).

## License

MIT — see [LICENSE](LICENSE). Bundled third-party binaries (PHP, MariaDB, nginx, WP-CLI, …) retain their own licenses and are fetched from official sources at runtime; a `THIRD-PARTY-NOTICES` file aggregates them.
