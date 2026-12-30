mod admin;
mod bench;
mod calibrate;
mod commands;
mod desktop;
mod engine;
mod gateway;
mod hub;
mod hw;
mod keys;
mod models;
mod preload;
mod process;
mod profiles;
mod settings;
mod supervisor;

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
        // Must be first: a second launch only brings the running LLMix forward.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| desktop::show_main(app)))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![desktop::MINIMIZED_FLAG]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let root = app.path().app_local_data_dir()?.join("engine");
            app.manage(Arc::new(EngineManager::new(root)));
            let cfg = app.path().app_config_dir()?.join("settings.json");
            app.manage(Arc::new(SettingsStore::load(cfg)));
            let prefs = app.state::<Arc<SettingsStore>>().get().app;

            let preloader = preload::Preloader::new();
            app.manage(Arc::clone(&preloader));
            let handle = app.handle().clone();
            let server = ServerManager::new(move |e| {
                let _ = match e {
                    Event::Status(s) => {
                        // llama-server reads the files itself now: no competing reads.
                        if s.state == process::State::Starting {
                            preloader.cancel();
                        }
                        desktop::update_tray(&handle, &s);
                        handle.emit("server-status", s)
                    }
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
            let sup = supervisor::Supervisor::new(app.handle().clone(), Arc::clone(&server));
            app.manage(Arc::clone(&sup));
            sup.spawn_idle_watch();
            let gateway = Gateway::new(sup.clone(), keys, auth);
            let cfg = app.state::<Arc<SettingsStore>>().get().gateway;
            let g = Arc::clone(&gateway);
            tauri::async_runtime::spawn(async move { g.apply(cfg).await });
            app.manage(gateway);

            app.manage(commands::chat::ChatState::default());
            app.manage(crate::bench::BenchManager::new());
            app.manage(crate::hub::download::Downloads::new());
            // Needs the gateway and benchmark states managed above.
            sup.spawn_watchdog();
            desktop::setup_tray(app.handle())?;

            // Started by Windows at login: stay in the tray.
            if !std::env::args().any(|a| a == desktop::MINIMIZED_FLAG) {
                desktop::show_main(app.handle());
            }
            if prefs.autostart_model {
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = desktop::start_model(&h).await {
                        eprintln!("LLMix: automatic model start failed: {e}");
                    }
                });
            } else {
                // Model stopped at startup: warm the file cache so the first start is fast.
                let s = Arc::clone(&sup);
                std::thread::spawn(move || s.preload_selected());
            }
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
            server::auto_settings,
            server::preload_status,
            commands::gateway::gateway_status,
            commands::gateway::gateway_apply,
            commands::gateway::admin_info,
            commands::gateway::admin_set_password,
            commands::chat::chat_send,
            commands::chat::chat_stop,
            commands::keys::keys_list,
            commands::keys::key_create,
            commands::keys::key_update,
            commands::keys::key_revoke,
            commands::keys::key_delete,
            commands::keys::usage_list,
            desktop::prefs_get,
            desktop::prefs_set,
            commands::bench::bench_start,
            commands::bench::bench_cancel,
            commands::bench::bench_progress,
            commands::bench::bench_results,
            commands::bench::bench_delete,
            commands::hub::hub_search,
            commands::hub::hub_repo,
            commands::hub::hub_download,
            commands::hub::hub_cancel,
            commands::hub::hub_status,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| match event {
        // Last window closed (not "Quit"): keep serving the API from the tray.
        RunEvent::ExitRequested { code: None, api, .. } => {
            if handle.state::<Arc<SettingsStore>>().get().app.close_to_tray {
                api.prevent_exit();
            }
        }
        // Nobody reads the answer any more: free the model for the API.
        RunEvent::WindowEvent { event: tauri::WindowEvent::Destroyed, .. } => {
            handle.state::<commands::chat::ChatState>().stop();
        }
        RunEvent::Exit => {
            // Stop llama-server cleanly; the job object also kills it if we crash.
            let server = handle.state::<Arc<ServerManager>>().inner().clone();
            let gateway = handle.state::<Arc<Gateway>>().inner().clone();
            tauri::async_runtime::block_on(async move {
                gateway.stop().await;
                server.stop_async().await;
            });
        }
        _ => {}
    });
}
