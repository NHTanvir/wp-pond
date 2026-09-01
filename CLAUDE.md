# WP Pond — engineering rules

Enterprise software. It runs on other people's machines, not on the one it was
built on.

## Golden rule: never target the development host

**The machine this is developed on tells you nothing about what must work.**
Its distribution, its glibc, its installed packages and its available libraries
are irrelevant to every decision here. Anything reasoned from "the host has it"
or "the host no longer ships it" is wrong by construction.

### Supported targets

| Platform | Range |
|---|---|
| Ubuntu / Debian-family x86_64 | **16.04 and every release after it** |
| Windows | **10 and 11 — every version, 32-bit and 64-bit** |

A change is finished only when it works across that whole range. "Works here" is
not evidence.

## What the golden rule means in practice

**Build against the oldest target, never the newest.** glibc is forward
compatible and not backward compatible: a binary linked against glibc 2.23
(16.04) runs on 26.04, while one linked against 2.35 (22.04) will not even load
on 20.04. So every bundled binary and every bundled library closure is pinned
from the *oldest* supported release.

- `.deb` closures are pinned from **xenial (16.04)** — `archive.ubuntu.com`
  still serves its indexes, and the ondrej PPA still publishes for it.
- Where upstream offers a choice of glibc baseline, take the lowest: MySQL's
  `linux-glibc2.17` tarballs, not `linux-glibc2.28`.
- Never pin from the host's release because that is what the generator script
  happened to be run on.

**Bundle the dependency closure; assume no host package.** A library the runtime
needs is bundled and reached through `LD_LIBRARY_PATH` inside the install
prefix, whether or not any particular distribution ships it. Package names move
(`libaio1` → `libaio1t64`), packages are dropped, and users do not install
build-time prerequisites — none of that may reach a user as a failure.

**No system service manager, no host daemons.** Every process is supervised by
the app itself. Nothing may depend on systemd, on a distro's init, or on a
service being installed.

**Windows means 32-bit too.** Use only APIs present in the earliest Windows 10
release, ship the runtime a bundled binary needs rather than assuming a VC
redistributable is installed, and never depend on a path or registry layout that
changed between 10 and 11.

32-bit is not a footnote: it changes which runtime versions exist. Upstream
stopped publishing `win32` builds at different points per project, so the
version list offered on a 32-bit host is a subset, not the same list:

| Runtime | 64-bit | 32-bit |
|---|---|---|
| PHP | every release | every release (`Win32-*-x86` archives) |
| nginx | the single build nginx ships (32-bit, runs on both) | same build |
| MariaDB | every release | **up to 10.1.48** — `win32-packages` stops there |
| MySQL | 8.0 and later | **up to 5.7.44** — no 32-bit build after that |

Both 32-bit database ceilings are still above what WordPress requires (MySQL
5.5.5 / MariaDB 10.0), so 32-bit is supportable — but the picker must offer what
that architecture actually has, never a version whose download would 404.

**Prove the range, do not assume it.** Check what a binary actually requires —
its linked glibc symbol versions, its dynamic dependencies — rather than
observing that it started on the development machine.

## Everything else

- Comments explain *why*, especially where the obvious approach is wrong. They
  are not narration of what the next line does.
- A privileged action goes through the elevated helper's enumerated actions.
  Nothing else runs with privilege, and the helper takes no arbitrary paths.
- A failure the user can act on is surfaced to the user. A `tracing::warn!` is
  not error handling.
- `cargo test --workspace`, `cargo fmt --all` and
  `cargo clippy --workspace --all-targets -- -D warnings` all pass before a
  commit.
