//! Reproduce, in one long-lived process, exactly what the GUI does around a
//! create: reconcile as start-up does, probe every site the way the site list
//! does, create a site, then probe it on the same schedule the window uses.
use wppond_app::{ops, AppState};

fn show(tag: &str, a: &wppond_app::access::SiteAccess) {
    println!(
        "[{tag:>8}] ok={} hosts={} resolves={} router_up={} backend_up={} grant={} msgs={:?}",
        a.ok, a.hosts_entry, a.resolves, a.router_up, a.backend_up, a.needs_port_grant, a.messages
    );
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let state = AppState::init().expect("init");
    // What reconcile_on_start does to the store.
    let n = wppond_store::repo::sites::mark_all_stopped(&state.db).unwrap();
    println!("start-up: marked {n} site(s) stopped\n");

    println!("--- what the site list probes for existing sites at start-up ---");
    for s in ops::list_sites(&state).unwrap() {
        let a = ops::site_access(&state, s.id).await.unwrap();
        show(&format!("{} ", s.name), &a);
        println!("           status shown in UI = {}", s.status);
    }

    let name = std::env::args().nth(1).unwrap_or_else(|| "guiseq".into());
    println!("\n--- create {name} (as the New Site dialog does) ---");
    let t0 = std::time::Instant::now();
    let dto = ops::create_site(
        &state,
        &wppond_app::dto::CreateSiteOpts {
            name: name.clone(),
            domain: None,
            php_version: None,
            wp_version: None,
            title: name.clone(),
            admin_user: "admin".into(),
            admin_password: "admin".into(),
            admin_email: "admin@example.com".into(),
        },
    )
    .await
    .expect("create");
    println!(
        "created in {:?}: status={} warnings={:?}",
        t0.elapsed(),
        dto.status,
        dto.warnings
    );

    // The window probes immediately, then once more 2.5s later, and never again.
    show("t=0", &ops::site_access(&state, dto.id).await.unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    show("t=2.5", &ops::site_access(&state, dto.id).await.unwrap());
    for i in 1..=4 {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        show(
            &format!("t={}", 2 + i * 5),
            &ops::site_access(&state, dto.id).await.unwrap(),
        );
    }
    println!("\nHTTP check: {}", reqwest_like(&dto.domain));
    let _ = ops::stop_site(&state, dto.id).await;
    let _ = ops::delete_site(&state, dto.id).await;
}

/// Fetch the site's front page through the front proxy, like the browser.
fn reqwest_like(domain: &str) -> String {
    let out = std::process::Command::new("curl")
        .args([
            "-s",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "--max-time",
            "10",
            &format!("http://{domain}/"),
        ])
        .output();
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
        Err(e) => e.to_string(),
    }
}
