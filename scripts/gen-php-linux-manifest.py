#!/usr/bin/env python3
"""Generate the pinned Linux .deb manifest for PHP versions with no static build.

static-php-cli publishes single-binary Linux builds for 8.0+ only, so 5.x and
7.x would otherwise be unavailable on Linux. Those versions exist as prebuilt
packages, but two things about where they come from matter more than
convenience:

**Frozen archives only.** The ondrej/php PPA was the obvious source and is the
wrong one: Launchpad deletes superseded binaries, so a pinned URL that worked
when this was generated returns 404 later — which is exactly what happened, and
PHP 7.3 stopped installing with a bare "status code 404". Debian's
archive.debian.org and Ubuntu's archive.ubuntu.com keep released binaries
indefinitely, so every URL here comes from one of them.

**The oldest release that carries the version.** glibc is forward compatible and
not backward compatible, so a bundle built on a newer distribution will not load
on an older one. Each bundle therefore records the glibc it needs, and the app
offers a version only to a host that can run it. Nothing is pinned from whatever
release this script happens to run on.

Usage:  python3 scripts/gen-php-linux-manifest.py > dist/manifests/php-linux-deb.json
"""
import datetime
import gzip
import json
import re
import sys
import urllib.error
import urllib.request

DEBIAN = "http://archive.debian.org/debian/"
UBUNTU = "http://archive.ubuntu.com/ubuntu/"

# WordPress needs mysqli; the rest are what a real WP install expects to have.
# "cgi" matters for PHP < 5.4, which predates the built-in web server and can
# only be served over FastCGI.
EXTRA = ["mysql", "mbstring", "gd", "curl", "xml", "zip", "intl", "bcmath",
         "soap", "cgi"]

# Each entry: label, package prefix, binary name, base url, index urls,
# versions wanted, and the glibc the resulting binaries require.
#
# The glibc figures are the release's own: jessie 2.19, stretch 2.24,
# bionic 2.27, buster 2.28, bullseye 2.31. A host below that cannot load the
# bundle at all, which is why the number travels with it.
SOURCES = [
    ("jessie", "php5", "php5", DEBIAN,
     [f"{DEBIAN}dists/jessie/main/binary-amd64/Packages.gz"], [None], "2.19"),
    ("stretch", "php7.0", "php7.0", DEBIAN,
     [f"{DEBIAN}dists/stretch/main/binary-amd64/Packages.gz"], ["7.0"], "2.24"),
    ("bionic", "php7.2", "php7.2", UBUNTU,
     [f"{UBUNTU}dists/bionic-updates/main/binary-amd64/Packages.gz",
      f"{UBUNTU}dists/bionic/main/binary-amd64/Packages.gz",
      f"{UBUNTU}dists/bionic/universe/binary-amd64/Packages.gz"], ["7.2"], "2.27"),
    ("buster", "php7.3", "php7.3", DEBIAN,
     [f"{DEBIAN}dists/buster/main/binary-amd64/Packages.gz"], ["7.3"], "2.28"),
    ("bullseye", "php7.4", "php7.4", DEBIAN,
     [f"{DEBIAN}dists/bullseye/main/binary-amd64/Packages.gz"], ["7.4"], "2.31"),
    # 5.2-5.5 survive only in the frozen Debian archives.
    ("wheezy", "php5", "php5", DEBIAN,
     [f"{DEBIAN}dists/wheezy/main/binary-amd64/Packages.gz"], [None], "2.13"),
    ("squeeze", "php5", "php5", DEBIAN,
     [f"{DEBIAN}dists/squeeze/main/binary-amd64/Packages.gz"], [None], "2.11"),
    ("lenny", "php5", "php5", DEBIAN,
     [f"{DEBIAN}dists/lenny/main/binary-amd64/Packages.gz"], [None], "2.7"),
    ("etch", "php5", "php5", DEBIAN,
     [f"{DEBIAN}dists/etch/main/binary-amd64/Packages.gz"], [None], "2.3"),
]

# Provided by any host new enough to run this; bundling them would fight the
# system loader (or, for glibc, simply not work).
SKIP = {
    "libc6", "libgcc-s1", "libstdc++6", "zlib1g", "debconf", "ucf", "dpkg",
    "base-files", "libcrypt1", "libgcc1", "multiarch-support", "mime-support",
    "sensible-utils", "lsb-base", "adduser", "passwd", "init-system-helpers",
    "systemd", "tzdata", "ca-certificates", "openssl", "perl", "perl-base",
    "perl-modules", "debianutils", "coreutils", "libc6-i686", "libc-bin",
}


def load(base, index_urls):
    pkgs, provides = {}, {}
    for url in index_urls:
        sys.stderr.write(f"index {url}\n")
        try:
            raw = gzip.decompress(urllib.request.urlopen(url, timeout=300).read())
        except urllib.error.HTTPError as e:
            sys.stderr.write(f"  unavailable ({e.code})\n")
            continue
        for blk in raw.decode("utf-8", "replace").split("\n\n"):
            m = re.search(r"^Package: (\S+)$", blk, re.M)
            if not m or m.group(1) in pkgs:
                continue
            f = re.search(r"^Filename: (\S+)$", blk, re.M)
            d = re.search(r"^Depends: (.+)$", blk, re.M)
            p = re.search(r"^Provides: (.+)$", blk, re.M)
            ver = re.search(r"^Version: (?:\d+:)?(\d+\.\d+\.\d+)", blk, re.M)
            pkgs[m.group(1)] = {
                "url": base + f.group(1) if f else None,
                "deps": d.group(1) if d else "",
                "version": ver.group(1) if ver else None,
            }
            for tok in (p.group(1).split(",") if p else []):
                t = tok.strip().split()[0] if tok.strip() else ""
                if t:
                    provides.setdefault(t, m.group(1))
    return pkgs, provides


def closure(roots, pkgs, provides):
    seen, order, stack = set(), [], list(roots)
    while stack:
        cur = stack.pop()
        name = cur if cur in pkgs else provides.get(cur)
        if not name or name in seen or name in SKIP:
            continue
        seen.add(name)
        order.append(name)
        for alt in pkgs[name]["deps"].split(","):
            alt = alt.strip()
            if not alt:
                continue
            # First alternative of an "a | b" choice, matching apt's default.
            dep = re.split(r"[\s(]", alt.split("|")[0].strip())[0]
            if dep and dep not in SKIP:
                stack.append(dep)
    return order


def head_ok(url):
    req = urllib.request.Request(url, method="HEAD")
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status == 200
    except Exception:
        return False


def main():
    out = {
        "generated": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat(),
        "note": "Generated by scripts/gen-php-linux-manifest.py — do not edit by hand. "
                "Sources are frozen archives only; a PPA deletes superseded binaries "
                "and its URLs rot.",
        "versions": {},
    }
    for label, pkg_tpl, bin_tpl, base, index_urls, wanted, min_glibc in SOURCES:
        pkgs, provides = load(base, index_urls)
        if not pkgs:
            sys.stderr.write(f"{label}: no index, skipped\n")
            continue
        for v in wanted:
            root = (pkg_tpl.format(v=v) if v else pkg_tpl) + "-cli"
            if root not in pkgs:
                sys.stderr.write(f"{label}: {root} absent\n")
                continue
            prefix = pkg_tpl.format(v=v) if v else pkg_tpl
            roots = [root] + [f"{prefix}-{e}" for e in EXTRA]
            roots = [r for r in roots if r in pkgs]
            urls = [pkgs[p]["url"] for p in closure(roots, pkgs, provides) if pkgs[p]["url"]]
            full = pkgs[root]["version"]
            if not full or not urls:
                sys.stderr.write(f"{label}: {root} unusable\n")
                continue
            if full in out["versions"]:
                continue
            name = bin_tpl.format(v=v) if v else bin_tpl
            entry = {
                "exe": "usr/bin/" + name,
                "min_glibc": min_glibc,
                "debs": sorted(urls),
            }
            # PHP gained its built-in web server in 5.4; older releases must be
            # served over FastCGI, so record the CGI binary for them.
            if f"{prefix}-cgi" in pkgs and any(f"/{prefix}-cgi_" in u for u in urls):
                entry["cgi"] = f"usr/bin/{name}-cgi"
            out["versions"][full] = entry
            sys.stderr.write(f"{label}: php {full} <- {len(urls)} debs (glibc {min_glibc})\n")

    # Every URL is checked now rather than discovered to be gone by a user
    # months later, which is how the previous manifest failed.
    sys.stderr.write("verifying every pinned URL…\n")
    missing = []
    for version, entry in out["versions"].items():
        for url in entry["debs"]:
            if not head_ok(url):
                missing.append((version, url))
    if missing:
        for version, url in missing:
            sys.stderr.write(f"MISSING {version}: {url}\n")
        sys.exit(f"{len(missing)} pinned URLs are not downloadable; refusing to write a manifest that cannot install")
    sys.stderr.write(f"all URLs verified across {len(out['versions'])} versions\n")

    json.dump(out, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
