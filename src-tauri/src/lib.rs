mod admin;
mod commands;
mod engine;
mod gateway;
mod hw;
mod keys;
mod models;
mod process;
mod profiles;
mod settings;

use std::sync::Arc;

use engine::EngineManager;
use gateway::Gateway;
use keys::KeyStore;
use process::{Event, ServerManager};
use settings::SettingsStore;
use tauri::{Emitter, Manager, RunEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use commands::*;
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let root = app.path().app_local_data_dir()?.join("engine");
            app.manage(Arc::new(EngineManager::new(root)));
            let cfg = app.path().app_config_dir()?.join("settings.json");
            app.manage(Arc::new(SettingsStore::load(cfg)));

            let handle = app.handle().clone();
            let server = ServerManager::new(move |e| {
                let _ = match e {
                    Event::Status(s) => handle.emit("server-status", s),
                    Event::Log(l) => handle.emit("server-log", l),
                };
            });
            app.manage(Arc::clone(&server));

            // The gateway listens from startup (idle cost: one socket).
            let db = app.path().app_local_data_dir()?.join("llmix.db");
            let keys = Arc::new(KeyStore::open(&db).map_err(|e| format!("base {}: {e}", db.display()))?);
            app.manage(Arc::clone(&keys));
            let auth = Arc::new(admin::AdminAuth::new(Arc::clone(&keys)));
            app.manage(Arc::clone(&auth));
            let gateway = Gateway::new(server, keys, auth);
            let cfg = app.state::<Arc<SettingsStore>>().get().gateway;
            let g = Arc::clone(&gateway);
            tauri::async_runtime::spawn(async move { g.apply(cfg).await });
            app.manage(gateway);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            list_drives,
            scan_models,
            select_model,
            get_hardware,
            suggest_params,
            get_gpu_usage,
            engine_status,
            engine_check,
            engine_install,
            engine_rollback,
            engine_validate_args,
            commands::profiles::list_profiles,
            commands::profiles::save_profile,
            commands::profiles::delete_profile,
            commands::profiles::reset_profile,
            commands::profiles::set_active_profile,
            commands::profiles::check_profile,
            server::server_start,
            server::server_stop,
            server::server_restart,
            server::server_status,
            server::server_logs,
            server::server_stats,
            commands::gateway::gateway_status,
            commands::gateway::gateway_apply,
            commands::gateway::admin_info,
            commands::gateway::admin_set_password,
            commands::keys::keys_list,
            commands::keys::key_create,
            commands::keys::key_update,
            commands::keys::key_revoke,
            commands::keys::key_delete,
            commands::keys::usage_list,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            // Stop llama-server cleanly; the job object also kills it if we crash.
            let server = handle.state::<Arc<ServerManager>>().inner().clone();
            let gateway = handle.state::<Arc<Gateway>>().inner().clone();
            tauri::async_runtime::block_on(async move {
                gateway.stop().await;
                server.stop_async().await;
            });
        }
    });
}
