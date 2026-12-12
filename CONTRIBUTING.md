# Contributing to WP Pond

Thanks for helping make local WordPress development without Docker better.
Bug reports, platform test results and pull requests are all welcome.

## Before you start

- **Questions and ideas** go in [Discussions](https://github.com/NHTanvir/wp-pond/discussions).
- **Bugs** go in [Issues](https://github.com/NHTanvir/wp-pond/issues/new/choose). Include your OS release, architecture and the site's PHP, database and web server versions.
- **Security problems** must not be filed as public issues. Follow [SECURITY.md](SECURITY.md).

## The rule that shapes every change

WP Pond runs on other people's machines, not on the one it was built on. A
change is finished only when it works across the whole supported range:

| Platform | Range |
|---|---|
| Ubuntu / Debian-family x86_64 | 16.04 and every release after it |
| Windows | 10 and 11, every version, 32-bit and 64-bit |

So:

- Build and pin against the **oldest** target, never the newest. A binary linked against a newer glibc will not load on an older release.
- Bundle the dependency closure. Never assume a host package, a system service manager or a Visual C++ redistributable is installed.
- 32-bit Windows has its own version ceilings (MariaDB 10.1.48, MySQL 5.7.44). Never offer a version whose download does not exist.
- Anything privileged goes through the elevated helper's enumerated actions. Nothing else runs with privilege, and the helper takes no arbitrary paths.
- A failure the user can act on is shown to the user, not only logged.

[CLAUDE.md](CLAUDE.md) explains the reasoning in full.

## Build and test

```sh
cargo build --workspace
cargo test  --workspace
```

You need Rust 1.90 or newer. On Linux the workspace also needs Tauri 2's
system libraries, the CLI included, because `wppond-cli` depends on
`wppond-app`. On Ubuntu 22.04 or newer:

```sh
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev \
  libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev patchelf
```

On Windows you need the MSVC target with the MSVC build tools.

## Pull requests

1. Branch from `develop` and open the pull request against `develop`.
2. Keep each pull request to one change, and reference the issue it fixes (`Closes #NN`).
3. Before pushing, all three must pass:

   ```sh
   cargo test --workspace
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   ```

4. Say which platforms you actually ran the change on. "Works here" is not
   evidence for the whole range; `scripts/verify-oldest-target.sh` runs the
   Linux bundles inside an old release's container.

Comments explain *why*, especially where the obvious approach is wrong. They do
not narrate what the next line does.

By contributing you agree that your work is released under the project's
[MIT License](LICENSE).
