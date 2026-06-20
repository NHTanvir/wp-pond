use std::net::TcpListener;

use crate::db::Db;
use crate::error::{Result, StoreError};

fn claimed_by_site(db: &Db, port: u16) -> Result<bool> {
    db.with_conn(|c| {
        let n: i64 = c.query_row(
            "SELECT COUNT(*) FROM sites WHERE http_port=?1 OR https_port=?1",
            [port as i64],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    })
}

fn bindable(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// The site backend derives `mariadb_port = http + 2000` and `php_port = http + 1000`,
/// so the allocated http port must leave 2000 of headroom or those derived ports
/// would overflow `u16` and wrap into the privileged/system range.
const PORT_CEILING: u16 = u16::MAX - 2000;

/// Allocate a free `(http, https)` port pair by scanning upward from the bases,
/// skipping ports already claimed by a site or currently bound on loopback.
pub fn allocate_ports(db: &Db, http_base: u16, https_base: u16) -> Result<(u16, u16)> {
    let http = scan(db, http_base)?;
    let https = scan(db, https_base.max(http.saturating_add(1)))?;
    Ok((http, https))
}

fn scan(db: &Db, base: u16) -> Result<u16> {
    let mut p = base.max(1);
    loop {
        if p > PORT_CEILING {
            return Err(StoreError::NoFreePort(base, PORT_CEILING));
        }
        if !claimed_by_site(db, p)? && bindable(p) {
            return Ok(p);
        }
        p += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_returns_distinct_bindable_pair() {
        let db = Db::open_in_memory().unwrap();
        let (http, https) = allocate_ports(&db, 10000, 20000).unwrap();
        assert!(http >= 10000 && https >= 20000);
        assert_ne!(http, https);
        // Derived ports (http + 2000 / + 1000) must never overflow u16.
        assert!(http <= PORT_CEILING);
        assert!(http.checked_add(2000).is_some());
    }

    #[test]
    fn scan_above_ceiling_is_rejected() {
        let db = Db::open_in_memory().unwrap();
        // A base past the ceiling can't yield a usable port (would overflow derived ports).
        assert!(matches!(
            scan(&db, PORT_CEILING + 1),
            Err(StoreError::NoFreePort(_, _))
        ));
    }
}
