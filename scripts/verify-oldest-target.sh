#!/usr/bin/env bash
# Run the installed bundles on the oldest supported target and report what works.
#
# CLAUDE.md requires proving the supported range rather than observing that
# something started on the development machine. This does that for the Linux
# floor: it executes each bundled binary inside the oldest supported release,
# whose glibc is older than anything newer will accept.
#
# Usage:  scripts/verify-oldest-target.sh [image]
# e.g.    scripts/verify-oldest-target.sh ubuntu:18.04
#
# Needs Docker and the runtimes already installed (they are what is tested).
set -uo pipefail

IMAGE="${1:-ubuntu:16.04}"
RUNTIMES="${WPPOND_RUNTIMES:-$HOME/.local/share/wppond/runtimes}"

if [ ! -d "$RUNTIMES" ]; then
  echo "no runtimes at $RUNTIMES — install some first (wppond create / wppond php …)" >&2
  exit 2
fi

echo "target: $IMAGE"
echo "runtimes: $RUNTIMES"
echo

# Each check runs one binary, with the library path the app would give it, and
# passes if the binary prints its version rather than failing to load.
#
# The checks are written to a file and mounted rather than piped into `bash -s`:
# a heredoc on that stdin is consumed by the container's own stdin handling and
# the script silently runs nothing.
INNER="$(mktemp)"
trap 'rm -f "$INNER"' EXIT
cat >"$INNER" <<'IN' 
set -uo pipefail
echo "container glibc: $(ldd --version | head -1 | grep -oE '[0-9]+\.[0-9]+$')"
echo

pass=0; fail=0; skip=0
check() {
  local what="$1" exe="$2" libs="${3:-}" args="${4:---version}"
  if [ ! -x "$exe" ]; then
    printf '  %-26s %s\n' "$what" "not installed, skipped"
    return
  fi
  local out
  if out=$(LD_LIBRARY_PATH="$libs" "$exe" $args 2>&1 | head -3 | tr '\n' ' '); then
    printf '  %-26s RUNS   %s\n' "$what" "${out:0:64}"
    pass=$((pass+1))
  elif [[ "$out" == *"not found (required by"* ]]; then
    # Built against a newer system than this one. The app filters these out on
    # such a host, so a user is never offered them — reported, not a failure.
    printf '  %-26s SKIP   built for a newer system, so not offered here\n' "$what"
    skip=$((skip+1))
  elif [[ "$out" == *"cannot open shared object file"* ]]; then
    # A library that should travel with the bundle does not. This is the case
    # worth catching: it works on a machine that happens to have the library
    # and fails on one that does not, which is how libnuma was found.
    printf '  %-26s FAILS  a bundled library is missing: %s\n' "$what" \
      "$(echo "$out" | grep -oE 'lib[^:]+\.so[^:]*' | head -1)"
    fail=$((fail+1))
  else
    printf '  %-26s FAILS  %s\n' "$what" "${out:0:64}"
    fail=$((fail+1))
  fi
}

# Static single binaries: nothing to point a library path at.
for d in /runtimes/php/*/; do
  v="$(basename "$d")"
  [ -x "$d/php" ] && check "PHP $v (static)" "$d/php" "" "-v"
done

# Package bundles run against the libraries that travel with them.
for d in /runtimes/php/*/; do
  v="$(basename "$d")"
  for exe in "$d"usr/bin/php*; do
    [ -x "$exe" ] || continue
    case "$exe" in *-cgi) continue;; esac
    check "PHP $v (packaged)" "$exe" \
      "$d/usr/lib/x86_64-linux-gnu:$d/lib/x86_64-linux-gnu:$d/usr/lib:$d/lib" "-v"
  done
done

for d in /runtimes/mariadb/*/; do
  v="$(basename "$d")"
  [ -x "$d/bin/mariadbd" ] && check "MariaDB $v" "$d/bin/mariadbd" ""
  [ -x "$d/bin/mysqld" ] && [ ! -x "$d/bin/mariadbd" ] && check "MariaDB $v" "$d/bin/mysqld" ""
done

for d in /runtimes/mysql/*/; do
  v="$(basename "$d")"
  check "MySQL $v" "$d/bin/mysqld" \
    "$d/lib:$d/lib/private:$d/usr/lib/x86_64-linux-gnu:$d/lib/x86_64-linux-gnu"
done

for d in /runtimes/nginx/*/; do
  check "nginx $(basename "$d")" "$d/nginx" "" "-v"
done

for d in /runtimes/apache/*/; do
  v="$(basename "$d")"
  check "Apache $v" "$d/usr/sbin/apache2" \
    "$d/usr/lib/x86_64-linux-gnu:$d/lib/x86_64-linux-gnu" "-v"
done

echo
echo "$pass run, $fail fail, $skip not offered on this target"
[ "$fail" -eq 0 ]
IN

docker run --rm \
  -v "$RUNTIMES":/runtimes:ro \
  -v "$INNER":/verify.sh:ro \
  "$IMAGE" bash /verify.sh
