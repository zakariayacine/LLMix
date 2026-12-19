//! Tauri commands for the API gateway.

use std::sync::Arc;

use tauri::State;

use super::SettingsState;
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
