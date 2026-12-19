mod engine;
mod hw;

use std::sync::Arc;

use engine::{BuildChoice, Channel, EngineError, EngineManager, EngineStatus, InstalledBuild};
use tauri::{Emitter, Manager, State};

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
        .setup(|app| {
            let root = app.path().app_local_data_dir()?.join("engine");
            app.manage(Arc::new(EngineManager::new(root)));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
