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
        if !claimed_by_site(db, p)? && bindable(p) {
            return Ok(p);
        }
        if p == u16::MAX {
            return Err(StoreError::NoFreePort(base, u16::MAX));
        }
        p += 1;
    }
}
