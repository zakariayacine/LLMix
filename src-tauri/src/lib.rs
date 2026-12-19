mod commands;
mod engine;
mod hw;
mod models;
mod profiles;
mod settings;

use std::sync::Arc;

use engine::EngineManager;
use settings::SettingsStore;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use commands::*;
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let root = app.path().app_local_data_dir()?.join("engine");
            app.manage(Arc::new(EngineManager::new(root)));
            let cfg = app.path().app_config_dir()?.join("settings.json");
            app.manage(Arc::new(SettingsStore::load(cfg)));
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
