//! OpenAI-compatible HTTP API in front of llama-server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde_json::{json, Value};

use super::queue::ModelQueue;
use crate::process::Upstream;

/// Request bodies above this size are refused (long prompts are a few MB at most).
const MAX_BODY: usize = 32 * 1024 * 1024;

pub trait UpstreamSource: Send + Sync + 'static {
    fn upstream(&self) -> Upstream;
}

impl UpstreamSource for crate::process::ServerManager {
    fn upstream(&self) -> Upstream {
        crate::process::ServerManager::upstream(self)
    }
}

pub struct AppState {
    pub upstream: Arc<dyn UpstreamSource>,
    pub queue: Arc<ModelQueue>,
    pub http: reqwest::Client,
}

/// OpenAI-style error body.
pub fn error(status: StatusCode, kind: &str, message: impl Into<String>) -> Response {
    let body = json!({ "error": { "message": message.into(), "type": kind, "code": status.as_u16() } });
    (status, Json(body)).into_response()
}

fn with_retry_after(mut r: Response, secs: u32) -> Response {
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
    r
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(completions))
        .route("/v1/completions", post(completions))
        .route("/v1/models", get(models))
        .route("/health", get(health))
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not_found_error", "Unknown endpoint.") })
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .with_state(state)
}

/// Until API keys exist (step 8), only this machine may call the API, even when
/// the gateway listens on the local network.
fn allowed(addr: &SocketAddr) -> bool {
    let ip = addr.ip();
    ip.is_loopback() || ip.to_canonical().is_loopback()
}

fn forbidden() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "permission_error",
        "Remote access requires an API key; none is configured on this LLMix gateway.",
    )
}

async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let model = match st.upstream.upstream() {
        Upstream::Ready { .. } => "ready",
        Upstream::Loading { .. } => "loading",
        Upstream::Down => "stopped",
    };
    Json(json!({ "status": "ok", "model": model }))
}

async fn models(State(st): State<Arc<AppState>>, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Response {
    if !allowed(&addr) {
        return forbidden();
    }
    let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let data: Vec<Value> = match st.upstream.upstream() {
        Upstream::Ready { model, .. } | Upstream::Loading { model } => {
            vec![json!({ "id": model, "object": "model", "created": created, "owned_by": "llmix" })]
        }
        Upstream::Down => vec![],
    };
    Json(json!({ "object": "list", "data": data })).into_response()
}

fn unavailable(up: &Upstream) -> Option<Response> {
    match up {
        Upstream::Ready { .. } => None,
        Upstream::Loading { .. } => Some(with_retry_after(
            error(StatusCode::SERVICE_UNAVAILABLE, "server_error", "The model is loading, retry shortly."),
            5,
        )),
        Upstream::Down => Some(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "server_error",
            "No model is running. Start it from the LLMix window.",
        )),
    }
}

async fn completions(
    State(st): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    uri: Uri,
    body: Bytes,
) -> Response {
    if !allowed(&addr) {
        return forbidden();
    }
    let Ok(mut req) = serde_json::from_slice::<Value>(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid_request_error", "Request body must be valid JSON.");
    };
    if !req.is_object() {
        return error(StatusCode::BAD_REQUEST, "invalid_request_error", "Request body must be a JSON object.");
    }
    if let Some(r) = unavailable(&st.upstream.upstream()) {
        return r;
    }

    // One model request at a time.
    let Ok(slot) = st.queue.acquire().await else {
        return with_retry_after(
            error(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", "Too many requests waiting, retry later."),
            2,
        );
    };

    // The server may have stopped while we waited.
    let up = st.upstream.upstream();
    if let Some(r) = unavailable(&up) {
        return r;
    }
    let Upstream::Ready { port, model } = up else { unreachable!() };

    // Single local model: whatever name the client asked for, answer with ours.
    req["model"] = Value::String(model);

    let url = format!("http://127.0.0.1:{port}{}", uri.path());
    let upstream = match st.http.post(url).json(&req).send().await {
        Ok(r) => r,
        Err(e) => {
            return error(StatusCode::BAD_GATEWAY, "server_error", format!("llama-server unreachable: {e}"));
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream.headers().get(reqwest::header::CONTENT_TYPE).cloned();
    let is_sse = content_type
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));

    // The slot is released when the body stream is dropped: end of response or client gone
    // (dropping the upstream stream also makes llama-server cancel the generation).
    let stream = upstream.bytes_stream().map(move |chunk| {
        let _ = &slot;
        chunk
    });

    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    if let Some(ct) = content_type.and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok()) {
        h.insert(header::CONTENT_TYPE, ct);
    }
    if is_sse {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    struct Fake(Mutex<Upstream>);
    impl UpstreamSource for Fake {
        fn upstream(&self) -> Upstream {
            self.0.lock().unwrap().clone()
        }
    }

    /// Fake llama-server: echoes the model name; streams 3 SSE events slowly.
    async fn fake_llama() -> u16 {
        async fn chat(Json(v): Json<Value>) -> Response {
            if v["stream"] == json!(true) {
                let model = v["model"].as_str().unwrap().to_string();
                let s = futures_util::stream::iter(0..3).then(move |i| {
                    let model = model.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Ok::<_, std::io::Error>(Bytes::from(format!("data: {{\"i\":{i},\"model\":\"{model}\"}}\n\n")))
                    }
                });
                let mut r = Response::new(Body::from_stream(s));
                r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                r
            } else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Json(json!({ "model": v["model"], "choices": [] })).into_response()
            }
        }
        let app = Router::new().route("/v1/chat/completions", post(chat));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    async fn gateway(up: Upstream, max_waiting: usize) -> (String, Arc<Fake>) {
        let fake = Arc::new(Fake(Mutex::new(up)));
        let st = Arc::new(AppState {
            upstream: fake.clone(),
            queue: ModelQueue::new(max_waiting),
            http: reqwest::Client::new(),
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(l, router(st).into_make_service_with_connect_info::<SocketAddr>()).await.unwrap()
        });
        (base, fake)
    }

    #[tokio::test]
    async fn proxies_rewrites_model_and_streams() {
        let port = fake_llama().await;
        let (base, _) = gateway(Upstream::Ready { port, model: "local".into() }, 8).await;
        let c = reqwest::Client::new();

        let r: Value = c
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({ "model": "gpt-4o", "messages": [] }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r["model"], "local");

        let r = c
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({ "stream": true, "messages": [] }))
            .send()
            .await
            .unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        // chunks arrive progressively, not all at once at the end
        let mut s = r.bytes_stream();
        let t0 = std::time::Instant::now();
        let first = s.next().await.unwrap().unwrap();
        assert!(t0.elapsed() < Duration::from_millis(250), "first chunk buffered");
        assert!(String::from_utf8_lossy(&first).contains("\"i\":0"));
        let mut rest = Vec::new();
        while let Some(c) = s.next().await {
            rest.extend_from_slice(&c.unwrap());
        }
        assert!(String::from_utf8_lossy(&rest).contains("\"i\":2"));

        let m: Value = c.get(format!("{base}/v1/models")).send().await.unwrap().json().await.unwrap();
        assert_eq!(m["data"][0]["id"], "local");
    }

    #[tokio::test]
    async fn queue_serializes_and_rejects_overflow() {
        let port = fake_llama().await;
        let (base, _) = gateway(Upstream::Ready { port, model: "m".into() }, 1).await;
        let send = || {
            let url = format!("{base}/v1/chat/completions");
            tokio::spawn(async move {
                let r = reqwest::Client::new().post(url).json(&json!({"messages": []})).send().await.unwrap();
                let status = r.status().as_u16();
                let _ = r.bytes().await;
                (status, std::time::Instant::now())
            })
        };
        let t0 = std::time::Instant::now();
        let a = send();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let b = send();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let c = send();
        let (sa, ta) = a.await.unwrap();
        let (sb, tb) = b.await.unwrap();
        let (sc, _) = c.await.unwrap();
        assert_eq!((sa, sb, sc), (200, 200, 429));
        // b waited for a: two 200 ms requests in sequence
        assert!(tb.duration_since(t0) >= Duration::from_millis(390), "{:?}", tb.duration_since(t0));
        assert!(ta < tb);
    }

    #[tokio::test]
    async fn errors_are_openai_shaped() {
        let (base, fake) = gateway(Upstream::Down, 8).await;
        let c = reqwest::Client::new();
        let url = format!("{base}/v1/chat/completions");

        let r = c.post(&url).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 503);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["type"], "server_error");

        *fake.0.lock().unwrap() = Upstream::Loading { model: "m".into() };
        let r = c.post(&url).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 503);
        assert_eq!(r.headers()["retry-after"], "5");

        let r = c.post(&url).body("not json").send().await.unwrap();
        assert_eq!(r.status(), 400);
        let r = c.get(format!("{base}/v1/nope")).send().await.unwrap();
        assert_eq!(r.status(), 404);
    }

    #[test]
    fn only_loopback_is_allowed_without_keys() {
        assert!(allowed(&"127.0.0.1:1".parse().unwrap()));
        assert!(allowed(&"[::1]:1".parse().unwrap()));
        assert!(allowed(&"[::ffff:127.0.0.1]:1".parse().unwrap()));
        assert!(!allowed(&"192.168.1.20:1".parse().unwrap()));
    }
}
