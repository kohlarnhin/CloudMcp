// Without the desktop app, functions that only its pages call are unused until the management
// API exposes them to remote consoles.
#![cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub mod admin;
mod cloudflare;
#[cfg(unix)]
mod codex_remote;
#[cfg(feature = "desktop")]
mod commands;
mod executions;
mod files;
mod guard;
mod headless;
#[cfg(target_os = "linux")]
mod landlock;
mod mcp;
#[cfg(feature = "desktop")]
mod nodes;
mod oauth;
#[cfg(feature = "desktop")]
mod permissions;
mod portal;
mod privacy;
mod prompts;
mod proxy;
mod rt;
#[cfg(feature = "desktop")]
mod secrets;
mod server;
mod shares;
mod shell;
mod skills;
mod store;
mod tunnel;
mod worker;

/// When SSH started this app as its askpass helper (remote nodes), answers the prompt and returns
/// the exit code; otherwise returns None.
#[cfg(feature = "desktop")]
pub fn ssh_askpass() -> Option<i32> {
    nodes::is_askpass().then(nodes::askpass)
}

#[cfg(feature = "desktop")]
use std::sync::Arc;
#[cfg(feature = "desktop")]
use store::Store;
#[cfg(feature = "desktop")]
use tauri::Manager;

pub use headless::run as run_headless;

/// `cloudmcp --landlock SPEC -- PROGRAM…`: run PROGRAM inside the Linux command sandbox.
#[cfg(target_os = "linux")]
pub fn run_sandboxed(spec: &str, argv: &[String]) -> Result<(), String> {
    landlock::exec(spec, argv)
}
pub mod cli;
pub use worker::run as run_execution_worker;

#[cfg(feature = "desktop")]
/// Opens the service and the tunnel the way the status page buttons would; a failure shows on
/// the status page as the tunnel error, and the user can retry from there.
async fn auto_start(store: Arc<Store>) {
    let result = match server::start(store.clone()).await {
        Ok(()) => tunnel::start(store.clone()).await,
        Err(e) => Err(e),
    };
    if let Err(e) = result {
        store.live.lock().unwrap().tunnel_error = Some(format!("自动启动失败：{e}"));
    }
}

#[cfg(feature = "desktop")]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let state = Store::open(app.path().app_data_dir()?).map_err(std::io::Error::other)?;
            secrets::init(&state.dir);
            if state.config().auto_start {
                tauri::async_runtime::spawn(auto_start(state.clone()));
            }
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::add_scope,
            commands::remove_scope,
            commands::rename_scope,
            commands::execution_detail,
            commands::cancel_execution,
            commands::save_settings,
            commands::save_agents,
            commands::save_auto_start,
            commands::save_disk,
            commands::start_server,
            commands::stop_server,
            commands::start_tunnel,
            commands::stop_tunnel,
            commands::get_token,
            commands::rotate_token,
            commands::dependencies,
            commands::portal_status,
            commands::cloudflare_login,
            commands::cloudflare_logout,
            commands::cloudflare_setup,
            commands::proxy_list,
            commands::proxy_save,
            commands::proxy_remove,
            commands::proxy_toggle,
            commands::proxy_test,
            commands::proxy_import_sources,
            commands::proxy_parse,
            commands::proxy_import,
            commands::prompts_get,
            commands::prompts_save,
            commands::skill_list,
            commands::skill_read,
            commands::skill_save,
            commands::skill_remove,
            commands::skill_toggle,
            commands::skill_import_sources,
            commands::skill_scan,
            commands::skill_parse,
            commands::skill_import,
            commands::share_save,
            commands::share_remove,
            commands::share_token,
            commands::share_rotate,
            nodes::node_list,
            nodes::node_save,
            nodes::node_remove,
            nodes::ssh_hosts,
            nodes::node_probe,
            nodes::node_install,
            nodes::node_install_key,
            nodes::ssh_key_read,
            nodes::node_call,
            permissions::permissions_status,
            permissions::permission_request,
            permissions::permission_open_settings,
            permissions::permissions_restart
        ])
        .build(tauri::generate_context!())
        .expect("CloudMCP 启动失败")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                let store = app.state::<Arc<Store>>();
                store.cancel_commands();
                let live = store.live.lock().unwrap();
                if let Some(c) = &live.server {
                    c.cancel();
                }
                if let Some(c) = &live.tunnel {
                    c.cancel();
                }
            }
        });
}
