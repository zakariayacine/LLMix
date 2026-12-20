//! Desktop integration: main window, notification-area icon, start with Windows.
//!
//! Closing the window destroys it (its WebView memory is freed) while the API keeps
//! running; the tray icon or a second launch of LLMix recreates it.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewWindowBuilder, Wry};
use tauri_plugin_autostart::ManagerExt;

use crate::engine::EngineManager;
use crate::gateway::Gateway;
use crate::process::{ServerManager, ServerStatus, State};
use crate::settings::{AppPrefs, SettingsStore};

/// Command-line flag passed by the Windows startup entry: start hidden in the tray.
pub const MINIMIZED_FLAG: &str = "--minimized";
const TRAY_ID: &str = "main";

/// Menu entries whose state follows the server.
pub struct TrayItems {
    start: MenuItem<Wry>,
    stop: MenuItem<Wry>,
}

/// Show the main window, creating it if it was closed.
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main").cloned() else { return };
    match WebviewWindowBuilder::from_config(app, &cfg).and_then(|b| b.build()) {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("LLMix: window creation failed: {e}"),
    }
}

fn admin_url(app: &AppHandle) -> Option<String> {
    let st = app.state::<Arc<Gateway>>().status();
    st.urls.first().map(|u| u.replace("/v1", "/admin/"))
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Ouvrir LLMix", true, None::<&str>)?;
    let start = MenuItem::with_id(app, "start", "Démarrer le modèle", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Arrêter le modèle", false, None::<&str>)?;
    let admin = MenuItem::with_id(app, "admin", "Administration web", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quitter LLMix", true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(app, &[&open, &sep()?, &start, &stop, &sep()?, &admin, &sep()?, &quit])?;

    let mut tray = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("LLMix — modèle arrêté")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "open" => show_main(app),
            "start" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = start_model(&app).await {
                        // no window may be open: show it so the error is visible in the logs panel
                        eprintln!("LLMix: {e}");
                        show_main(&app);
                    }
                });
            }
            "stop" => {
                let server = app.state::<Arc<ServerManager>>().inner().clone();
                tauri::async_runtime::spawn(async move { server.stop_async().await });
            }
            "admin" => {
                if let Some(url) = admin_url(app) {
                    use tauri_plugin_opener::OpenerExt;
                    let _ = app.opener().open_url(url, None::<&str>);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    app.manage(TrayItems { start, stop });
    Ok(())
}

/// Reflect the server state in the tray (tooltip and enabled entries).
pub fn update_tray(app: &AppHandle, s: &ServerStatus) {
    let model = s.model.as_deref().map(crate::process::model_alias).unwrap_or_default();
    let text = match s.state {
        State::Running => format!("LLMix — {model} prêt"),
        State::Starting => format!("LLMix — chargement de {model}…"),
        State::Stopping => "LLMix — arrêt du modèle…".into(),
        State::Crashed => "LLMix — le modèle s'est arrêté (erreur)".into(),
        State::Stopped => "LLMix — modèle arrêté".into(),
    };
    if let Some(t) = app.tray_by_id(TRAY_ID) {
        let _ = t.set_tooltip(Some(text));
    }
    if let Some(items) = app.try_state::<TrayItems>() {
        let live = matches!(s.state, State::Starting | State::Running);
        let _ = items.start.set_enabled(!live && s.state != State::Stopping);
        let _ = items.stop.set_enabled(live);
    }
}

pub async fn start_model(app: &AppHandle) -> Result<ServerStatus, String> {
    let settings = app.state::<Arc<SettingsStore>>().inner().clone();
    let engine = app.state::<Arc<EngineManager>>().inner().clone();
    let r = crate::commands::server::resolve(&settings, &engine).await?;
    crate::commands::server::start_resolved(app.state::<Arc<ServerManager>>().inner(), r)
}

// ---------- preferences ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(flatten)]
    pub app: AppPrefs,
    /// Start LLMix (hidden, in the tray) when the Windows session opens.
    pub launch_at_login: bool,
}

#[tauri::command]
pub fn prefs_get(app: AppHandle) -> Prefs {
    let settings = app.state::<Arc<SettingsStore>>();
    Prefs { app: settings.get().app, launch_at_login: app.autolaunch().is_enabled().unwrap_or(false) }
}

#[tauri::command]
pub fn prefs_set(app: AppHandle, prefs: Prefs) -> Result<Prefs, String> {
    let auto = app.autolaunch();
    let current = auto.is_enabled().unwrap_or(false);
    if prefs.launch_at_login != current {
        let r = if prefs.launch_at_login { auto.enable() } else { auto.disable() };
        r.map_err(|e| format!("Démarrage avec Windows : {e}"))?;
    }
    app.state::<Arc<SettingsStore>>()
        .update(|s| s.app = prefs.app.clone())
        .map_err(|e| e.to_string())?;
    Ok(prefs_get(app))
}
