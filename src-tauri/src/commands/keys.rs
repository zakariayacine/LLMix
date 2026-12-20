//! Tauri commands for API keys and the usage log.

use std::sync::Arc;

use tauri::State;

use super::blocking;
use crate::keys::{CreatedKey, KeyInfo, KeyParams, KeyStore, UsageQuery, UsageRow};

pub type Keys<'a> = State<'a, Arc<KeyStore>>;

#[tauri::command]
pub async fn keys_list(keys: Keys<'_>) -> Result<Vec<KeyInfo>, String> {
    let k = keys.inner().clone();
    blocking(move || k.list()).await
}

/// Returns the full key once; only its hash is stored.
#[tauri::command]
pub async fn key_create(keys: Keys<'_>, params: KeyParams) -> Result<CreatedKey, String> {
    let k = keys.inner().clone();
    blocking(move || k.create(params)).await
}

#[tauri::command]
pub async fn key_update(keys: Keys<'_>, id: i64, params: KeyParams) -> Result<KeyInfo, String> {
    let k = keys.inner().clone();
    blocking(move || k.update(id, params)).await
}

#[tauri::command]
pub async fn key_revoke(keys: Keys<'_>, id: i64) -> Result<(), String> {
    let k = keys.inner().clone();
    blocking(move || k.revoke(id)).await
}

#[tauri::command]
pub async fn key_delete(keys: Keys<'_>, id: i64) -> Result<(), String> {
    let k = keys.inner().clone();
    blocking(move || k.delete(id)).await
}

#[tauri::command]
pub async fn usage_list(keys: Keys<'_>, query: UsageQuery) -> Result<Vec<UsageRow>, String> {
    let k = keys.inner().clone();
    blocking(move || k.usage(&query)).await
}
