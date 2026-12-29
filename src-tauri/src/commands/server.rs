//! Tauri commands for the llama-server process, and launch resolution:
//! normal mode uses the automatic settings (with safer fallbacks), expert mode the
//! active profile.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::State;

use super::{blocking, Engine, SettingsState};
use crate::calibrate::{self, AutoSettings, AUTO_ID, AUTO_NAME};
use crate::engine::EngineManager;
use crate::hw;
use crate::process::logs::LogLine;
use crate::process::{Launch, ServerManager, ServerStats, ServerStatus, State as RunState};
use crate::profiles::{self, Params};
use crate::settings::{SettingsStore, UiMode};

pub type Server<'a> = State<'a, Arc<ServerManager>>;

/// What to start, plus safer variants to try if it fails to load (automatic settings).
pub struct Resolved {
    pub launch: Launch,
    pub fallbacks: Vec<(Launch, &'static str)>,
}

fn model_path(settings: &SettingsStore) -> Result<String, String> {
    let model = settings.get().model_path.ok_or("Choisissez d'abord un modèle.")?;
    if !std::path::Path::new(&model).is_file() {
        return Err(format!("Modèle introuvable : {model}"));
    }
    Ok(model)
}

/// Automatic settings for the selected model on this machine. The context size comes from
/// the engine's own memory estimate when available, else from rough rules.
/// `reclaim_mb`: VRAM held by our running llama-server, free again at the next start.
pub async fn auto_for(engine: &EngineManager, model: &str, reclaim_mb: u64) -> Result<AutoSettings, String> {
    let path = model.to_string();
    let (hw, hint) = blocking(move || {
        let mut hw = hw::detect();
        if let Some(i) = hw.main_gpu().map(|g| g.index)
            && let Some(g) = hw.gpus.iter_mut().find(|g| g.index == i)
        {
            let back = reclaim_mb.min(g.vram_used_mb);
            g.vram_used_mb -= back;
            g.vram_free_mb += back;
        }
        Ok((hw, crate::models::hint_for_path(std::path::Path::new(&path))))
    })
    .await?;
    let auto = calibrate::auto_settings(&hw, &hint);
    for p in calibrate::candidates(&auto, &hw, &hint) {
        let ctx = p.ctx.unwrap_or_default();
        match engine.estimate_vram(&p.to_args(model, 1)).await {
            Ok(est) => {
                if let Some(a) = calibrate::with_estimate(&auto, &hw, ctx, est) {
                    return Ok(a);
                }
            }
            Err(e) => {
                eprintln!("LLMix: no VRAM estimate, using the rough rules: {e}");
                break;
            }
        }
    }
    Ok(auto)
}

/// Resolve the launch from the interface mode: automatic settings in normal mode,
/// the active profile in expert mode.
pub async fn resolve(settings: &SettingsStore, engine: &EngineManager) -> Result<Resolved, String> {
    let id = match settings.get().app.ui_mode {
        UiMode::Normal => Some(AUTO_ID),
        UiMode::Expert => None,
    };
    resolve_profile(settings, engine, id).await
}

/// Same as [resolve] with an explicit profile id ("auto" = automatic settings).
pub async fn resolve_profile(
    settings: &SettingsStore,
    engine: &EngineManager,
    profile_id: Option<&str>,
) -> Result<Resolved, String> {
    let s = settings.get();
    let model = model_path(settings)?;
    let exe = engine.server_exe().map_err(|e| e.to_string())?;
    let threads = blocking(|| Ok(hw::suggest(&hw::detect(), &hw::ModelHint::default()).threads)).await?;
    let active = profile_id.map(str::to_string).or(s.active_profile.clone()).unwrap_or_else(|| "8gb".into());

    if active == AUTO_ID {
        let mut auto = auto_for(engine, &model, 0).await?.params;
        // Settings unknown to this llama-server build are dropped, not fatal.
        let unknown = engine.validate_args(&auto.to_args(&model, threads)).await.map_err(|e| e.to_string())?;
        calibrate::strip_unknown(&mut auto, &unknown);
        let path = model.clone();
        let auto_ctx_max =
            blocking(move || Ok(crate::models::hint_for_path(std::path::Path::new(&path)).context_length)).await?;
        let build = |p: &Params| Launch {
            exe: exe.clone(),
            args: p.to_args(&model, threads),
            profile: AUTO_NAME.into(),
            model: model.clone(),
            auto_ctx_max,
        };
        let fallbacks = calibrate::fallbacks(&auto).iter().map(|(p, why)| (build(p), *why)).collect();
        return Ok(Resolved { launch: build(&auto), fallbacks });
    }

    let profile = s
        .profiles
        .iter()
        .find(|p| p.id == active)
        .cloned()
        .or_else(|| profiles::builtin(&active))
        .ok_or_else(|| format!("Profil introuvable : {active}"))?;
    let (errors, _) = profile.params.check();
    if !errors.is_empty() {
        return Err(format!("Profil « {} » invalide :\n{}", profile.name, errors.join("\n")));
    }
    let args = profile.params.to_args(&model, threads);
    let unknown = engine.validate_args(&args).await.map_err(|e| e.to_string())?;
    if !unknown.is_empty() {
        return Err(format!("Options inconnues de ce llama-server : {}", unknown.join(", ")));
    }
    Ok(Resolved { launch: Launch { exe, args, profile: profile.name, model, auto_ctx_max: None }, fallbacks: Vec::new() })
}

/// Start, and if the model fails to load, retry with each fallback in turn.
pub fn start_resolved(server: &Arc<ServerManager>, r: Resolved) -> Result<ServerStatus, String> {
    let status = server.start(r.launch)?;
    if r.fallbacks.is_empty() {
        return Ok(status);
    }
    let server = Arc::clone(server);
    tauri::async_runtime::spawn(async move {
        let mut next = r.fallbacks.into_iter();
        loop {
            // Wait for the outcome of the current attempt.
            let state = loop {
                let st = server.status().state;
                if st != RunState::Starting {
                    break st;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            };
            if state != RunState::Crashed {
                return; // ready, or stopped by the user
            }
            let Some((launch, why)) = next.next() else { return };
            server.note(format!("Réglages automatiques : nouvel essai {why}."));
            if server.start(launch).is_err() {
                return;
            }
        }
    });
    Ok(status)
}

#[tauri::command]
pub async fn server_start(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    server: Server<'_>,
) -> Result<ServerStatus, String> {
    let r = resolve(settings.inner(), engine.inner()).await?;
    start_resolved(server.inner(), r)
}

#[tauri::command]
pub async fn server_stop(server: Server<'_>) -> Result<ServerStatus, String> {
    server.stop_async().await;
    Ok(server.status())
}

/// Stop then start again with the current settings and model (picks up edits).
#[tauri::command]
pub async fn server_restart(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    server: Server<'_>,
) -> Result<ServerStatus, String> {
    // Check first, so that an invalid setting does not stop a working model.
    resolve(settings.inner(), engine.inner()).await?;
    server.stop_async().await;
    // Then size the automatic settings with the VRAM the old process has just freed.
    let r = resolve(settings.inner(), engine.inner()).await?;
    start_resolved(server.inner(), r)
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

#[derive(Serialize)]
pub struct AutoView {
    pub params: Params,
    pub notes: Vec<String>,
    pub command_line: String,
}

/// The automatic settings for the selected model, for display (and to copy into a profile).
#[tauri::command]
pub async fn auto_settings(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    server: Server<'_>,
) -> Result<AutoView, String> {
    let model = model_path(settings.inner())?;
    let s = server.inner().clone();
    let stats = blocking(move || Ok(s.stats())).await?;
    let ours = stats.vram_process_mb.or(stats.vram_delta_mb).unwrap_or(0);
    let a = auto_for(engine.inner(), &model, ours).await?;
    let threads = a.params.threads.unwrap_or(1);
    let mut params = a.params;
    let exe = match engine.server_exe() {
        Ok(exe) => {
            let unknown = engine.validate_args(&params.to_args(&model, threads)).await.map_err(|e| e.to_string())?;
            calibrate::strip_unknown(&mut params, &unknown);
            exe.display().to_string()
        }
        Err(_) => "llama-server.exe".into(),
    };
    let command_line = profiles::command_line(&exe, &params.to_args(&model, threads));
    Ok(AutoView { params, notes: a.notes, command_line })
}

/// Progress of the background read of the selected model into the file cache.
#[tauri::command]
pub fn preload_status(p: State<'_, Arc<crate::preload::Preloader>>) -> crate::preload::PreloadStatus {
    p.status()
}