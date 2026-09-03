# Unfinished

What is genuinely outstanding, as of 2026-09-03. Everything previously listed
here is done and was exercised against a real site; this is only what is not.

## Never run on the target platforms

The golden rule in `CLAUDE.md` says a change is finished when it works across
Ubuntu 16.04+ and Windows 10/11 in both bitnesses. By that standard none of this
is finished — every run so far has been on one Linux host:

- **Windows: no run at all**, 32- or 64-bit. The per-architecture version
  ceilings (MariaDB ≤ 10.1.48, MySQL ≤ 5.7.44 on win32) and the PHP `x86`
  archives are written and unit-tested, never executed.
- **No run on 16.04 through 24.04.** Bundles are pinned from frozen archives and
  their glibc requirements are checked at generation time, but nothing has
  actually started on an old host.
- **macOS**: no runtime artifacts are wired up, and `allow-port-bind` returns
  `Unsupported` because there are no per-binary port capabilities.

## Known gaps

- **Apache is Linux-only.** No archival URL for a Windows httpd build is pinned,
  so the picker offers only nginx there and says why.
- **PHP 7.1 is unavailable on Linux.** No frozen archive carries it; every other
  release from 5.2 to 8.5 is installable.
- **Deleting a site leaves its files.** `delete_site` stops the services, drops
  the hosts entry and removes the row, but not `sites/<name>/` — four deleted
  sites had left 890 MB behind.
- **The app and the CLI can fight.** Both manage the same sites with no
  single-instance lock, and both drive the front proxy; a CLI command run while
  the window is open was seen taking port 80 from it.
- **No progress for long operations.** Downloads no longer freeze the window,
  but nothing reports how far along they are — a PHP bundle is ~80 packages and
  MySQL is 66 MB.
- **MySQL's tarball is decompressed in memory** (~450 MB peak). The pure-Rust xz
  decoder is whole-buffer; a streaming one would mean a liblzma C build.

## Verified by hand, not by clicking

The switches were driven through `wppond` (the CLI calls the same engine the
buttons do) and checked with HTTP requests and process inspection. The new
controls themselves — the One-click admin row, the HTTPS toggle, the database
engine picker, the web-server picker — have not been clicked through in the GUI.
