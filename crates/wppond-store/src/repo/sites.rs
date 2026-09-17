use rusqlite::{params, OptionalExtension, Row};

use crate::db::Db;
use crate::error::Result;
use crate::models::{NewSite, Site, SiteStatus};

const COLS: &str = "id,name,domain,path,php_version,web_server,db_engine,db_version,db_name,\
http_port,https_port,https,status,xdebug_enabled,created_at,updated_at";

fn row_to_site(r: &Row) -> rusqlite::Result<Site> {
    Ok(Site {
        id: r.get("id")?,
        name: r.get("name")?,
        domain: r.get("domain")?,
        path: r.get("path")?,
        php_version: r.get("php_version")?,
        web_server: r.get("web_server")?,
        db_engine: r.get("db_engine")?,
        db_version: r.get("db_version")?,
        db_name: r.get("db_name")?,
        http_port: r.get::<_, i64>("http_port")? as u16,
        https_port: r.get::<_, i64>("https_port")? as u16,
        https: r.get::<_, i64>("https")? != 0,
        status: SiteStatus::parse(&r.get::<_, String>("status")?),
        xdebug_enabled: r.get::<_, i64>("xdebug_enabled")? != 0,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

pub fn create_site(db: &Db, n: &NewSite) -> Result<Site> {
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO sites
             (name,domain,path,php_version,web_server,db_engine,db_version,db_name,
              http_port,https_port,https)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                n.name,
                n.domain,
                n.path,
                n.php_version,
                n.web_server,
                n.db_engine,
                n.db_version,
                n.db_name,
                n.http_port as i64,
                n.https_port as i64,
                n.https as i64
            ],
        )?;
        let id = c.last_insert_rowid();
        c.query_row(
            &format!("SELECT {COLS} FROM sites WHERE id=?1"),
            [id],
            row_to_site,
        )
    })
}

pub fn list_sites(db: &Db) -> Result<Vec<Site>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(&format!("SELECT {COLS} FROM sites ORDER BY name"))?;
        let rows = stmt.query_map([], row_to_site)?;
        rows.collect()
    })
}

pub fn get_site(db: &Db, id: i64) -> Result<Option<Site>> {
    db.with_conn(|c| {
        c.query_row(
            &format!("SELECT {COLS} FROM sites WHERE id=?1"),
            [id],
            row_to_site,
        )
        .optional()
    })
}

pub fn get_site_by_domain(db: &Db, domain: &str) -> Result<Option<Site>> {
    db.with_conn(|c| {
        c.query_row(
            &format!("SELECT {COLS} FROM sites WHERE domain=?1"),
            [domain],
            row_to_site,
        )
        .optional()
    })
}

pub fn update_site_status(db: &Db, id: i64, status: SiteStatus) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET status=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, status.as_str()],
        )?;
        Ok(())
    })
}

pub fn set_xdebug(db: &Db, id: i64, on: bool) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET xdebug_enabled=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, on as i64],
        )?;
        Ok(())
    })
}

pub fn update_php_version(db: &Db, id: i64, php_version: &str) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET php_version=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, php_version],
        )?;
        Ok(())
    })
}

/// Record the engine and version a site's database now runs on.
///
/// One statement, because they only ever change together: an engine without its
/// version names a runtime that was never downloaded.
pub fn update_database(db: &Db, id: i64, engine: &str, version: &str) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET db_engine=?2, db_version=?3, \
             updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, engine, version],
        )?;
        Ok(())
    })
}

/// Turn HTTPS on or off for a site.
pub fn set_https(db: &Db, id: i64, on: bool) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET https=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, on as i64],
        )?;
        Ok(())
    })
}

/// Move a site to a different domain.
///
/// The site's directory, database and slug keep their original name — only the
/// hostname it answers to changes, so an existing site is never relocated on
/// disk to rename it.
pub fn update_domain(db: &Db, id: i64, domain: &str) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET domain=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, domain],
        )?;
        Ok(())
    })
}

pub fn update_web_server(db: &Db, id: i64, web_server: &str) -> Result<()> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET web_server=?2, updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id=?1",
            params![id, web_server],
        )?;
        Ok(())
    })
}

/// Mark every site stopped.
///
/// Run at start-up: the supervisor's registry lives in memory, so after the app
/// restarts it owns no processes, and a row still claiming "running" makes the
/// UI offer Stop (which reaches nothing) instead of Start.
pub fn mark_all_stopped(db: &Db) -> Result<usize> {
    db.with_conn(|c| {
        c.execute(
            "UPDATE sites SET status='stopped', updated_at=strftime('%Y-%m-%dT%H:%M:%SZ','now') \
             WHERE status<>'stopped'",
            [],
        )
    })
}

pub fn delete_site(db: &Db, id: i64) -> Result<()> {
    db.with_conn(|c| {
        c.execute("DELETE FROM sites WHERE id=?1", [id])?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NewSite;

    fn seed(db: &Db) -> Site {
        create_site(
            db,
            &NewSite {
                name: "demo".into(),
                domain: "demo.local".into(),
                path: "/sites/demo".into(),
                php_version: "8.5.5".into(),
                web_server: "nginx".into(),
                db_engine: "mariadb".into(),
                db_version: "11.8.8".into(),
                db_name: "demo".into(),
                http_port: 10000,
                https_port: 20000,
                https: false,
            },
        )
        .expect("create")
    }

    #[test]
    fn the_switchable_fields_persist() {
        let db = Db::open_in_memory().unwrap();
        let site = seed(&db);

        update_php_version(&db, site.id, "7.4.33").unwrap();
        update_database(&db, site.id, "mysql", "8.4.6").unwrap();
        update_web_server(&db, site.id, "apache").unwrap();

        let got = get_site(&db, site.id).unwrap().expect("site");
        assert_eq!(got.php_version, "7.4.33");
        assert_eq!(got.db_engine, "mysql");
        assert_eq!(got.db_version, "8.4.6");
        assert_eq!(got.web_server, "apache");

        // HTTPS is off for a new site and toggles independently.
        assert!(!got.https);
        set_https(&db, site.id, true).unwrap();
        assert!(get_site(&db, site.id).unwrap().unwrap().https);
        // Every switch is a change worth recording.
        assert!(got.updated_at >= site.updated_at);
    }

    #[test]
    fn start_up_reconcile_clears_stale_running_rows() {
        let db = Db::open_in_memory().unwrap();
        let a = seed(&db);
        update_site_status(&db, a.id, SiteStatus::Running).unwrap();

        assert_eq!(mark_all_stopped(&db).unwrap(), 1);
        assert_eq!(
            get_site(&db, a.id).unwrap().unwrap().status,
            SiteStatus::Stopped
        );
        // Idempotent: a second pass has nothing left to change.
        assert_eq!(mark_all_stopped(&db).unwrap(), 0);
    }
}
