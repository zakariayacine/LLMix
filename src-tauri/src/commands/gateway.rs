//! Tauri commands for the API gateway.

use std::sync::Arc;

use tauri::State;

use super::{blocking, SettingsState};
use crate::admin::AdminAuth;
use crate::gateway::{Gateway, GatewayConfig, GatewayStatus};

pub type GatewayState<'a> = State<'a, Arc<Gateway>>;

#[tauri::command]
pub fn gateway_status(gateway: GatewayState<'_>) -> GatewayStatus {
    gateway.status()
}

/// Save the configuration and restart the listener with it.
#[tauri::command]
pub async fn gateway_apply(
    settings: SettingsState<'_>,
    gateway: GatewayState<'_>,
    config: GatewayConfig,
) -> Result<GatewayStatus, String> {
    config.check()?;
    settings.update(|s| s.gateway = config.clone()).map_err(|e| e.to_string())?;
    Ok(gateway.apply(config).await)
}

pub type Admin<'a> = State<'a, Arc<AdminAuth>>;

#[derive(serde::Serialize)]
pub struct AdminInfo {
    pub configured: bool,
    pub min_length: usize,
}

#[tauri::command]
pub fn admin_info(admin: Admin<'_>) -> AdminInfo {
    AdminInfo { configured: admin.configured(), min_length: crate::admin::auth::MIN_PASSWORD_LEN }
}

/// Set or replace the web admin password. The desktop window is the machine owner's,
/// so the current password is not asked; open web sessions are closed.
#[tauri::command]
pub async fn admin_set_password(admin: Admin<'_>, password: String) -> Result<AdminInfo, String> {
    let a = admin.inner().clone();
    blocking(move || a.set_password(&password)).await?;
    Ok(admin_info(admin))
}