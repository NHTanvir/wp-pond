#!/usr/bin/env python3
"""Generate the pinned Linux .deb manifest for PHP versions with no static build.

static-php-cli publishes single-binary Linux builds for 8.0+ only, so 5.6 and
7.x would otherwise be unavailable on Linux. Those versions do exist as prebuilt
packages in the ondrej/php PPA, but they are dynamically linked against
libraries a modern distro no longer ships (libpcre.so.3, libxml2.so.2, ...).

The fix is to bundle the full dependency closure with each PHP so the runtime is
self-contained and does not depend on host packages. This script resolves that
closure once and pins every URL; the result is committed and consumed at install
time, so no apt index (17 MB+) is ever fetched on a user's machine.

Packages are taken from Ubuntu 22.04 (jammy) rather than a newer series: the
bundled glibc-linked libraries must be no newer than the host's glibc, and
pinning an older series keeps the bundle working on 22.04 through 26.04+.

Usage:  python3 scripts/gen-php-linux-manifest.py > dist/manifests/php-linux-deb.json
"""
import gzip, io, json, re, sys, urllib.request, datetime

UBUNTU = "http://archive.ubuntu.com/ubuntu/"
OLD_UBUNTU = "http://old-releases.ubuntu.com/ubuntu/"
DEBIAN = "http://archive.debian.org/debian/"
PPA = "https://ppa.launchpadcontent.net/ondrej/php/ubuntu/"

# WordPress needs mysqli; the rest are what a real WP install expects to have.
# "cgi" matters for PHP < 5.4, which predates the built-in web server and can
# only be served over FastCGI.
EXTRA = ["mysql", "mbstring", "gd", "curl", "xml", "zip", "intl", "bcmath",
         "soap", "cgi"]

# Where each PHP generation comes from. Modern releases are in the ondrej PPA;
# 5.2-5.4 predate it and survive only in the frozen Debian/Ubuntu archives.
# Each entry: (label, package prefix, binary name, base url, index urls).
SOURCES = [
    (
        "jammy", "php{v}", "php{v}", PPA,
        [f"{PPA}dists/jammy/main/binary-amd64/Packages.gz",
         f"{UBUNTU}dists/jammy/main/binary-amd64/Packages.gz",
         f"{UBUNTU}dists/jammy-updates/main/binary-amd64/Packages.gz",
         f"{UBUNTU}dists/jammy/universe/binary-amd64/Packages.gz"],
        ["5.6", "7.0", "7.1", "7.2", "7.3", "7.4"],
    ),
    (
        "wheezy", "php5", "php5", DEBIAN,
        [f"{DEBIAN}dists/wheezy/main/binary-amd64/Packages.gz"], [None],
    ),
    (
        "squeeze", "php5", "php5", DEBIAN,
        [f"{DEBIAN}dists/squeeze/main/binary-amd64/Packages.gz"], [None],
    ),
    (
        "lenny", "php5", "php5", DEBIAN,
        [f"{DEBIAN}dists/lenny/main/binary-amd64/Packages.gz"], [None],
    ),
    (
        "etch", "php5", "php5", DEBIAN,
        [f"{DEBIAN}dists/etch/main/binary-amd64/Packages.gz"], [None],
    ),
    (
        "precise", "php5", "php5", OLD_UBUNTU,
        [f"{OLD_UBUNTU}dists/precise/main/binary-amd64/Packages.gz",
         f"{OLD_UBUNTU}dists/precise-updates/main/binary-amd64/Packages.gz"], [None],
    ),
    (
        "lucid", "php5", "php5", OLD_UBUNTU,
        [f"{OLD_UBUNTU}dists/lucid/main/binary-amd64/Packages.gz"], [None],
    ),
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

def load(indexes):
    pkgs, provides = {}, {}
    for base, url in indexes:
        sys.stderr.write(f"index {url}\n")
        raw = gzip.decompress(urllib.request.urlopen(url, timeout=300).read())
        for blk in raw.decode("utf-8", "replace").split("\n\n"):
            m = re.search(r"^Package: (\S+)$", blk, re.M)
            if not m or m.group(1) in pkgs:
                continue
            f = re.search(r"^Filename: (\S+)$", blk, re.M)
            d = re.search(r"^Depends: (.+)$", blk, re.M)
            p = re.search(r"^Provides: (.+)$", blk, re.M)
            # Strip any epoch ("1:7.4.33-30+...") and keep just x.y.z.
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
            # Take the first alternative of an "a | b" choice, matching apt's
            # default preference, and drop any version constraint.
            dep = re.split(r"[\s(]", alt.split("|")[0].strip())[0]
            if dep and dep not in SKIP:
                stack.append(dep)
    return order


def main():
    out = {
        "generated": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat(),
        "note": "Generated by scripts/gen-php-linux-manifest.py — do not edit by hand.",
        "versions": {},
    }
    for label, pkg_tpl, bin_tpl, base, index_urls, wanted in SOURCES:
        pkgs, provides = load([(base, u) for u in index_urls])
        for v in wanted:
            # Archives that shipped a single "php5" carry one version; the PPA
            # is keyed by minor, so the package name embeds it.
            root = pkg_tpl.format(v=v) + "-cli" if v else pkg_tpl + "-cli"
            if root not in pkgs:
                sys.stderr.write(f"{label}: {root} absent\n")
                continue
            prefix = pkg_tpl.format(v=v) if v else pkg_tpl
            roots = [root] + [f"{prefix}-{e}" for e in EXTRA]
            roots = [r for r in roots if r in pkgs]
            c = closure(roots, pkgs, provides)
            urls = [pkgs[p]["url"] for p in c if pkgs[p]["url"]]
            full = pkgs[root]["version"]
            if not full or not urls:
                sys.stderr.write(f"{label}: {root} unusable\n")
                continue
            if full in out["versions"]:
                continue
            name = bin_tpl.format(v=v) if v else bin_tpl
            entry = {"exe": "usr/bin/" + name, "debs": sorted(urls)}
            # PHP gained its built-in web server in 5.4; older releases must be
            # served over FastCGI, so record the CGI binary for them.
            if f"{prefix}-cgi" in pkgs and any(
                f"/{prefix}-cgi_" in u for u in urls
            ):
                entry["cgi"] = f"usr/bin/{name}-cgi"
            out["versions"][full] = entry
            sys.stderr.write(f"{label}: php {full} <- {len(urls)} debs\n")
    json.dump(out, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
