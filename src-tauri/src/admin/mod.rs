//! Web admin served by the gateway under /admin: API keys and usage log,
//! behind a password set from the desktop window.

pub mod auth;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};

pub use auth::AdminAuth;
use auth::LoginError;

use crate::gateway::UpstreamSource;
use crate::keys::{KeyParams, KeyStore, UsageQuery};
use crate::process::Upstream;

const COOKIE: &str = "llmix_admin";
/// Mutating requests must carry this header: a cross-site form cannot set it (CSRF).
const CSRF_HEADER: &str = "x-llmix-admin";

/// Built web admin (Vite `admin.html` entry). Read from disk in debug builds.
#[derive(RustEmbed)]
#[folder = "../dist/"]
#[include = "admin.html"]
#[include = "assets/*"]
#[allow_missing = true]
struct Assets;

pub struct AdminState {
    pub auth: Arc<AdminAuth>,
    pub keys: Arc<KeyStore>,
    pub upstream: Arc<dyn UpstreamSource>,
    /// Allow the admin from other machines (otherwise this machine only).
    pub remote: bool,
}

type St = State<Arc<AdminState>>;

fn err(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

fn is_loopback(addr: &SocketAddr) -> bool {
    addr.ip().is_loopback() || addr.ip().to_canonical().is_loopback()
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
}

/// Network, CSRF and session checks shared by the API routes.
fn guard(st: &AdminState, addr: &SocketAddr, method: &Method, headers: &HeaderMap, session: bool) -> Result<(), Response> {
    if !st.remote && !is_loopback(addr) {
        return Err(err(StatusCode::FORBIDDEN, "Administration accessible depuis cette machine uniquement."));
    }
    if method != Method::GET && headers.get(CSRF_HEADER).is_none() {
        return Err(err(StatusCode::FORBIDDEN, "En-tête de sécurité manquant."));
    }
    if session && !cookie(headers).is_some_and(|t| st.auth.check(t)) {
        return Err(err(StatusCode::UNAUTHORIZED, "Session expirée, reconnectez-vous."));
    }
    Ok(())
}

macro_rules! guarded {
    ($st:expr, $addr:expr, $method:expr, $headers:expr) => {
        if let Err(r) = guard(&$st, &$addr, &$method, &$headers, true) {
            return r;
        }
    };
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("blocking task")
}

fn json_result<T: serde::Serialize>(r: Result<T, String>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, e),
    }
}

pub fn router(state: Arc<AdminState>) -> Router {
    Router::new()
        .route("/admin", get(|| async { Redirect::permanent("/admin/") }))
        .route("/admin/", get(page))
        .route("/admin/assets/{*file}", get(asset))
        .route("/admin/api/session", get(session))
        .route("/admin/api/login", post(login))
        .route("/admin/api/logout", post(logout))
        .route("/admin/api/password", post(password))
        .route("/admin/api/status", get(status))
        .route("/admin/api/keys", get(keys_list).post(key_create))
        .route("/admin/api/keys/{id}", put(key_update).delete(key_delete))
        .route("/admin/api/keys/{id}/revoke", post(key_revoke))
        .route("/admin/api/usage", get(usage))
        .with_state(state)
}

// ---------- static files ----------

fn security_headers(r: &mut Response) {
    let h = r.headers_mut();
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
}

async fn page(State(st): St, ConnectInfo(addr): ConnectInfo<SocketAddr>) -> Response {
    if !st.remote && !is_loopback(&addr) {
        return (StatusCode::FORBIDDEN, "Administration LLMix accessible depuis cette machine uniquement.")
            .into_response();
    }
    let Some(f) = Assets::get("admin.html") else {
        return (StatusCode::NOT_FOUND, "Interface d'administration absente de ce build.").into_response();
    };
    let mut r = f.data.into_owned().into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    );
    security_headers(&mut r);
    r
}

async fn asset(Path(file): Path<String>) -> Response {
    let path = format!("assets/{file}");
    let Some(f) = Assets::get(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match path.rsplit('.').next() {
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    let mut r = f.data.into_owned().into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    // Vite file names carry a content hash.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    security_headers(&mut r);
    r
}

// ---------- session ----------

async fn session(State(st): St, ConnectInfo(addr): ConnectInfo<SocketAddr>, m: Method, h: HeaderMap) -> Response {
    if let Err(r) = guard(&st, &addr, &m, &h, false) {
        return r;
    }
    let authenticated = cookie(&h).is_some_and(|t| st.auth.check(t));
    Json(json!({ "configured": st.auth.configured(), "authenticated": authenticated })).into_response()
}

#[derive(Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Json(b): Json<LoginBody>,
) -> Response {
    if let Err(r) = guard(&st, &addr, &m, &h, false) {
        return r;
    }
    let auth = Arc::clone(&st.auth);
    let ip = addr.ip().to_canonical();
    match blocking(move || auth.login(ip, &b.password)).await {
        Ok(token) => {
            let mut r = Json(json!({ "ok": true })).into_response();
            let c = format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/admin; Max-Age=43200");
            r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap());
            r
        }
        Err(LoginError::NotConfigured) => err(
            StatusCode::CONFLICT,
            "Aucun mot de passe défini : ouvrez la fenêtre LLMix pour le créer.",
        ),
        Err(LoginError::Wrong) => err(StatusCode::UNAUTHORIZED, "Mot de passe incorrect."),
        Err(LoginError::Throttled { retry_after_s }) => {
            let mut r = err(
                StatusCode::TOO_MANY_REQUESTS,
                format!("Trop d'essais : réessayez dans {retry_after_s} s."),
            );
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(retry_after_s));
            r
        }
    }
}

async fn logout(State(st): St, ConnectInfo(addr): ConnectInfo<SocketAddr>, m: Method, h: HeaderMap) -> Response {
    if let Err(r) = guard(&st, &addr, &m, &h, false) {
        return r;
    }
    if let Some(t) = cookie(&h) {
        st.auth.logout(t);
    }
    let mut r = Json(json!({ "ok": true })).into_response();
    let c = format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/admin; Max-Age=0");
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap());
    r
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn password(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Json(b): Json<PasswordBody>,
) -> Response {
    guarded!(st, addr, m, h);
    let auth = Arc::clone(&st.auth);
    let ip = addr.ip().to_canonical();
    json_result(blocking(move || auth.change_password(ip, &b.current, &b.new)).await.map(|_| json!({ "ok": true })))
}

// ---------- data ----------

async fn status(State(st): St, ConnectInfo(addr): ConnectInfo<SocketAddr>, m: Method, h: HeaderMap) -> Response {
    guarded!(st, addr, m, h);
    let (state, model) = match st.upstream.upstream() {
        Upstream::Ready { model, .. } => ("ready", Some(model)),
        Upstream::Loading { model } => ("loading", Some(model)),
        Upstream::Down => ("stopped", None),
    };
    Json(json!({ "model_state": state, "model": model, "version": env!("CARGO_PKG_VERSION") })).into_response()
}

async fn keys_list(State(st): St, ConnectInfo(addr): ConnectInfo<SocketAddr>, m: Method, h: HeaderMap) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    json_result(blocking(move || k.list()).await)
}

async fn key_create(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Json(p): Json<KeyParams>,
) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    let mut r = json_result(blocking(move || k.create(p)).await);
    // the response carries the full key: never cache it
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn key_update(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Path(id): Path<i64>,
    Json(p): Json<KeyParams>,
) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    json_result(blocking(move || k.update(id, p)).await)
}

async fn key_revoke(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    json_result(blocking(move || k.revoke(id)).await.map(|_| Value::Null))
}

async fn key_delete(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    json_result(blocking(move || k.delete(id)).await.map(|_| Value::Null))
}

async fn usage(
    State(st): St,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    m: Method,
    h: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> Response {
    guarded!(st, addr, m, h);
    let k = Arc::clone(&st.keys);
    json_result(blocking(move || k.usage(&q)).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Down;
    impl UpstreamSource for Down {
        fn upstream(&self) -> Upstream {
            Upstream::Down
        }
    }

    async fn serve(configured: bool, remote: bool) -> (String, Arc<AdminState>) {
        let keys = Arc::new(KeyStore::in_memory());
        let auth = Arc::new(AdminAuth::new(Arc::clone(&keys)));
        if configured {
            auth.set_password("correct horse battery").unwrap();
        }
        let st = Arc::new(AdminState { auth, keys, upstream: Arc::new(Down), remote });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = router(Arc::clone(&st));
        tokio::spawn(async move {
            axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap()
        });
        (base, st)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::new()
    }

    async fn login(base: &str, pw: &str) -> reqwest::Response {
        client()
            .post(format!("{base}/admin/api/login"))
            .header(CSRF_HEADER, "1")
            .json(&json!({ "password": pw }))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn login_session_and_key_management() {
        let (base, _) = serve(true, false).await;

        // nothing without a session
        let r = client().get(format!("{base}/admin/api/keys")).send().await.unwrap();
        assert_eq!(r.status(), 401);
        let s: Value = client().get(format!("{base}/admin/api/session")).send().await.unwrap().json().await.unwrap();
        assert_eq!(s, json!({ "configured": true, "authenticated": false }));

        assert_eq!(login(&base, "wrong").await.status(), 401);
        let r = login(&base, "correct horse battery").await;
        assert_eq!(r.status(), 200);
        let set_cookie = r.headers()["set-cookie"].to_str().unwrap().to_string();
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
        let c = set_cookie.split(';').next().unwrap().to_string();

        // create a key: needs the CSRF header
        let body = json!({ "name": "web", "expires_at": null, "rpm": 30, "daily_tokens": null });
        let r = client().post(format!("{base}/admin/api/keys")).header("cookie", &c).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 403);
        let r = client()
            .post(format!("{base}/admin/api/keys"))
            .header("cookie", &c)
            .header(CSRF_HEADER, "1")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["cache-control"], "no-store");
        let created: Value = r.json().await.unwrap();
        assert!(created["secret"].as_str().unwrap().starts_with("llx-"));
        let id = created["key"]["id"].as_i64().unwrap();

        let list: Value =
            client().get(format!("{base}/admin/api/keys")).header("cookie", &c).send().await.unwrap().json().await.unwrap();
        assert_eq!(list[0]["name"], "web");
        assert!(list[0].get("secret").is_none());

        let r = client()
            .post(format!("{base}/admin/api/keys/{id}/revoke"))
            .header("cookie", &c)
            .header(CSRF_HEADER, "1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let r = client()
            .delete(format!("{base}/admin/api/keys/{id}"))
            .header("cookie", &c)
            .header(CSRF_HEADER, "1")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);

        let u = client()
            .get(format!("{base}/admin/api/usage?limit=10"))
            .header("cookie", &c)
            .send()
            .await
            .unwrap();
        assert_eq!(u.status(), 200);

        // logout ends the session
        client()
            .post(format!("{base}/admin/api/logout"))
            .header("cookie", &c)
            .header(CSRF_HEADER, "1")
            .send()
            .await
            .unwrap();
        let r = client().get(format!("{base}/admin/api/keys")).header("cookie", &c).send().await.unwrap();
        assert_eq!(r.status(), 401);
    }

    #[tokio::test]
    async fn not_configured_and_throttling() {
        let (base, st) = serve(false, false).await;
        assert_eq!(login(&base, "anything-long").await.status(), 409);
        st.auth.set_password("correct horse battery").unwrap();
        for _ in 0..5 {
            assert_eq!(login(&base, "nope").await.status(), 401);
        }
        let r = login(&base, "correct horse battery").await;
        assert_eq!(r.status(), 429);
        assert!(r.headers().contains_key("retry-after"));
    }

    #[test]
    fn remote_clients_need_the_option() {
        let keys = Arc::new(KeyStore::in_memory());
        let auth = Arc::new(AdminAuth::new(Arc::clone(&keys)));
        let mut st = AdminState { auth, keys, upstream: Arc::new(Down), remote: false };
        let lan: SocketAddr = "192.168.1.5:5000".parse().unwrap();
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let h = HeaderMap::new();
        assert!(guard(&st, &lan, &Method::GET, &h, false).is_err());
        assert!(guard(&st, &local, &Method::GET, &h, false).is_ok());
        st.remote = true;
        assert!(guard(&st, &lan, &Method::GET, &h, false).is_ok());
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; llmix_admin=abc; b=2"));
        assert_eq!(cookie(&h), Some("abc"));
    }
}
