# Security policy

## Supported versions

WP Pond is pre-1.0. Security fixes land on the `develop` branch and ship in the
next release; older builds are not patched.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem.

Report it privately through GitHub instead:
[Report a vulnerability](https://github.com/NHTanvir/wp-pond/security/advisories/new).
Include what an attacker can do, the steps to reproduce it, and the OS and
architecture you tested on.

The maintainer will acknowledge the report and keep you updated on the fix.
Once it ships, the advisory is published with credit to you, unless you would
rather stay anonymous.

## What is most sensitive

These parts of WP Pond deserve the closest look:

- **The elevated helper** (`wppond-helper`). It edits the hosts file, trusts the
  local certificate authority and grants the privileged-port capability. It must
  only ever perform its enumerated actions, and never act on an arbitrary path.
- **The local certificate authority** (`wppond-tls`). Its private key can sign a
  certificate for any domain, so it must never be readable by other users.
- **Runtime downloads** (`wppond-runtime`). PHP, MySQL, MariaDB, nginx, Apache
  and WP-CLI are downloaded on demand and run on the user's machine, so where
  each one comes from and how it is verified matters.
- **Site exports and imports.** An archive from someone else must not be able
  to write outside the site it creates.
