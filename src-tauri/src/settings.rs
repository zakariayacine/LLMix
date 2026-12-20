//! Persistent user settings (`<app config>/settings.json`).
//! Unknown / missing fields fall back to defaults so the file survives app upgrades.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::gateway::GatewayConfig;
use crate::profiles::Profile;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Folder scanned for GGUF models (e.g. "E:\\models").
    pub models_dir: Option<String>,
    /// Selected model: path of its first GGUF file.
    pub model_path: Option<String>,
    /// Launch profiles (built-ins are added on first use).
    pub profiles: Vec<Profile>,
    /// Id of the profile used to start llama-server.
    pub active_profile: Option<String>,
    /// API gateway (port, local network).
    pub gateway: GatewayConfig,
    /// Window, tray and startup behaviour.
    pub app: AppPrefs,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppPrefs {
    /// Closing the window keeps LLMix running in the notification area.
    pub close_to_tray: bool,
    /// Start llama-server with the active profile when LLMix starts.
    pub autostart_model: bool,
    /// Interface mode: "normal" (automatic settings) or "expert" (every parameter).
    pub ui_mode: UiMode,
    /// The first API request starts the model when it is stopped.
    pub on_demand: bool,
    /// On demand: stop the model after this many idle minutes (0 = never).
    pub idle_unload_min: u32,
    /// Read the selected model in the background at low priority so that it sits in the
    /// Windows file cache: the next (memory-mapped) start skips the disk.
    pub preload: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UiMode {
    /// Everything is calibrated automatically for the machine and the model.
    #[default]
    Normal,
    /// Profiles, benchmark, logs and every llama-server parameter are exposed.
    Expert,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            autostart_model: false,
            ui_mode: UiMode::Normal,
            on_demand: false,
            idle_unload_min: 15,
            preload: true,
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    data: Mutex<Settings>,
}

impl SettingsStore {
    pub fn load(path: PathBuf) -> Self {
        let data = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { path, data: Mutex::new(data) }
    }

    pub fn get(&self) -> Settings {
        self.data.lock().unwrap().clone()
    }

    /// Apply a change and write the file atomically.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> std::io::Result<Settings> {
        let mut data = self.data.lock().unwrap();
        let mut next = data.clone();
        f(&mut next);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&next)?)?;
        std::fs::rename(&tmp, &self.path)?;
        *data = next.clone();
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_tolerant_parsing() {
        let dir = std::env::temp_dir().join(format!("llmix-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        let s = SettingsStore::load(path.clone());
        assert_eq!(s.get(), Settings::default());
        s.update(|d| d.models_dir = Some(r"E:\models".into())).unwrap();
        assert_eq!(SettingsStore::load(path.clone()).get().models_dir.as_deref(), Some(r"E:\models"));

        // unknown fields from a newer version and missing fields are fine
        std::fs::write(&path, br#"{"future_field": 1, "model_path": "x.gguf"}"#).unwrap();
        let s = SettingsStore::load(path);
        assert_eq!(s.get().model_path.as_deref(), Some("x.gguf"));
        assert_eq!(s.get().models_dir, None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
