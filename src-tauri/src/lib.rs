mod hw;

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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![get_hardware, suggest_params, get_gpu_usage])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
