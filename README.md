# WP Pond

A native, **host-based (non-Docker)** local WordPress development tool, written in Rust — an open-source clone of Local/LocalWP.

WP Pond supervises bundled **PHP, MariaDB, and nginx** binaries directly on the host (no Docker, no VM), routes `*.local` domains through a reverse proxy on ports 80/443, terminates TLS with a locally-trusted CA, and provisions WordPress with WP-CLI — all from a single desktop app. The goals are fast cold-start, a small footprint, single-binary distribution, and zero daemons.

> **Status: early scaffold (Phase 0).** The foundation crates (`wppond-core`, `wppond-store`, `wppond-proto`) and the privileged helper are implemented; the remaining subsystem crates are typed contracts whose bodies are filled in per their phase. See the implementation plan (kept locally, not committed) for the full design.

## Platform

Windows-first (development target). macOS and Linux are designed-for and arrive in a later port phase. Note: there is **no php-fpm on Windows**, so the PHP stack runs as `php-cgi.exe` FastCGI workers behind nginx.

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
| `wppond-app` | the desktop app (Tauri 2 GUI lands in Phase 3) |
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
