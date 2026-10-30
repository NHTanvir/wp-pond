#!/usr/bin/env bash
# Package the Linux CLI payload as a .deb for Ubuntu/Debian 16.04 and newer.
#
# A .zip of loose binaries makes the user decide where files go and how the
# helper is found; a .deb puts them where `helper_exe()` already looks
# (<prefix>/bin + <prefix>/libexec) and lets apt/dpkg own the removal.
#
# Usage:  scripts/build-deb.sh [bin-dir]
#
# The default bin-dir is the *cross* target, never target/release: a host build
# links the host's glibc and would not load on any older release. This script
# refuses to package anything that fails the floor rather than trusting the
# directory name, because the artifact is what ships, not the intent.
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${1:-$REPO/target/x86_64-unknown-linux-gnu/release}"
OUT_DIR="${WPPOND_DEB_OUT:-$REPO/dist}"

PKG=wp-pond
ARCH=amd64
VERSION="$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p}' "$REPO/Cargo.toml")"
[ -n "$VERSION" ] || { echo "could not read version from Cargo.toml" >&2; exit 1; }

# dpkg builds the Maintainer field from the committer rather than a hardcoded
# address, so a fork's packages are not attributed to this repo's author.
MAINT_NAME="${WPPOND_DEB_MAINTAINER_NAME:-$(git -C "$REPO" config user.name || echo 'WP Pond contributors')}"
MAINT_MAIL="${WPPOND_DEB_MAINTAINER_EMAIL:-$(git -C "$REPO" config user.email || echo 'nobody@localhost')}"

# The oldest supported target's glibc (Ubuntu 16.04 carries 2.23). A binary may
# reference symbol versions up to this and no further.
FLOOR=2.23

# Everything else the runtime needs is bundled and reached through
# LD_LIBRARY_PATH, so the only shared objects a packaged binary may name are the
# ones libc6 itself provides. Anything outside this list is a missing bundle,
# not a dependency to declare.
ALLOWED_SONAMES='^(linux-vdso\.so\.1|libc\.so\.6|libm\.so\.6|libpthread\.so\.0|libdl\.so\.2|librt\.so\.1|ld-linux-x86-64\.so\.2)$'

max_glibc=0.0
newer_than() { [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | head -1)" != "$1" ]; }

check_binary() {
  local exe="$1" name bad worst
  name="$(basename "$exe")"
  [ -x "$exe" ] || { echo "missing: $exe" >&2; exit 1; }

  worst="$(objdump -T "$exe" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sed 's/GLIBC_//' | sort -V | tail -1)"
  [ -n "$worst" ] || worst=0.0
  if newer_than "$worst" "$FLOOR"; then
    echo "$name needs glibc $worst, above the $FLOOR floor — build it on the oldest target" >&2
    exit 1
  fi
  newer_than "$worst" "$max_glibc" && max_glibc="$worst"

  # readelf, not ldd: ldd resolves against *this* host's libraries and reports
  # what it found here, which is exactly the reasoning the golden rule forbids.
  bad="$(readelf -d "$exe" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p' | grep -Ev "$ALLOWED_SONAMES" || true)"
  if [ -n "$bad" ]; then
    echo "$name links libraries that are not bundled: $(echo "$bad" | tr '\n' ' ')" >&2
    exit 1
  fi

  printf '  %-16s glibc <= %-6s ok\n' "$name" "$worst"
}

echo "packaging $PKG $VERSION ($ARCH) from $BIN_DIR"
check_binary "$BIN_DIR/wppond"
check_binary "$BIN_DIR/wppond-helper"

ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT

install -D -m 0755 "$BIN_DIR/wppond"        "$ROOT/usr/bin/wppond"
install -D -m 0755 "$BIN_DIR/wppond-helper" "$ROOT/usr/libexec/wppond-helper"
install -D -m 0644 "$REPO/LICENSE"                 "$ROOT/usr/share/doc/$PKG/copyright"
install -D -m 0644 "$REPO/THIRD-PARTY-NOTICES.txt" "$ROOT/usr/share/doc/$PKG/THIRD-PARTY-NOTICES.txt"

mkdir -p "$ROOT/DEBIAN"
cat > "$ROOT/DEBIAN/control" <<CTL
Package: $PKG
Version: $VERSION
Architecture: $ARCH
Maintainer: $MAINT_NAME <$MAINT_MAIL>
Section: web
Priority: optional
Installed-Size: $(du -sk --apparent-size "$ROOT/usr" | cut -f1)
Depends: libc6 (>= $max_glibc)
Homepage: https://naymul.com/wp-pond/
Description: local WordPress development environment (command line)
 WP Pond runs WordPress sites on your own machine. It downloads and supervises
 its own PHP, nginx or Apache, and MySQL or MariaDB inside your home directory,
 so nothing is installed system-wide and no system service manager is involved.
 .
 This package contains the headless command line interface and the privileged
 helper it calls for the few actions that need root, such as writing hosts
 entries and binding the low ports.
CTL

# -Zxz, not the modern default: dpkg only learned zstd in 1.21, so a package
# built with the default would refuse to install on every release before 21.10.
# xz has been readable since 1.17, which covers the whole supported range.
# --root-owner-group keeps the build reproducible off a non-root builder.
mkdir -p "$OUT_DIR"
DEB="$OUT_DIR/${PKG}_${VERSION}_${ARCH}.deb"
dpkg-deb --build -Zxz --root-owner-group "$ROOT" "$DEB" >/dev/null

echo "built $DEB ($(du -h "$DEB" | cut -f1))"
