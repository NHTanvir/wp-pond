use crate::db::Db;
use crate::error::Result;
use crate::models::Blueprint;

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
