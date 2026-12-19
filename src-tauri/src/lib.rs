mod engine;
mod hw;
mod models;
mod settings;

use std::sync::Arc;

use engine::{BuildChoice, Channel, EngineError, EngineManager, EngineStatus, InstalledBuild};
use settings::{Settings, SettingsStore};
use tauri::{Emitter, Manager, State};

type SettingsState<'a> = State<'a, Arc<SettingsStore>>;

// ---------- settings ----------

#[tauri::command]
fn get_settings(settings: SettingsState<'_>) -> Settings {
    settings.get()
}

// ---------- models ----------

#[tauri::command]
async fn list_drives() -> Vec<models::DriveInfo> {
    tauri::async_runtime::spawn_blocking(models::list_drives).await.unwrap_or_default()
}

/// Scan a folder for GGUF models and remember it as the models folder.
#[tauri::command]
async fn scan_models(settings: SettingsState<'_>, dir: String) -> Result<Vec<models::ModelEntry>, String> {
    let path = std::path::PathBuf::from(&dir);
    let found = tauri::async_runtime::spawn_blocking(move || models::scan(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{dir} : {e}"))?;
    settings.update(|s| s.models_dir = Some(dir)).map_err(|e| e.to_string())?;
    Ok(found)
}

#[tauri::command]
fn select_model(settings: SettingsState<'_>, path: Option<String>) -> Result<Settings, String> {
    settings.update(|s| s.model_path = path).map_err(|e| e.to_string())
}

// ---------- hardware ----------

#[tauri::command]
async fn get_hardware() -> hw::HardwareInfo {
    // NVML init can take ~100 ms on first call: keep it off the main thread.
    tauri::async_runtime::spawn_blocking(hw::detect).await.expect("hw detect task")
}

#[tauri::command]
async fn suggest_params(model: Option<hw::ModelHint>) -> hw::Suggestion {
    let model = model.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || hw::suggest(&hw::detect(), &model))
        .await
        .expect("suggest task")
}

#[tauri::command]
fn get_gpu_usage() -> Vec<hw::GpuInfo> {
    hw::gpu_usage()
}

// ---------- engine ----------

type Engine<'a> = State<'a, Arc<EngineManager>>;

#[tauri::command]
fn engine_status(engine: Engine<'_>) -> EngineStatus {
    engine.status()
}

#[tauri::command]
async fn engine_check(
    engine: Engine<'_>,
    channel: Channel,
    cuda: Option<String>,
) -> Result<BuildChoice, EngineError> {
    engine.check(channel, cuda.as_deref()).await
}

#[tauri::command]
async fn engine_install(
    app: tauri::AppHandle,
    engine: Engine<'_>,
    channel: Channel,
    cuda: Option<String>,
) -> Result<InstalledBuild, EngineError> {
    engine
        .install(channel, cuda.as_deref(), |p| {
            let _ = app.emit("engine-progress", p);
        })
        .await
}

#[tauri::command]
fn engine_rollback(engine: Engine<'_>) -> Result<InstalledBuild, EngineError> {
    engine.rollback()
}

/// Returns the flags of `args` unknown to the installed llama-server.
#[tauri::command]
async fn engine_validate_args(engine: Engine<'_>, args: String) -> Result<Vec<String>, EngineError> {
    engine.validate_args(&engine::flags::split_args(&args)).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
