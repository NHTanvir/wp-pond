use wppond_store::repo::{services, sites};
use wppond_store::{Db, NewSite, Service, SiteStatus};

fn sample() -> NewSite {
    NewSite {
        name: "demo".into(),
        domain: "demo.local".into(),
        path: "D:/wppond/data/sites/demo".into(),
        php_version: "8.5.5".into(),
        web_server: "nginx".into(),
        db_engine: "mariadb".into(),
        db_version: "11.8.8".into(),
        db_name: "demo".into(),
        http_port: 10000,
        https_port: 20000,
        https: false,
    }
}

#[test]
fn migrations_and_site_crud() {
    let db = Db::open_in_memory().unwrap();

    let s = sites::create_site(&db, &sample()).unwrap();
    assert_eq!(s.status, SiteStatus::Stopped);
    assert!(!s.xdebug_enabled);

    assert_eq!(sites::list_sites(&db).unwrap().len(), 1);
    assert_eq!(
        sites::get_site_by_domain(&db, "demo.local")
            .unwrap()
            .unwrap()
            .name,
        "demo"
    );

    sites::update_site_status(&db, s.id, SiteStatus::Running).unwrap();
    assert_eq!(
        sites::get_site(&db, s.id).unwrap().unwrap().status,
        SiteStatus::Running
    );

    sites::set_xdebug(&db, s.id, true).unwrap();
    assert!(sites::get_site(&db, s.id).unwrap().unwrap().xdebug_enabled);

    sites::delete_site(&db, s.id).unwrap();
    assert!(sites::list_sites(&db).unwrap().is_empty());
}

#[test]
fn duplicate_domain_is_rejected() {
    let db = Db::open_in_memory().unwrap();
    sites::create_site(&db, &sample()).unwrap();
    let mut dup = sample();
    dup.name = "other".into();
    dup.http_port = 10001;
    dup.https_port = 20001;
    assert!(sites::create_site(&db, &dup).is_err()); // domain UNIQUE violated
}

#[test]
fn service_upsert_and_cascade_delete() {
    let db = Db::open_in_memory().unwrap();
    let s = sites::create_site(&db, &sample()).unwrap();

    services::upsert_service(
        &db,
        &Service {
            id: 0,
            site_id: s.id,
            kind: "nginx".into(),
            pid: Some(1234),
            port: Some(80),
            status: "running".into(),
        },
    )
    .unwrap();
    assert_eq!(services::services_for_site(&db, s.id).unwrap().len(), 1);

    // Upsert same (site_id, kind) updates rather than duplicates.
    services::upsert_service(
        &db,
        &Service {
            id: 0,
            site_id: s.id,
            kind: "nginx".into(),
            pid: None,
            port: Some(80),
            status: "stopped".into(),
        },
    )
    .unwrap();
    let svcs = services::services_for_site(&db, s.id).unwrap();
    assert_eq!(svcs.len(), 1);
    assert_eq!(svcs[0].status, "stopped");

    // Deleting the site cascades to its services.
    sites::delete_site(&db, s.id).unwrap();
    assert!(services::services_for_site(&db, s.id).unwrap().is_empty());
}

#[test]
fn reopening_a_file_db_is_idempotent() {
    let path = std::env::temp_dir().join(format!("wppond-store-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let _db = Db::open(&path).unwrap();
    }
    {
        let _db = Db::open(&path).unwrap(); // migrations already applied; must not error
    }
    let _ = std::fs::remove_file(&path);
}
