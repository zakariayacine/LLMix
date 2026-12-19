//! Tauri commands for launch profiles.

use serde::Serialize;

use super::{blocking, Engine, SettingsState};
use crate::hw;
use crate::profiles::{self, Profile};

#[derive(Serialize)]
pub struct ProfilesList {
    pub profiles: Vec<Profile>,
    pub active: String,
}

fn generic_suggestion() -> hw::Suggestion {
    hw::suggest(&hw::detect(), &hw::ModelHint::default())
}

fn list(settings: &crate::settings::SettingsStore) -> Result<ProfilesList, String> {
    let mut s = settings.get();
    let before = s.profiles.len();
    profiles::ensure_builtins(&mut s.profiles, generic_suggestion);
    let active_ok = s.active_profile.as_ref().is_some_and(|a| s.profiles.iter().any(|p| &p.id == a));
    if s.profiles.len() != before || !active_ok {
        let profiles = s.profiles.clone();
        s = settings
            .update(|d| {
                d.profiles = profiles;
                if !active_ok {
                    d.active_profile = Some("8gb".into());
                }
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(ProfilesList { active: s.active_profile.unwrap_or_else(|| "8gb".into()), profiles: s.profiles })
}

#[tauri::command]
pub async fn list_profiles(settings: SettingsState<'_>) -> Result<ProfilesList, String> {
    let store = settings.inner().clone();
    blocking(move || list(&store)).await
}

/// Create (empty id) or update a profile.
#[tauri::command]
pub fn save_profile(settings: SettingsState<'_>, mut profile: Profile) -> Result<Profile, String> {
    if profile.name.trim().is_empty() {
        return Err("Le profil doit avoir un nom.".into());
    }
    if profile.id.is_empty() {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        profile.id = format!("user-{ms}");
        profile.builtin = None;
    }
    let saved = profile.clone();
    settings
        .update(|s| match s.profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(existing) => {
                // the built-in key cannot be changed from the UI
                profile.builtin = existing.builtin.clone();
                *existing = profile;
            }
            None => s.profiles.push(profile),
        })
        .map_err(|e| e.to_string())?;
    Ok(saved)
}

#[tauri::command]
pub fn delete_profile(settings: SettingsState<'_>, id: String) -> Result<(), String> {
    let s = settings.get();
    let p = s.profiles.iter().find(|p| p.id == id).ok_or("Profil introuvable.")?;
    if p.builtin.is_some() {
        return Err("Un profil intégré ne peut pas être supprimé (utilisez Réinitialiser).".into());
    }
    settings
        .update(|s| {
            s.profiles.retain(|p| p.id != id);
            if s.active_profile.as_deref() == Some(&id) {
                s.active_profile = Some("8gb".into());
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Restore a built-in profile to its defaults ("Perso" gets fresh hardware suggestions).
#[tauri::command]
pub async fn reset_profile(settings: SettingsState<'_>, id: String) -> Result<Profile, String> {
    let store = settings.inner().clone();
    blocking(move || {
        let current = store.get();
        let key = current
            .profiles
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| p.builtin.clone())
            .ok_or("Seuls les profils intégrés peuvent être réinitialisés.")?;
        let mut fresh = profiles::builtin(&key).ok_or("Profil intégré inconnu.")?;
        if key == "custom" {
            profiles::apply_suggestion(&mut fresh.params, &generic_suggestion());
        }
        fresh.id = id.clone();
        let out = fresh.clone();
        store
            .update(|s| {
                if let Some(p) = s.profiles.iter_mut().find(|p| p.id == id) {
                    *p = fresh;
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(out)
    })
    .await
}

#[tauri::command]
pub fn set_active_profile(settings: SettingsState<'_>, id: String) -> Result<(), String> {
    if !settings.get().profiles.iter().any(|p| p.id == id) {
        return Err("Profil introuvable.".into());
    }
    settings.update(|s| s.active_profile = Some(id)).map(|_| ()).map_err(|e| e.to_string())
}

#[derive(Serialize)]
pub struct ProfileCheck {
    pub args: Vec<String>,
    pub command_line: String,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    /// Flags unknown to the installed llama-server; `None` when no engine is installed.
    pub unknown_flags: Option<Vec<String>>,
}

/// Build the command line for a profile and check it (values + flags of the installed engine).
#[tauri::command]
pub async fn check_profile(
    settings: SettingsState<'_>,
    engine: Engine<'_>,
    profile: Profile,
) -> Result<ProfileCheck, String> {
    let s = settings.get();
    let (mut errors, mut warnings) = profile.params.check();
    let model = match &s.model_path {
        Some(m) => m.clone(),
        None => {
            warnings.push("Aucun modèle choisi : le chemin -m sera celui du modèle sélectionné.".into());
            "<modèle.gguf>".into()
        }
    };
    let auto_threads = blocking(|| Ok(hw::suggest(&hw::detect(), &hw::ModelHint::default()).threads)).await?;
    let args = profile.params.to_args(&model, auto_threads);

    let (exe, unknown_flags) = match engine.server_exe() {
        Ok(exe) => {
            let unknown = engine.validate_args(&args).await.map_err(|e| e.to_string())?;
            if !unknown.is_empty() {
                errors.push(format!(
                    "Options inconnues de cette version de llama-server : {}",
                    unknown.join(", ")
                ));
            }
            (exe.display().to_string(), Some(unknown))
        }
        Err(_) => {
            warnings.push("Moteur non installé : options non vérifiées.".into());
            ("llama-server.exe".into(), None)
        }
    };
    Ok(ProfileCheck { command_line: profiles::command_line(&exe, &args), args, errors, warnings, unknown_flags })
}
