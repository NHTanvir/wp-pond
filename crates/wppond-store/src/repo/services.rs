use rusqlite::params;

use crate::db::Db;
use crate::error::Result;
use crate::models::Service;

/// Insert or update a service row, keyed by `(site_id, kind)`.
pub fn upsert_service(db: &Db, s: &Service) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO services (site_id,kind,pid,port,status) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(site_id,kind) DO UPDATE SET
                 pid=excluded.pid, port=excluded.port, status=excluded.status",
            params![
                s.site_id,
                s.kind,
                s.pid.map(|p| p as i64),
                s.port.map(|p| p as i64),
                s.status
            ],
        )?;
        Ok(())
    })
}

pub fn services_for_site(db: &Db, site_id: i64) -> Result<Vec<Service>> {
    db.with_conn(|c| {
        let mut stmt =
            c.prepare("SELECT id,site_id,kind,pid,port,status FROM services WHERE site_id=?1")?;
        let rows = stmt.query_map([site_id], |r| {
            Ok(Service {
                id: r.get(0)?,
                site_id: r.get(1)?,
                kind: r.get(2)?,
                pid: r.get::<_, Option<i64>>(3)?.map(|v| v as u32),
                port: r.get::<_, Option<i64>>(4)?.map(|v| v as u16),
                status: r.get(5)?,
            })
        })?;
        rows.collect()
    })
}
