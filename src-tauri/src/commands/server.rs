//! Tauri commands for the llama-server process.

use std::sync::Arc;

use tauri::State;

use super::{blocking, Engine, SettingsState};
use crate::engine::EngineManager;
use crate::hw;
use crate::settings::SettingsStore;
use crate::process::logs::LogLine;
use crate::process::{Launch, ServerManager, ServerStats, ServerStatus};

pub type Server<'a> = State<'a, Arc<ServerManager>>;

/// Resolve exe + arguments from the active profile and selected model, and refuse
/// to launch when the profile has errors or flags unknown to the installed engine.
pub async fn resolve(settings: &SettingsStore, engine: &EngineManager) -> Result<Launch, String> {
    resolve_profile(settings, engine, None).await
}

/// Same as [resolve], with an explicit profile id (benchmark) instead of the active one.
pub async fn resolve_profile(
    settings: &SettingsStore,
    engine: &EngineManager,
    profile_id: Option<&str>,
) -> Result<Launch, String> {
    let s = settings.get();
    let model = s.model_path.clone().ok_or("Choisissez d'abord un modèle.")?;
    if !std::path::Path::new(&model).is_file() {
        return Err(format!("Modèle introuvable : {model}"));
    }
    let active = match profile_id {
        Some(id) => id.to_string(),
        None => s.active_profile.clone().unwrap_or_else(|| "8gb".into()),
    };
    let profile = s
        .profiles
        .iter()
        .find(|p| p.id == active)
        .cloned()
        .or_else(|| crate::profiles::builtin(&active))
        .ok_or_else(|| format!("Profil introuvable : {active}"))?;
    let (errors, _) = profile.params.check();
    if !errors.is_empty() {
        return Err(format!("Profil « {} » invalide :\n{}", profile.name, errors.join("\n")));
    }
    let exe = engine.server_exe().map_err(|e| e.to_string())?;
    let threads = blocking(|| Ok(hw::suggest(&hw::detect(), &hw::ModelHint::default()).threads)).await?;
    let args = profile.params.to_args(&model, threads);
    let unknown = engine.validate_args(&args).await.map_err(|e| e.to_string())?;
    if !unknown.is_empty() {
        return Err(format!("Options inconnues de ce llama-server : {}", unknown.join(", ")));
    }
    Ok(Launch { exe, args, profile: profile.name, model })
}

#[tauri::command]
pub async fn server_start(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    server: Server<'_>,
) -> Result<ServerStatus, String> {
    let launch = resolve(settings.inner(), engine.inner()).await?;
    server.start(launch)
}

#[tauri::command]
pub async fn server_stop(server: Server<'_>) -> Result<ServerStatus, String> {
    server.stop_async().await;
    Ok(server.status())
}

/// Stop then start again with the current profile and model (picks up edits).
#[tauri::command]
pub async fn server_restart(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    server: Server<'_>,
) -> Result<ServerStatus, String> {
    let launch = resolve(settings.inner(), engine.inner()).await?;
    server.stop_async().await;
    server.start(launch)
}

#[tauri::command]
pub fn server_status(server: Server<'_>) -> ServerStatus {
    server.status()
}

#[tauri::command]
pub fn server_logs(server: Server<'_>) -> Vec<LogLine> {
    server.logs()
}

#[tauri::command]
pub async fn server_stats(server: Server<'_>) -> Result<ServerStats, String> {
    let s = server.inner().clone();
    blocking(move || Ok(s.stats())).await
}
