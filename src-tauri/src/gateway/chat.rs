//! Reads the answer to a chat request made by the LLMix window.

use axum::response::Response;
use futures_util::StreamExt;
use serde_json::Value;

/// Complete `data:` payloads found in a stream of bytes cut anywhere.
#[derive(Default)]
struct SseLines(Vec<u8>);

impl SseLines {
    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        self.0.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.0.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.0.drain(..=pos).collect();
            // "[DONE]" and comments are not JSON: ignored.
            if let Some(v) = line.strip_prefix(b"data:").and_then(|d| serde_json::from_slice(d).ok()) {
                out.push(v);
            }
        }
        out
    }
}

/// Pass each streamed event to `emit`, until the end or an error.
pub async fn relay(resp: Response, mut emit: impl FnMut(Value) -> Result<(), String>) -> Result<(), String> {
    let status = resp.status();
    let mut body = resp.into_body().into_data_stream();
    if !status.is_success() {
        let mut raw = Vec::new();
        while let Some(Ok(c)) = body.next().await {
            raw.extend_from_slice(&c);
        }
        let v: Value = serde_json::from_slice(&raw).unwrap_or_default();
        return Err(v["error"]["message"].as_str().map_or_else(|| format!("Erreur {status}"), str::to_string));
    }
    let mut lines = SseLines::default();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| format!("Réponse interrompue : {e}"))?;
        for v in lines.push(&chunk) {
            if let Some(m) = v["error"]["message"].as_str() {
                return Err(m.to_string());
            }
            emit(v)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;

    #[tokio::test]
    async fn events_survive_arbitrary_cuts() {
        let text = "data: {\"t\":\"é1\"}\n\ndata: {\"t\":\"2\"}\n\ndata: [DONE]\n\n";
        // one byte at a time: cuts inside "é" too
        let parts: Vec<Result<Vec<u8>, std::io::Error>> = text.bytes().map(|b| Ok(vec![b])).collect();
        let resp = Response::new(Body::from_stream(futures_util::stream::iter(parts)));
        let mut got = Vec::new();
        relay(resp, |v| {
            got.push(v["t"].as_str().unwrap().to_string());
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(got, ["é1", "2"]);
    }

    #[tokio::test]
    async fn error_bodies_and_error_events_are_reported() {
        let mut r = Response::new(Body::from(r#"{"error":{"message":"too long"}}"#));
        *r.status_mut() = StatusCode::BAD_REQUEST;
        assert_eq!(relay(r, |_| Ok(())).await, Err("too long".into()));
        let r = Response::new(Body::from("data: {\"error\":{\"message\":\"boom\"}}\n\n"));
        assert_eq!(relay(r, |_| Ok(())).await, Err("boom".into()));
    }
}
