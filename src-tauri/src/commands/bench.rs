//! Tauri commands for the built-in benchmark.

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State};

use crate::bench::{self, BenchManager, BenchProgress, BenchRequest, BenchResult, Deps};
use crate::engine::EngineManager;
use crate::keys::KeyStore;
use crate::process::ServerManager;
use crate::settings::SettingsStore;

#[tauri::command]
pub fn bench_start(app: AppHandle, bench: State<'_, Arc<BenchManager>>, req: BenchRequest) -> Result<(), String> {
    let h = app.clone();
    let deps = Deps {
        server: app.state::<Arc<ServerManager>>().inner().clone(),
        settings: app.state::<Arc<SettingsStore>>().inner().clone(),
        engine: app.state::<Arc<EngineManager>>().inner().clone(),
        store: app.state::<Arc<KeyStore>>().inner().clone(),
        emit: Arc::new(move |p: &BenchProgress| {
            let _ = h.emit("bench-progress", p);
        }),
    };
    bench.start(req, deps)
}

#[tauri::command]
pub fn bench_cancel(bench: State<'_, Arc<BenchManager>>) {
    bench.cancel();
}

#[tauri::command]
pub fn bench_progress(bench: State<'_, Arc<BenchManager>>) -> BenchProgress {
    bench.progress()
}

#[tauri::command]
pub async fn bench_results(store: State<'_, Arc<KeyStore>>) -> Result<Vec<BenchResult>, String> {
    let store = store.inner().clone();
    super::blocking(move || bench::list(&store, 200).map_err(|e| e.to_string())).await
}

/// Delete one result, or all of them when `id` is null.
#[tauri::command]
pub async fn bench_delete(store: State<'_, Arc<KeyStore>>, id: Option<i64>) -> Result<(), String> {
    let store = store.inner().clone();
    super::blocking(move || bench::delete(&store, id).map_err(|e| e.to_string())).await
}
