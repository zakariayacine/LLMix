//! Tauri commands called by the Vue UI, grouped by feature.

pub mod bench;
pub mod chat;
pub mod hub;
pub mod gateway;
pub mod keys;
pub mod profiles;
pub mod server;

use std::sync::Arc;

use tauri::{Emitter, State};

use crate::engine::{self, BuildChoice, Channel, EngineError, EngineManager, EngineStatus, InstalledBuild};
use crate::settings::{Settings, SettingsStore};
use crate::{hw, models};

pub type SettingsState<'a> = State<'a, Arc<SettingsStore>>;
pub type Engine<'a> = State<'a, Arc<EngineManager>>;

/// Run blocking work (disk, NVML, sysinfo) off the async runtime.
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

// ---------- settings ----------

#[tauri::command]
pub fn get_settings(settings: SettingsState<'_>) -> Settings {
    settings.get()
}

// ---------- models ----------

#[tauri::command]
pub async fn list_drives() -> Vec<models::DriveInfo> {
    blocking(|| Ok(models::list_drives())).await.unwrap_or_default()
}

/// Scan a folder for GGUF models and remember it as the models folder.
#[tauri::command]
pub async fn scan_models(settings: SettingsState<'_>, dir: String) -> Result<Vec<models::ModelEntry>, String> {
    let path = std::path::PathBuf::from(&dir);
    let label = dir.clone();
    let found = blocking(move || models::scan(&path).map_err(|e| format!("{label} : {e}"))).await?;
    settings.update(|s| s.models_dir = Some(dir)).map_err(|e| e.to_string())?;
    Ok(found)
}

#[tauri::command]
pub fn select_model(
    settings: SettingsState<'_>,
    sup: State<'_, Arc<crate::supervisor::Supervisor>>,
    path: Option<String>,
) -> Result<Settings, String> {
    let s = settings.update(|s| s.model_path = path).map_err(|e| e.to_string())?;
    let sup = sup.inner().clone();
    std::thread::spawn(move || sup.preload_selected());
    Ok(s)
}

// ---------- hardware ----------

#[tauri::command]
pub async fn get_hardware() -> Result<hw::HardwareInfo, String> {
    // NVML init can take ~100 ms on first call: keep it off the main thread.
    blocking(|| Ok(hw::detect())).await
}

#[tauri::command]
pub async fn suggest_params(model: Option<hw::ModelHint>) -> Result<hw::Suggestion, String> {
    let model = model.unwrap_or_default();
    blocking(move || Ok(hw::suggest(&hw::detect(), &model))).await
}

#[tauri::command]
pub fn get_gpu_usage() -> Vec<hw::GpuInfo> {
    hw::gpu_usage()
}

// ---------- engine ----------

#[tauri::command]
pub fn engine_status(engine: Engine<'_>) -> EngineStatus {
    engine.status()
}

#[tauri::command]
pub async fn engine_check(
    engine: Engine<'_>,
    channel: Channel,
    cuda: Option<String>,
) -> Result<BuildChoice, EngineError> {
    engine.check(channel, cuda.as_deref()).await
}

#[tauri::command]
pub async fn engine_install(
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
pub fn engine_rollback(engine: Engine<'_>) -> Result<InstalledBuild, EngineError> {
    engine.rollback()
}

/// Returns the flags of `args` unknown to the installed llama-server.
#[tauri::command]
pub async fn engine_validate_args(engine: Engine<'_>, args: String) -> Result<Vec<String>, EngineError> {
    engine.validate_args(&engine::flags::split_args(&args)).await
}
