//! wppond-app — the WP Pond desktop application (Tauri 2).
//!
//! Thin `#[tauri::command]` wrappers delegate straight to [`ops`]; all real work
//! lives in the engine ([`state::AppState`] + [`ops`]). See plan §10.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use tauri::Manager;
use wppond_router::Router;

use wppond_app::dto::{CreateSiteOpts, SiteDto};
use wppond_app::{access, ops, AppState, CmdError};

/// The engine, shared by every command.
///
/// Deliberately **not** behind one big mutex. Each subsystem already guards its
/// own state (the store holds a mutex over its connection, the supervisor and
/// the router over their process handles), and a single lock around all of them
/// meant a long operation — downloading a PHP release, moving WordPress between
/// versions — blocked every other command, including the ones the UI needs to
/// stay responsive. The window froze for the duration.
type AppStateHandle = Arc<AppState>;

#[tauri::command]
async fn list_php_versions(
    state: tauri::State<'_, AppStateHandle>,
) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::list_php_versions(&s).await
}

#[tauri::command]
async fn list_sites(state: tauri::State<'_, AppStateHandle>) -> Result<Vec<SiteDto>, CmdError> {
    let s = state.inner().clone();
    ops::list_sites(&s)
}

#[tauri::command]
async fn create_site(
    state: tauri::State<'_, AppStateHandle>,
    opts: CreateSiteOpts,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::create_site(&s, &opts).await
}

#[tauri::command]
async fn start_site(state: tauri::State<'_, AppStateHandle>, id: i64) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::start_site(&s, id).await
}

#[tauri::command]
async fn stop_site(state: tauri::State<'_, AppStateHandle>, id: i64) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::stop_site(&s, id).await
}

#[tauri::command]
async fn delete_site(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::delete_site(&s, id).await
}

#[tauri::command]
async fn set_xdebug(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    on: bool,
) -> Result<(), CmdError> {
    let s = state.inner().clone();
    ops::set_xdebug(&s, id, on)
}

#[tauri::command]
async fn list_blueprints(
    state: tauri::State<'_, AppStateHandle>,
) -> Result<Vec<wppond_store::Blueprint>, CmdError> {
    let s = state.inner().clone();
    ops::list_blueprints(&s)
}

#[tauri::command]
async fn create_blueprint(
    state: tauri::State<'_, AppStateHandle>,
    name: String,
    php_version: String,
    wp_version: String,
) -> Result<i64, CmdError> {
    let s = state.inner().clone();
    ops::create_blueprint(&s, &name, &php_version, &wp_version)
}

#[tauri::command]
async fn export_site(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    dest: String,
) -> Result<String, CmdError> {
    let s = state.inner().clone();
    ops::export_site(&s, id, std::path::PathBuf::from(dest))
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
async fn import_site(
    state: tauri::State<'_, AppStateHandle>,
    zip: String,
    name: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::import_site(&s, std::path::PathBuf::from(zip), &name).await
}

#[tauri::command]
async fn clone_site(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    new_name: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::clone_site(&s, id, &new_name).await
}

#[tauri::command]
async fn open_mailpit(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
) -> Result<String, CmdError> {
    let s = state.inner().clone();
    ops::open_mailpit(&s, id).await
}

#[tauri::command]
async fn stop_mailpit(state: tauri::State<'_, AppStateHandle>, id: i64) -> Result<(), CmdError> {
    let s = state.inner().clone();
    ops::stop_mailpit(&s, id).await
}

#[tauri::command]
async fn enable_adminer(
    state: tauri::State<'_, AppStateHandle>,
    site_id: i64,
) -> Result<String, CmdError> {
    let s = state.inner().clone();
    ops::enable_adminer(&s, site_id).await
}

#[tauri::command]
async fn change_php_version(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    version: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::change_php_version(&s, id, &version).await
}

#[tauri::command]
async fn list_wp_versions(
    state: tauri::State<'_, AppStateHandle>,
) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::list_wp_versions(&s).await
}

#[tauri::command]
async fn change_wp_version(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    version: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::change_wp_version(&s, id, &version).await
}

#[tauri::command]
async fn set_site_https(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    on: bool,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::set_site_https(&s, id, on).await
}

#[tauri::command]
async fn change_domain(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    domain: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::change_domain(&s, id, &domain).await
}

#[tauri::command]
async fn wp_admin_login(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    user: Option<String>,
) -> Result<String, CmdError> {
    let s = state.inner().clone();
    ops::wp_admin_login(&s, id, user.as_deref()).await
}

#[tauri::command]
async fn list_admin_users(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::list_admin_users(&s, id).await
}

#[tauri::command]
async fn list_db_engines() -> Result<Vec<ops::DbEngineOption>, CmdError> {
    Ok(ops::list_db_engines())
}

#[tauri::command]
async fn list_db_versions(
    state: tauri::State<'_, AppStateHandle>,
    engine: String,
) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::list_db_versions(&s, &engine).await
}

#[tauri::command]
async fn change_database(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    engine: String,
    version: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::change_database(&s, id, &engine, &version).await
}

#[tauri::command]
async fn list_web_servers(
    state: tauri::State<'_, AppStateHandle>,
) -> Result<Vec<ops::WebServerOption>, CmdError> {
    let s = state.inner().clone();
    Ok(ops::list_web_servers(&s))
}

#[tauri::command]
async fn change_web_server(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
    server: String,
) -> Result<SiteDto, CmdError> {
    let s = state.inner().clone();
    ops::change_web_server(&s, id, &server).await
}

#[tauri::command]
async fn site_access(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
) -> Result<access::SiteAccess, CmdError> {
    let s = state.inner().clone();
    ops::site_access(&s, id).await
}

#[tauri::command]
async fn fix_site_access(
    state: tauri::State<'_, AppStateHandle>,
    id: i64,
) -> Result<access::SiteAccess, CmdError> {
    let s = state.inner().clone();
    ops::fix_site_access(&s, id).await
}

#[tauri::command]
async fn trust_ssl(state: tauri::State<'_, AppStateHandle>) -> Result<Vec<String>, CmdError> {
    let s = state.inner().clone();
    ops::trust_ssl(&s).await
}

#[tauri::command]
fn open_url(url: String) -> Result<(), CmdError> {
    open::that(&url).map_err(|e| CmdError::Internal(e.to_string()))
}

#[tauri::command]
async fn open_folder(state: tauri::State<'_, AppStateHandle>, id: i64) -> Result<(), CmdError> {
    let s = state.inner().clone();
    let site = wppond_store::repo::sites::get_site(&s.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let path = s.paths.site_app(&site.name);
    open::that(path).map_err(|e| CmdError::Internal(e.to_string()))
}

#[tauri::command]
async fn open_shell(state: tauri::State<'_, AppStateHandle>, id: i64) -> Result<(), CmdError> {
    let s = state.inner().clone();
    let site = wppond_store::repo::sites::get_site(&s.db, id)?
        .ok_or_else(|| CmdError::NotFound(format!("site {id}")))?;
    let path = s.paths.site_app(&site.name);
    open_terminal_at(&path)
}

/// Open a terminal in `dir`.
///
/// Every candidate is given the directory as an argument rather than inheriting
/// it from `current_dir`. The modern Linux terminals are D-Bus activated: the
/// command this runs is a client that asks a long-running server to make the
/// window, so the window inherits the *server's* directory and the client's is
/// discarded. Ptyxis, GNOME Terminal and GNOME Console all work that way, which
/// is why the button opened a terminal in the home directory — nowhere near the
/// site — or appeared to do nothing at all.
///
/// `current_dir` is still set, for the few that honour it and as a fallback for
/// any whose flag is refused.
fn open_terminal_at(dir: &std::path::Path) -> Result<(), CmdError> {
    let d = dir.display().to_string();

    #[cfg(windows)]
    let candidates: Vec<(&str, Vec<String>)> = vec![
        // Windows Terminal ships with Windows 11 and is installable on 10; cmd
        // is always there, so one of the two always answers.
        ("wt", vec!["-d".into(), d.clone()]),
        (
            "cmd",
            vec!["/k".into(), "cd".into(), "/d".into(), d.clone()],
        ),
    ];
    #[cfg(target_os = "macos")]
    let candidates: Vec<(&str, Vec<String>)> =
        vec![("open", vec!["-a".into(), "Terminal".into(), d.clone()])];
    #[cfg(all(unix, not(target_os = "macos")))]
    let candidates: Vec<(&str, Vec<String>)> = vec![
        // Named terminals first, each with the flag it actually understands.
        // The generic `x-terminal-emulator` alternative is last: it may point at
        // any of these and there is no directory flag they all accept, so it is
        // only worth trying once nothing else has answered.
        (
            "ptyxis",
            vec!["--new-window".into(), format!("--working-directory={d}")],
        ),
        ("gnome-terminal", vec![format!("--working-directory={d}")]),
        ("kgx", vec![format!("--working-directory={d}")]),
        ("konsole", vec!["--workdir".into(), d.clone()]),
        ("xfce4-terminal", vec![format!("--working-directory={d}")]),
        ("tilix", vec![format!("--working-directory={d}")]),
        ("terminator", vec![format!("--working-directory={d}")]),
        ("foot", vec![format!("--working-directory={d}")]),
        ("alacritty", vec!["--working-directory".into(), d.clone()]),
        ("kitty", vec!["--directory".into(), d.clone()]),
        ("wezterm", vec!["start".into(), "--cwd".into(), d.clone()]),
        ("xterm", vec![]),
        ("x-terminal-emulator", vec![]),
    ];

    let mut tried = Vec::new();
    for (program, args) in &candidates {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).current_dir(dir);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let Ok(mut child) = cmd.spawn() else {
            tried.push(*program);
            continue;
        };
        // Spawning proves the binary exists, not that it accepted the
        // arguments. A D-Bus client refuses an unknown flag and exits non-zero
        // within milliseconds having opened nothing, and returning Ok on that
        // left the user pressing a button that did nothing and reported
        // success.
        if terminal_failed_immediately(&mut child) {
            tried.push(*program);
            continue;
        }
        return Ok(());
    }
    Err(CmdError::Internal(format!(
        "no terminal emulator could be started (tried {})",
        tried.join(", ")
    )))
}

/// Whether a just-spawned terminal gave up straight away.
///
/// Brief on purpose: a client/server terminal returns almost at once, and one
/// that owns its own window never returns at all, so anything still alive at
/// the end of the window has opened something.
fn terminal_failed_immediately(child: &mut std::process::Child) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(600);
    while std::time::Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return !status.success(),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(40)),
            Err(_) => return false,
        }
    }
    false
}

/// Bring the store back in line with reality at start-up.
///
/// The supervisor's registry lives in memory, so this run owns no processes no
/// matter what the last one left behind. A row still claiming "running" makes
/// the UI offer Stop, which reaches nothing, and any service the previous run
/// left holding a port would make the next start fail — so each site's recorded
/// pids are reaped and every status is reset.
fn reconcile_on_start(state: &AppState) {
    let sites = match wppond_store::repo::sites::list_sites(&state.db) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("could not read sites at start-up: {e}");
            return;
        }
    };
    for site in &sites {
        let run = state.paths.site_dir(&site.name).join("run");
        for kind in ["nginx", "apache", "php", "mariadb"] {
            let pid_file = run.join(format!("{kind}.pid"));
            if pid_file.exists() {
                tauri::async_runtime::block_on(wppond_supervisor::reap_stale(&pid_file));
            }
        }
    }
    // The front proxy is left behind the same way a site's services are — and
    // its workers survive their master, holding 80/443 with a configuration
    // from a previous session.
    let router_pid = state.paths.router_dir().join("logs").join("nginx.pid");
    if let Ok(text) = std::fs::read_to_string(&router_pid) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            if wppond_supervisor::pid_alive(pid) {
                tracing::info!(pid, "reaping a front proxy left over from an earlier run");
                wppond_router::signal_process_group(pid);
            }
        }
        let _ = std::fs::remove_file(&router_pid);
    }
    match wppond_store::repo::sites::mark_all_stopped(&state.db) {
        Ok(n) if n > 0 => tracing::info!(sites = n, "reset stale running status at start-up"),
        Ok(_) => {}
        Err(e) => tracing::warn!("could not reset site status: {e}"),
    }
}

fn main() {
    let state = AppState::init().expect("failed to initialize WP Pond");
    let _guard = wppond_core::logging::init(&state.paths.log_dir()).ok();

    // One owner of the sites at a time. A second window would supervise the
    // same services and take ports 80/443 from the first, which then goes on
    // believing it still has them.
    let _lock = match wppond_app::InstanceLock::acquire(&state.paths) {
        Ok(lock) => lock,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    tracing::info!(data = %state.paths.data_dir().display(), "WP Pond starting");
    reconcile_on_start(&state);
    let handle: AppStateHandle = Arc::new(state);

    tauri::Builder::default()
        .manage(handle)
        .setup(|app| {
            // Long operations report through the engine; the window is where
            // that has to end up, or a download still looks like a hang.
            use tauri::Emitter as _;
            let state = app.state::<AppStateHandle>().inner().clone();
            let emitter = app.handle().clone();
            state.on_progress(move |event| {
                let _ = emitter.emit("wppond://progress", event);
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // On window close, stop the front router and every supervised service so
            // no nginx/php/mariadb children are orphaned (Job Objects + explicit stop).
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                let st = window.state::<AppStateHandle>().inner().clone();
                tauri::async_runtime::block_on(async move {
                    let _ = st.router.stop().await;
                    let _ = st.supervisor.stop_all().await;
                });
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_sites,
            list_php_versions,
            create_site,
            start_site,
            stop_site,
            delete_site,
            set_xdebug,
            list_blueprints,
            create_blueprint,
            export_site,
            import_site,
            clone_site,
            open_mailpit,
            stop_mailpit,
            enable_adminer,
            change_php_version,
            list_wp_versions,
            change_wp_version,
            set_site_https,
            change_domain,
            wp_admin_login,
            list_admin_users,
            list_db_engines,
            list_db_versions,
            change_database,
            list_web_servers,
            change_web_server,
            site_access,
            fix_site_access,
            trust_ssl,
            open_url,
            open_folder,
            open_shell
        ])
        .run(tauri::generate_context!())
        .expect("error while running WP Pond");
}

#[cfg(test)]
mod tests {
    /// Every command the frontend calls by name must be registered.
    ///
    /// The two halves are strings in different files, so a renamed command
    /// leaves a button that fails at runtime with "command not found" and
    /// nothing at build time. That is not a class of bug worth finding by
    /// clicking every control.
    #[test]
    fn the_frontend_calls_no_command_that_does_not_exist() {
        let js = include_str!("../ui/app.js");
        let rs = include_str!("main.rs");

        let handler = rs
            .split_once("generate_handler![")
            .expect("the handler list")
            .1;
        let handler = handler.split_once(']').expect("end of the list").0;
        let registered: Vec<&str> = handler
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        // `invoke('name'` / `call('name'` with a literal name. Dynamically
        // chosen names cannot be checked here and are few.
        let mut called = Vec::new();
        for prefix in ["invoke('", "call('"] {
            for (_, rest) in js
                .match_indices(prefix)
                .map(|(i, _)| (i, &js[i + prefix.len()..]))
            {
                if let Some(name) = rest.split('\'').next() {
                    if !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
                    {
                        called.push(name);
                    }
                }
            }
        }
        assert!(called.len() > 15, "found only {} calls", called.len());

        let missing: Vec<&str> = called
            .iter()
            .copied()
            .filter(|c| !registered.contains(c))
            .collect();
        assert!(
            missing.is_empty(),
            "the UI calls commands that are not registered: {missing:?}"
        );
    }
}
