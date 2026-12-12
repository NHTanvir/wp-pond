## What this changes

<!-- One change per pull request. Say what was wrong and what is different now. -->

Closes #

## Where it was run

<!-- Name what you actually ran it on. "Works here" is not evidence for the whole range. -->

- [ ] Linux — release(s):
- [ ] Windows 10 / 11 — 64-bit
- [ ] Windows 10 / 11 — 32-bit
- [ ] Not run on a real system (say why):

## Checklist

- [ ] `cargo test --workspace` passes
- [ ] `cargo fmt --all` leaves no changes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] Nothing assumes a host package, a newer glibc or a service manager
- [ ] Any privileged step goes through the helper's enumerated actions
