//! OpenAI-compatible HTTP API in front of llama-server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde_json::{json, Value};

use super::queue::ModelQueue;
use super::trim;
use crate::keys::{now_ms, AuthError, AuthKey, KeyStore, LimitError, UsageRecord};
use crate::process::Upstream;

/// Longest wait for a loading model before answering 503 (large models from disk).
const LOAD_WAIT: Duration = Duration::from_secs(600);
/// Request bodies above this size are refused (long prompts are a few MB at most).
const MAX_BODY: usize = 32 * 1024 * 1024;
/// Non-streamed responses are kept up to this size to read their token usage.
const MAX_JSON_SCAN: usize = 8 * 1024 * 1024;
/// Attempts at shortening a request that exceeds the context (sizes are estimates).
const MAX_TRIMS: u32 = 4;

pub trait UpstreamSource: Send + Sync + 'static {
    fn upstream(&self) -> Upstream;
    /// The model is down and a request wants it: start it if this is allowed (on-demand
    /// mode). True while a start is triggered or under way.
    fn wake(&self) -> bool {
        false
    }
    /// A model request started or ended (idle tracking).
    fn touch(&self) {}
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
    pub keys: Arc<KeyStore>,
    /// Accept requests from this machine without a key.
    pub local_no_auth: bool,
    /// Shorten old tool results when a request exceeds the context.
    pub trim_overflow: bool,
}

/// OpenAI-style error body.
pub fn error(status: StatusCode, kind: &str, message: impl Into<String>) -> Response {
    error_code(status, kind, status.as_u16().to_string(), message)
}

fn error_code(status: StatusCode, kind: &str, code: impl Into<String>, message: impl Into<String>) -> Response {
    let body = json!({ "error": { "message": message.into(), "type": kind, "code": code.into() } });
    (status, Json(body)).into_response()
}

fn with_retry_after(mut r: Response, secs: u64) -> Response {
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

fn is_loopback(addr: &SocketAddr) -> bool {
    let ip = addr.ip();
    ip.is_loopback() || ip.to_canonical().is_loopback()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = v.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn unauthorized(message: &str) -> Response {
    error_code(StatusCode::UNAUTHORIZED, "invalid_request_error", "invalid_api_key", message)
}

/// `Ok(None)`: local request accepted without a key.
fn authorize(st: &AppState, addr: &SocketAddr, headers: &HeaderMap) -> Result<Option<AuthKey>, Response> {
    match bearer(headers) {
        Some(token) => match st.keys.authenticate(token) {
            Ok(k) => Ok(Some(k)),
            Err(AuthError::Invalid) => Err(unauthorized("Incorrect API key provided.")),
            Err(AuthError::Revoked) => Err(unauthorized("This API key has been revoked.")),
            Err(AuthError::Expired) => Err(unauthorized("This API key has expired.")),
        },
        None if st.local_no_auth && is_loopback(addr) => Ok(None),
        None => Err(unauthorized("Missing API key. Send it as 'Authorization: Bearer llx-...'.")),
    }
}

async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let model = match st.upstream.upstream() {
        Upstream::Ready { .. } => "ready",
        Upstream::Loading { .. } => "loading",
        Upstream::Down => "stopped",
    };
    Json(json!({ "status": "ok", "model": model }))
}

async fn models(
    State(st): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = authorize(&st, &addr, &headers) {
        return r;
    }
    let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let data: Vec<Value> = match st.upstream.upstream() {
        Upstream::Ready { model, ctx, .. } => {
            // `context_length`: lets clients size their conversations by themselves.
            vec![json!({ "id": model, "object": "model", "created": created, "owned_by": "llmix",
                         "context_length": ctx })]
        }
        Upstream::Loading { model } => {
            vec![json!({ "id": model, "object": "model", "created": created, "owned_by": "llmix" })]
        }
        Upstream::Down => vec![],
    };
    Json(json!({ "object": "list", "data": data })).into_response()
}

/// Wait until the model is ready: requests sent while it loads (or that started it,
/// on demand) are held instead of failing. None = ready.
async fn wait_ready(st: &AppState) -> Option<Response> {
    let deadline = Instant::now() + LOAD_WAIT;
    loop {
        let up = st.upstream.upstream();
        match &up {
            Upstream::Ready { .. } => return None,
            Upstream::Loading { .. } => {}
            Upstream::Down => {
                if !st.upstream.wake() {
                    return unavailable(&up);
                }
            }
        }
        if Instant::now() >= deadline {
            return unavailable(&up);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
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

/// The engine froze during the request and LLMix is replacing it (see the watchdog).
const FROZEN: &str = "The model engine stopped responding: LLMix is restarting it. Retry shortly.";

/// Token counts from a response object: `usage` (OpenAI) or llama.cpp `timings`
/// (streamed chat completions only carry the latter).
fn extract_usage(v: &Value) -> Option<(u64, u64)> {
    if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
        return Some((u["prompt_tokens"].as_u64()?, u["completion_tokens"].as_u64()?));
    }
    let t = v.get("timings")?;
    let prompt = t["prompt_n"].as_u64()? + t["cache_n"].as_u64().unwrap_or(0);
    Some((prompt, t["predicted_n"].as_u64()?))
}

/// Writes one usage row when dropped: after the response ends, or when the client goes away.
struct Tracker {
    keys: Arc<KeyStore>,
    rec: UsageRecord,
    start: Instant,
    /// SSE: incomplete last line. JSON: whole body (bounded).
    buf: Vec<u8>,
    /// Streamed content chunks: completion estimate if the stream is cut before the end.
    deltas: u64,
}

impl Tracker {
    fn observe(&mut self, chunk: &[u8]) {
        if !self.rec.stream {
            if self.buf.len() + chunk.len() <= MAX_JSON_SCAN {
                self.buf.extend_from_slice(chunk);
            }
            return;
        }
        self.buf.extend_from_slice(chunk);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            self.observe_sse_line(&line);
        }
    }

    fn observe_sse_line(&mut self, line: &[u8]) {
        let Some(data) = line.strip_prefix(b"data: ") else { return };
        let text = String::from_utf8_lossy(data);
        if text.contains("\"usage\"") || text.contains("\"timings\"") {
            if let Some((p, c)) = serde_json::from_str::<Value>(text.trim()).ok().as_ref().and_then(extract_usage) {
                self.rec.prompt_tokens = Some(p);
                self.rec.completion_tokens = Some(c);
            }
        } else if (text.contains("\"content\":\"") && !text.contains("\"content\":\"\""))
            || (text.contains("\"text\":\"") && !text.contains("\"text\":\"\""))
        {
            self.deltas += 1;
        }
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        if !self.rec.stream
            && !self.buf.is_empty()
            && let Some((p, c)) = serde_json::from_slice::<Value>(&self.buf).ok().as_ref().and_then(extract_usage)
        {
            self.rec.prompt_tokens = Some(p);
            self.rec.completion_tokens = Some(c);
        }
        if self.rec.completion_tokens.is_none() && self.deltas > 0 {
            self.rec.completion_tokens = Some(self.deltas);
        }
        self.rec.duration_ms = self.start.elapsed().as_millis() as u64;
        self.keys.log(&self.rec);
    }
}

async fn completions(
    State(st): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    match authorize(&st, &addr, &headers) {
        Ok(key) => serve(&st, key, addr.ip().to_canonical().to_string(), uri.path(), &body).await,
        Err(r) => r,
    }
}

/// Run one model request for an already authorized caller: limits, wait for the model,
/// queue, forward to llama-server, usage log.
pub async fn serve(st: &AppState, key: Option<AuthKey>, client: String, path: &str, body: &[u8]) -> Response {
    let start = Instant::now();
    let mut t = Tracker {
        keys: Arc::clone(&st.keys),
        rec: UsageRecord {
            ts: now_ms(),
            key_id: key.as_ref().map(|k| k.id),
            endpoint: path.to_string(),
            client,
            ..Default::default()
        },
        start,
        buf: Vec::new(),
        deltas: 0,
    };
    // Every return below logs one usage row (Tracker::drop) with this status.
    macro_rules! fail {
        ($resp:expr) => {{
            let r: Response = $resp;
            t.rec.status = r.status().as_u16();
            return r;
        }};
    }

    if let Some(k) = &key {
        match st.keys.check_limits(k) {
            Ok(()) => {}
            Err(LimitError::Rpm { retry_after_s }) => fail!(with_retry_after(
                error_code(
                    StatusCode::TOO_MANY_REQUESTS,
                    "rate_limit_error",
                    "rate_limit_exceeded",
                    "Rate limit reached for this API key (requests per minute).",
                ),
                retry_after_s
            )),
            Err(LimitError::DailyTokens) => fail!(error_code(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limit_error",
                "insufficient_quota",
                "Token quota for the last 24 hours exhausted for this API key.",
            )),
        }
    }

    let Ok(mut req) = serde_json::from_slice::<Value>(body) else {
        fail!(error(StatusCode::BAD_REQUEST, "invalid_request_error", "Request body must be valid JSON."));
    };
    if !req.is_object() {
        fail!(error(StatusCode::BAD_REQUEST, "invalid_request_error", "Request body must be a JSON object."));
    }
    t.rec.stream = req["stream"] == Value::Bool(true);
    st.upstream.touch();
    if let Some(r) = wait_ready(st).await {
        fail!(r);
    }

    // One model request at a time.
    let Ok(slot) = st.queue.acquire().await else {
        fail!(with_retry_after(
            error(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", "Too many requests waiting, retry later."),
            2
        ));
    };
    t.rec.wait_ms = start.elapsed().as_millis() as u64;

    // The server may have stopped while we waited.
    let up = st.upstream.upstream();
    if let Some(r) = unavailable(&up) {
        fail!(r);
    }
    let Upstream::Ready { port, model, ctx } = up else { unreachable!() };

    // Single local model: whatever name the client asked for, answer with ours.
    req["model"] = Value::String(model);

    let url = format!("http://127.0.0.1:{port}{path}");
    t.rec.ctx = ctx;
    let mut tries = 0;
    let upstream = loop {
        let r = match st.http.post(&url).json(&req).send().await {
            Ok(r) => r,
            Err(_) if matches!(st.upstream.upstream(), Upstream::Loading { .. }) => {
                fail!(with_retry_after(error(StatusCode::SERVICE_UNAVAILABLE, "server_error", FROZEN), 15))
            }
            Err(e) => fail!(error(StatusCode::BAD_GATEWAY, "server_error", format!("llama-server unreachable: {e}"))),
        };
        if !st.trim_overflow || r.status() != reqwest::StatusCode::BAD_REQUEST {
            break r;
        }
        // Refused: when the context is exceeded, shorten old tool results and try again.
        let body = r.bytes().await.unwrap_or_default();
        let over = serde_json::from_slice::<Value>(&body).ok().as_ref().and_then(trim::overflow);
        let cut = match over {
            Some((prompt, ctx)) if tries < MAX_TRIMS => trim::trim(&mut req, prompt, ctx),
            _ => 0,
        };
        if cut == 0 {
            let mut resp = (StatusCode::BAD_REQUEST, body).into_response();
            resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            fail!(resp);
        }
        t.rec.trimmed += cut;
        tries += 1;
    };
    let trimmed = t.rec.trimmed;

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    t.rec.status = status.as_u16();
    let content_type = upstream.headers().get(reqwest::header::CONTENT_TYPE).cloned();
    let is_sse = content_type
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    t.rec.stream = is_sse;

    // The slot and tracker live as long as the body stream: released (and usage logged)
    // when the response ends or the client disconnects. Dropping the upstream stream
    // also makes llama-server cancel the generation.
    let source = Arc::clone(&st.upstream);
    let stream = upstream.bytes_stream().map(move |chunk| {
        let _ = &slot;
        match chunk {
            Ok(c) => {
                t.observe(&c);
                Ok(c)
            }
            Err(e) => {
                t.rec.status = StatusCode::BAD_GATEWAY.as_u16();
                if !is_sse {
                    return Err(e);
                }
                // The status line is already sent: report the failure as a last event.
                let message = match source.upstream() {
                    Upstream::Loading { .. } => FROZEN.to_string(),
                    _ => format!("The model stopped during the answer: {e}"),
                };
                let event = json!({ "error": { "message": message, "type": "server_error", "code": "502" } });
                Ok(Bytes::from(format!("\n\ndata: {event}\n\n")))
            }
        }
    });

    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = status;
    let h = resp.headers_mut();
    if let Some(ct) = content_type.and_then(|v| HeaderValue::from_bytes(v.as_bytes()).ok()) {
        h.insert(header::CONTENT_TYPE, ct);
    }
    if trimmed > 0 {
        h.insert("x-llmix-trimmed", HeaderValue::from(trimmed));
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
    use crate::keys::{KeyParams, UsageQuery};
    use std::sync::Mutex;

    /// Upstream state, and what a request-triggered start (on demand) switches it to.
    struct Fake(Mutex<Upstream>, Mutex<Option<Upstream>>);
    impl UpstreamSource for Fake {
        fn upstream(&self) -> Upstream {
            self.0.lock().unwrap().clone()
        }
        fn wake(&self) -> bool {
            match self.1.lock().unwrap().take() {
                Some(next) => {
                    *self.0.lock().unwrap() = next;
                    true
                }
                None => false,
            }
        }
    }

    /// Fake llama-server: echoes the model name; streams 3 SSE events slowly then a
    /// final chunk with llama.cpp timings, like the real chat endpoint.
    async fn fake_llama() -> u16 {
        async fn chat(Json(v): Json<Value>) -> Response {
            // Context of 10 000 "tokens" of 4 characters, like the real refusal.
            let tokens = v.to_string().chars().count() / 4;
            if tokens > 10_000 {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": { "code": 400,
                    "message": "request exceeds the available context size", "type": "exceed_context_size_error",
                    "n_prompt_tokens": tokens, "n_ctx": 10_000 } }))).into_response();
            }
            if v["stream"] == json!(true) {
                let model = v["model"].as_str().unwrap().to_string();
                let s = futures_util::stream::iter(0..4).then(move |i| {
                    let model = model.clone();
                    async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        let line = if i < 3 {
                            format!("data: {{\"i\":{i},\"model\":\"{model}\",\"choices\":[{{\"delta\":{{\"content\":\"t{i}\"}}}}]}}\n\n")
                        } else {
                            "data: {\"choices\":[],\"timings\":{\"cache_n\":2,\"prompt_n\":5,\"predicted_n\":3}}\n\ndata: [DONE]\n\n".to_string()
                        };
                        Ok::<_, std::io::Error>(Bytes::from(line))
                    }
                });
                let mut r = Response::new(Body::from_stream(s));
                r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                r
            } else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Json(json!({ "model": v["model"], "choices": [], "usage": {"prompt_tokens": 11, "completion_tokens": 22} }))
                    .into_response()
            }
        }
        let app = Router::new().route("/v1/chat/completions", post(chat));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    struct Gw {
        base: String,
        fake: Arc<Fake>,
        keys: Arc<KeyStore>,
        secret: String,
    }

    impl Gw {
        fn post(&self, path: &str, body: Value) -> reqwest::RequestBuilder {
            reqwest::Client::new().post(format!("{}{path}", self.base)).bearer_auth(&self.secret).json(&body)
        }
    }

    async fn gateway(up: Upstream, max_waiting: usize, key: KeyParams, local_no_auth: bool) -> Gw {
        let fake = Arc::new(Fake(Mutex::new(up), Mutex::new(None)));
        let keys = Arc::new(KeyStore::in_memory());
        let secret = keys.create(key).unwrap().secret;
        let st = Arc::new(AppState {
            upstream: fake.clone(),
            queue: ModelQueue::new(max_waiting),
            http: reqwest::Client::new(),
            keys: Arc::clone(&keys),
            local_no_auth,
            trim_overflow: false,
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(l, router(st).into_make_service_with_connect_info::<SocketAddr>()).await.unwrap()
        });
        Gw { base, fake, keys, secret }
    }

    fn key(name: &str) -> KeyParams {
        KeyParams { name: name.into(), ..Default::default() }
    }

    async fn wait_usage(keys: &KeyStore, n: usize) -> Vec<crate::keys::UsageRow> {
        for _ in 0..50 {
            let rows = keys.usage(&UsageQuery::default()).unwrap();
            if rows.len() >= n {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("usage rows not written");
    }

    #[tokio::test]
    async fn proxies_rewrites_model_streams_and_logs_usage() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Ready { port, model: "local".into(), ctx: Some(1000) }, 8, key("k"), false).await;

        let r: Value = g
            .post("/v1/chat/completions", json!({ "model": "gpt-4o", "messages": [] }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r["model"], "local");

        let r = g.post("/v1/chat/completions", json!({ "stream": true, "messages": [] })).send().await.unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        // chunks arrive progressively, not all at once at the end
        let mut s = r.bytes_stream();
        let t0 = Instant::now();
        let first = s.next().await.unwrap().unwrap();
        assert!(t0.elapsed() < Duration::from_millis(250), "first chunk buffered");
        assert!(String::from_utf8_lossy(&first).contains("\"i\":0"));
        while let Some(c) = s.next().await {
            c.unwrap();
        }

        let rows = wait_usage(&g.keys, 2).await;
        let (stream, json) = (&rows[0].record, &rows[1].record);
        assert!(stream.stream && !json.stream);
        assert_eq!((json.prompt_tokens, json.completion_tokens), (Some(11), Some(22)));
        // prompt = prompt_n + cache_n from llama.cpp timings
        assert_eq!((stream.prompt_tokens, stream.completion_tokens), (Some(7), Some(3)));
        assert_eq!(rows[0].key_name.as_deref(), Some("k"));
        assert!(json.duration_ms >= 200);
        assert_eq!(json.client, "127.0.0.1");

        let m: Value = reqwest::Client::new()
            .get(format!("{}/v1/models", g.base))
            .bearer_auth(&g.secret)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(m["data"][0]["id"], "local");
        assert_eq!(m["data"][0]["context_length"], 1000);
    }

    #[tokio::test]
    async fn window_chat_needs_no_key_and_is_logged() {
        let port = fake_llama().await;
        let st = AppState {
            upstream: Arc::new(Fake(Mutex::new(Upstream::Ready { port, model: "m".into(), ctx: Some(1000) }), Mutex::new(None))),
            queue: ModelQueue::new(8),
            http: reqwest::Client::new(),
            keys: Arc::new(KeyStore::in_memory()),
            local_no_auth: false,
            trim_overflow: false,
        };
        let body = json!({ "stream": true, "messages": [] }).to_string();
        let r = serve(&st, None, "LLMix (chat)".into(), "/v1/chat/completions", body.as_bytes()).await;
        assert_eq!(st.queue.active(), 1, "takes the single model slot");
        let mut text = String::new();
        crate::gateway::chat::relay(r, |v| {
            text.push_str(v["choices"][0]["delta"]["content"].as_str().unwrap_or(""));
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(text, "t0t1t2");
        assert_eq!(st.queue.active(), 0);
        let rows = wait_usage(&st.keys, 1).await;
        assert_eq!((rows[0].record.key_id, rows[0].record.client.as_str()), (None, "LLMix (chat)"));
    }

    #[tokio::test]
    async fn oversized_request_is_trimmed_only_when_enabled() {
        let port = fake_llama().await;
        let mut messages = vec![json!({"role": "system", "content": "rules"})];
        for i in 0..10 {
            messages.push(json!({"role": "assistant", "tool_calls": [{"id": i}]}));
            messages.push(json!({"role": "tool", "tool_call_id": i, "content": "x".repeat(6000)}));
        }
        let body = json!({ "messages": messages }).to_string();
        let too_big = json!({ "messages": [{"role": "user", "content": "x".repeat(60_000)}] }).to_string();
        for (on, body, status) in [(false, &body, 400), (true, &body, 200), (true, &too_big, 400)] {
            let st = AppState {
                upstream: Arc::new(Fake(
                    Mutex::new(Upstream::Ready { port, model: "m".into(), ctx: Some(10_000) }),
                    Mutex::new(None),
                )),
                queue: ModelQueue::new(8),
                http: reqwest::Client::new(),
                keys: Arc::new(KeyStore::in_memory()),
                local_no_auth: false,
                trim_overflow: on,
            };
            let r = serve(&st, None, "t".into(), "/v1/chat/completions", body.as_bytes()).await;
            assert_eq!(r.status(), status);
            assert_eq!(r.headers().contains_key("x-llmix-trimmed"), status == 200);
            let text = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
            if status == 400 {
                let v: Value = serde_json::from_slice(&text).unwrap();
                assert_eq!(v["error"]["type"], "exceed_context_size_error", "original error passed on");
            }
            let row = wait_usage(&st.keys, 1).await.remove(0).record;
            assert_eq!((row.status, row.trimmed > 0, row.ctx), (status, status == 200, Some(10_000)));
            assert_eq!(st.keys.last_context(), (status == 200).then_some((33, 10_000)));
            assert_eq!(st.queue.active(), 0);
        }
    }

    /// The engine is killed while it answers: before the headers, then in mid-stream.
    #[tokio::test]
    async fn frozen_engine_gives_a_clear_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for head in [
            "",
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n8\r\ndata: 1\n\r\n",
        ] {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            let g = gateway(Upstream::Ready { port, model: "m".into(), ctx: Some(1000) }, 8, key("k"), false).await;
            let fake = Arc::clone(&g.fake);
            tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let _ = s.read(&mut [0; 4096]).await;
                s.write_all(head.as_bytes()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
                *fake.0.lock().unwrap() = Upstream::Loading { model: "m".into() };
            });
            let r = g.post("/v1/chat/completions", json!({ "stream": true })).send().await.unwrap();
            assert_eq!(r.status(), if head.is_empty() { 503 } else { 200 });
            assert_eq!(r.headers().contains_key("retry-after"), head.is_empty());
            let text = r.text().await.expect("ends cleanly");
            assert!(text.contains("LLMix is restarting it"), "{text}");
            let status = wait_usage(&g.keys, 1).await[0].record.status;
            assert_eq!(status, if head.is_empty() { 503 } else { 502 });
        }
    }

    #[tokio::test]
    async fn cut_stream_counts_received_chunks() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Ready { port, model: "m".into(), ctx: Some(1000) }, 8, key("k"), false).await;
        let r = g.post("/v1/chat/completions", json!({ "stream": true })).send().await.unwrap();
        let mut s = r.bytes_stream();
        s.next().await.unwrap().unwrap();
        s.next().await.unwrap().unwrap();
        drop(s); // client disconnects after 2 tokens
        let rows = wait_usage(&g.keys, 1).await;
        let c = rows[0].record.completion_tokens.unwrap();
        assert!((2..=3).contains(&c), "{c}");
    }

    #[tokio::test]
    async fn auth_is_required_unless_local_exemption() {
        let g = gateway(Upstream::Down, 8, key("k"), false).await;
        let c = reqwest::Client::new();
        let url = format!("{}/v1/chat/completions", g.base);

        let r = c.post(&url).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 401);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "invalid_api_key");
        let r = c.post(&url).bearer_auth("llx-wrong").json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 401);
        assert_eq!(c.get(format!("{}/v1/models", g.base)).send().await.unwrap().status(), 401);
        // /health stays open (no information beyond the model state)
        assert_eq!(c.get(format!("{}/health", g.base)).send().await.unwrap().status(), 200);

        let id = g.keys.list().unwrap()[0].id;
        g.keys.revoke(id).unwrap();
        let r = c.post(&url).bearer_auth(&g.secret).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 401);
        let v: Value = r.json().await.unwrap();
        assert!(v["error"]["message"].as_str().unwrap().contains("revoked"));
        // rejected keys are not logged
        assert!(g.keys.usage(&UsageQuery::default()).unwrap().is_empty());

        let open = gateway(Upstream::Down, 8, key("k"), true).await;
        let r = c.post(format!("{}/v1/chat/completions", open.base)).json(&json!({})).send().await.unwrap();
        assert_eq!(r.status(), 503, "loopback without key accepted when exempted");
    }

    #[tokio::test]
    async fn per_key_rate_limit() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Ready { port, model: "m".into(), ctx: Some(1000) }, 8, KeyParams { rpm: Some(2), ..key("k") }, false)
            .await;
        for _ in 0..2 {
            assert_eq!(g.post("/v1/chat/completions", json!({})).send().await.unwrap().status(), 200);
        }
        let r = g.post("/v1/chat/completions", json!({})).send().await.unwrap();
        assert_eq!(r.status(), 429);
        assert!(r.headers().contains_key("retry-after"));
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["code"], "rate_limit_exceeded");
        let rows = wait_usage(&g.keys, 3).await;
        assert_eq!(rows[0].record.status, 429);
    }

    #[tokio::test]
    async fn queue_serializes_and_rejects_overflow() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Ready { port, model: "m".into(), ctx: Some(1000) }, 1, key("k"), false).await;
        let send = |g: &Gw| {
            let req = g.post("/v1/chat/completions", json!({"messages": []}));
            tokio::spawn(async move {
                let r = req.send().await.unwrap();
                let status = r.status().as_u16();
                let _ = r.bytes().await;
                (status, Instant::now())
            })
        };
        let t0 = Instant::now();
        let a = send(&g);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let b = send(&g);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let c = send(&g);
        let (sa, ta) = a.await.unwrap();
        let (sb, tb) = b.await.unwrap();
        let (sc, _) = c.await.unwrap();
        assert_eq!((sa, sb, sc), (200, 200, 429));
        // b waited for a: two 200 ms requests in sequence
        assert!(tb.duration_since(t0) >= Duration::from_millis(390), "{:?}", tb.duration_since(t0));
        assert!(ta < tb);
        let rows = wait_usage(&g.keys, 3).await;
        assert!(rows.iter().any(|r| r.record.wait_ms >= 150), "queue wait recorded");
    }

    #[tokio::test]
    async fn request_waits_for_a_loading_model() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Loading { model: "m".into() }, 8, key("k"), false).await;
        let fake = Arc::clone(&g.fake);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            *fake.0.lock().unwrap() = Upstream::Ready { port, model: "m".into(), ctx: Some(1000) };
        });
        let t0 = Instant::now();
        let r = g.post("/v1/chat/completions", json!({})).send().await.unwrap();
        assert_eq!(r.status(), 200);
        assert!(t0.elapsed() >= Duration::from_millis(400));
    }

    #[tokio::test]
    async fn on_demand_request_starts_the_model() {
        let port = fake_llama().await;
        let g = gateway(Upstream::Down, 8, key("k"), false).await;
        *g.fake.1.lock().unwrap() = Some(Upstream::Loading { model: "m".into() });
        let fake = Arc::clone(&g.fake);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            *fake.0.lock().unwrap() = Upstream::Ready { port, model: "m".into(), ctx: Some(1000) };
        });
        let r = g.post("/v1/chat/completions", json!({})).send().await.unwrap();
        assert_eq!(r.status(), 200, "the request waited for the start it triggered");
    }

    #[tokio::test]
    async fn errors_are_openai_shaped() {
        let g = gateway(Upstream::Down, 8, key("k"), false).await;
        let r = g.post("/v1/chat/completions", json!({})).send().await.unwrap();
        assert_eq!(r.status(), 503);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["error"]["type"], "server_error");


        let r = reqwest::Client::new()
            .post(format!("{}/v1/chat/completions", g.base))
            .bearer_auth(&g.secret)
            .body("not json")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400);
        let r = reqwest::get(format!("{}/v1/nope", g.base)).await.unwrap();
        assert_eq!(r.status(), 404);
    }

    #[test]
    fn bearer_parsing_and_loopback() {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("bearer  llx-abc "));
        assert_eq!(bearer(&h), Some("llx-abc"));
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic Zm9v"));
        assert_eq!(bearer(&h), None);
        assert!(is_loopback(&"[::ffff:127.0.0.1]:1".parse().unwrap()));
        assert!(!is_loopback(&"192.168.1.20:1".parse().unwrap()));
    }

    #[test]
    fn usage_extraction() {
        assert_eq!(extract_usage(&json!({"usage": {"prompt_tokens": 1, "completion_tokens": 2}})), Some((1, 2)));
        assert_eq!(extract_usage(&json!({"timings": {"prompt_n": 1, "cache_n": 4, "predicted_n": 2}})), Some((5, 2)));
        assert_eq!(extract_usage(&json!({"choices": []})), None);
        assert_eq!(extract_usage(&json!({"usage": null, "timings": {"prompt_n": 1, "predicted_n": 2}})), Some((1, 2)));
    }
}
