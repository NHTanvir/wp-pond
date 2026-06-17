use rusqlite::params;

use crate::db::Db;
use crate::error::Result;
use crate::models::Blueprint;

/// Insert a blueprint and return its id.
pub fn create_blueprint(
    db: &Db,
    name: &str,
    php_version: &str,
    wp_version: &str,
    plugins_json: &str,
    settings_json: &str,
) -> Result<i64> {
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO blueprints (name, php_version, wp_version, plugins_json, settings_json)
             VALUES (?1,?2,?3,?4,?5)",
            params![name, php_version, wp_version, plugins_json, settings_json],
        )?;
        Ok(c.last_insert_rowid())
    })
}

pub fn list_blueprints(db: &Db) -> Result<Vec<Blueprint>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT id,name,php_version,wp_version,plugins_json,settings_json
             FROM blueprints ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Blueprint {
                id: r.get(0)?,
                name: r.get(1)?,
                php_version: r.get(2)?,
                wp_version: r.get(3)?,
                plugins_json: r.get(4)?,
                settings_json: r.get(5)?,
            })
        })?;
        rows.collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_and_list_blueprints() {
        let db = Db::open_in_memory().unwrap();
        create_blueprint(&db, "default", "8.5.7", "latest", "[]", "{}").unwrap();
        let bps = list_blueprints(&db).unwrap();
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0].name, "default");
        assert_eq!(bps[0].wp_version, "latest");
    }
}
