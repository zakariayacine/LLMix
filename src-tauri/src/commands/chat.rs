//! Chat page: try the model from the LLMix window.

use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::oneshot;

use super::gateway::GatewayState;
use crate::gateway::chat::relay;

/// Stop signal of the answer being written, if any.
#[derive(Default)]
pub struct ChatState(Mutex<Option<oneshot::Sender<()>>>);

impl ChatState {
    /// Dropping the sender wakes the receiver, which cancels the request.
    pub fn stop(&self) {
        self.0.lock().unwrap().take();
    }
}

/// Stream an answer to `on_event`. Returns true when complete, false when stopped.
#[tauri::command]
pub async fn chat_send(
    gateway: GatewayState<'_>,
    chat: State<'_, ChatState>,
    mut request: Value,
    on_event: Channel<Value>,
) -> Result<bool, String> {
    if !request.is_object() {
        return Err("Requête invalide.".into());
    }
    request["stream"] = json!(true);
    let body = request.to_string();
    let (tx, rx) = oneshot::channel();
    // One chat at a time: a new message replaces an unfinished one.
    *chat.0.lock().unwrap() = Some(tx);
    let answer = async {
        let resp = gateway.local_chat(body.as_bytes()).await;
        relay(resp, |v| on_event.send(v).map_err(|e| e.to_string())).await
    };
    // Dropping `answer` closes the connection: llama-server cancels the generation.
    tokio::select! {
        r = answer => r.map(|()| true),
        _ = rx => Ok(false),
    }
}

#[tauri::command]
pub fn chat_stop(chat: State<'_, ChatState>) {
    chat.stop();
}
