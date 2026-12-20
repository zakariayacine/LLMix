//! Tauri commands for the Hugging Face catalogue.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use super::{blocking, SettingsState};
use crate::hub::download::{DlStatus, Downloads, Job};
use crate::hub::{self, Fit, QuantView, RepoSummary};
use crate::models::gguf::GgufInfo;
use crate::settings::SettingsStore;

#[tauri::command]
pub async fn hub_search(query: String) -> Result<Vec<RepoSummary>, String> {
    hub::search(&hub::client(), &query).await.map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct RepoView {
    pub repo: String,
    pub info: Option<GgufInfo>,
    pub probe_error: Option<String>,
    pub quants: Vec<QuantView>,
    pub recommended: Option<String>,
    pub is_moe: bool,
    pub has_mtp: bool,
}

/// Quantizations of a repository, rated for this machine, with the model header read remotely.
#[tauri::command]
pub async fn hub_repo(repo: String) -> Result<RepoView, String> {
    let http = hub::client();
    let quants = hub::list_quants(&http, &repo).await.map_err(|e| e.to_string())?;
    if quants.is_empty() {
        return Err("Aucun fichier GGUF utilisable dans ce dépôt.".into());
    }
    // Same architecture in every quant: read the smallest one's header.
    let (info, probe_error) = match hub::probe(&http, &repo, &quants[0].files[0].path).await {
        Ok(i) => (Some(i), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let info2 = info.clone();
    let repo2 = repo.clone();
    let (quants, recommended) =
        blocking(move || Ok(hub::rate(quants, info2.as_ref(), &repo2, &crate::hw::detect()))).await?;
    let is_moe = info.as_ref().is_some_and(GgufInfo::is_moe)
        || quants.iter().any(|q| q.fit == Fit::Good);
    let has_mtp = info.as_ref().is_some_and(GgufInfo::has_mtp);
    Ok(RepoView { repo, info, probe_error, quants, recommended, is_moe, has_mtp })
}

/// Free space on the drive holding `dir` (longest matching mount point).
fn free_bytes(dir: &Path) -> Option<u64> {
    let d = dir.display().to_string().to_ascii_lowercase();
    crate::models::list_drives()
        .into_iter()
        .filter(|m| d.starts_with(&m.mount.to_ascii_lowercase()))
        .max_by_key(|m| m.mount.len())
        .map(|m| m.free_bytes)
}

fn destination(settings: &SettingsStore, repo: &str) -> Result<PathBuf, String> {
    let dir = settings.get().models_dir.ok_or("Choisissez d'abord le dossier des modèles (page Modèles).")?;
    let name = repo.split_once('/').map(|(_, n)| n).unwrap_or(repo);
    Ok(Path::new(&dir).join(name))
}

#[tauri::command]
pub async fn hub_download(
    app: AppHandle,
    settings: SettingsState<'_>,
    downloads: State<'_, Arc<Downloads>>,
    repo: String,
    quant: String,
) -> Result<DlStatus, String> {
    let http = hub::client();
    // File list from Hugging Face itself, never from the caller.
    let q = hub::list_quants(&http, &repo)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|q| q.name == quant)
        .ok_or_else(|| format!("Quantification introuvable : {quant}"))?;
    let dest = destination(settings.inner(), &repo)?;
    let free = {
        let d = dest.clone();
        blocking(move || Ok(free_bytes(&d))).await?
    };
    let emit_app = app.clone();
    let done_app = app.clone();
    downloads.start(
        http,
        Job { repo, quant: q.name, files: q.files, dest },
        free,
        move |st| {
            let _ = emit_app.emit("hub-download", st);
        },
        move |path| {
            // Select the new model right away.
            let store = done_app.state::<Arc<SettingsStore>>();
            let _ = store.update(|s| s.model_path = Some(path));
            let _ = done_app.emit("model-selected", ());
        },
    )
}

#[tauri::command]
pub fn hub_cancel(downloads: State<'_, Arc<Downloads>>) {
    downloads.cancel();
}

#[tauri::command]
pub fn hub_status(downloads: State<'_, Arc<Downloads>>) -> DlStatus {
    downloads.status()
}
