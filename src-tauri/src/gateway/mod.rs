//! API gateway: the only network entry point. llama-server stays on 127.0.0.1.

pub mod chat;
mod proxy;
mod queue;
mod trim;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

pub use proxy::UpstreamSource;
use crate::admin::{AdminAuth, AdminState};
use crate::keys::KeyStore;
use proxy::AppState;
use queue::ModelQueue;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewayConfig {
    pub port: u16,
    /// Listen on all interfaces (local network) instead of 127.0.0.1 only.
    pub lan: bool,
    /// Requests allowed to wait while one is running; beyond that: HTTP 429.
    pub max_queue: usize,
    /// Accept requests coming from this machine without an API key.
    pub local_no_auth: bool,
    /// Web admin (/admin) reachable from other machines too.
    pub admin_remote: bool,
    /// Request larger than the context: shorten old tool results instead of failing.
    pub trim_overflow: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self { port: 8080, lan: false, max_queue: 8, local_no_auth: false, admin_remote: false, trim_overflow: false }
    }
}

impl GatewayConfig {
    pub fn check(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("Port invalide.".into());
        }
        if self.max_queue > 1000 {
            return Err("File d'attente : 1000 au maximum.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewayStatus {
    pub running: bool,
    pub config: GatewayConfig,
    /// Base URLs clients can use (`http://host:port/v1`).
    pub urls: Vec<String>,
    pub error: Option<String>,
    pub active: usize,
    pub queued: usize,
    pub served: u64,
    pub rejected: u64,
    /// Usable API keys (not revoked nor expired).
    pub active_keys: u64,
    /// Latest request: tokens used and context size.
    pub last_context: Option<(u64, u32)>,
}

struct Inner {
    cfg: GatewayConfig,
    running: Option<Running>,
    error: Option<String>,
    queue: Arc<ModelQueue>,
}

struct Running {
    shutdown: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

pub struct Gateway {
    upstream: Arc<dyn UpstreamSource>,
    keys: Arc<KeyStore>,
    auth: Arc<AdminAuth>,
    http: reqwest::Client,
    state: Mutex<Inner>,
}

/// Primary LAN address (no packet is sent: UDP connect only picks a route).
fn lan_ip() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET-1, never routed
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

impl Gateway {
    pub fn new(upstream: Arc<dyn UpstreamSource>, keys: Arc<KeyStore>, auth: Arc<AdminAuth>) -> Arc<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        let cfg = GatewayConfig::default();
        let queue = ModelQueue::new(cfg.max_queue);
        Arc::new(Self { upstream, keys, auth, http, state: Mutex::new(Inner { cfg, running: None, error: None, queue }) })
    }

    pub fn status(&self) -> GatewayStatus {
        let s = self.state.lock().unwrap();
        let Inner { cfg, running, error, queue } = &*s;
        let mut urls = vec![format!("http://127.0.0.1:{}/v1", cfg.port)];
        if cfg.lan
            && let Some(ip) = lan_ip()
        {
            urls.push(format!("http://{ip}:{}/v1", cfg.port));
        }
        GatewayStatus {
            running: running.is_some(),
            config: cfg.clone(),
            urls: if running.is_some() { urls } else { vec![] },
            error: error.clone(),
            active: queue.active(),
            queued: queue.waiting(),
            served: queue.served.load(Ordering::Relaxed),
            rejected: queue.rejected.load(Ordering::Relaxed),
            active_keys: self.keys.count_active(),
            last_context: self.keys.last_context(),
        }
    }

    /// (Re)start listening with `cfg`. Requests in flight on the old listener finish normally.
    pub async fn apply(&self, cfg: GatewayConfig) -> GatewayStatus {
        self.stop().await;
        let ip = if cfg.lan { IpAddr::V4(Ipv4Addr::UNSPECIFIED) } else { IpAddr::V4(Ipv4Addr::LOCALHOST) };
        let addr = SocketAddr::new(ip, cfg.port);
        let queue = {
            let s = self.state.lock().unwrap();
            // Keep the queue (and its counters) unless its size changed.
            if s.cfg.max_queue == cfg.max_queue { Arc::clone(&s.queue) } else { ModelQueue::new(cfg.max_queue) }
        };
        let result = match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                let app = proxy::router(Arc::new(AppState {
                    upstream: Arc::clone(&self.upstream),
                    queue: Arc::clone(&queue),
                    http: self.http.clone(),
                    keys: Arc::clone(&self.keys),
                    local_no_auth: cfg.local_no_auth,
                    trim_overflow: cfg.trim_overflow,
                }))
                .merge(crate::admin::router(Arc::new(AdminState {
                    auth: Arc::clone(&self.auth),
                    keys: Arc::clone(&self.keys),
                    upstream: Arc::clone(&self.upstream),
                    remote: cfg.admin_remote,
                })));
                let (tx, rx) = oneshot::channel::<()>();
                let task = tokio::spawn(async move {
                    let _ = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                        .with_graceful_shutdown(async {
                            let _ = rx.await;
                        })
                        .await;
                });
                Ok(Running { shutdown: tx, task })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                Err(format!("Le port {} est déjà utilisé par une autre application.", cfg.port))
            }
            Err(e) => Err(format!("Écoute impossible sur {addr} : {e}")),
        };
        {
            let mut s = self.state.lock().unwrap();
            s.cfg = cfg;
            s.queue = queue;
            match result {
                Ok(r) => {
                    s.running = Some(r);
                    s.error = None;
                }
                Err(e) => {
                    s.running = None;
                    s.error = Some(e);
                }
            }
        }
        self.status()
    }

    /// Chat request from the LLMix window itself: no key and no network listener needed,
    /// but the same queue and usage log as the API.
    pub async fn local_chat(&self, body: &[u8]) -> axum::response::Response {
        let st = {
            let s = self.state.lock().unwrap();
            AppState {
                upstream: Arc::clone(&self.upstream),
                queue: Arc::clone(&s.queue),
                http: self.http.clone(),
                keys: Arc::clone(&self.keys),
                local_no_auth: false,
                trim_overflow: s.cfg.trim_overflow,
            }
        };
        proxy::serve(&st, None, "LLMix (chat)".into(), "/v1/chat/completions", body).await
    }

    pub async fn stop(&self) {
        let running = self.state.lock().unwrap().running.take();
        if let Some(Running { shutdown, mut task }) = running {
            let _ = shutdown.send(());
            // Stop accepting at once; give open streams a moment, then cut them.
            if tokio::time::timeout(Duration::from_secs(2), &mut task).await.is_err() {
                task.abort();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Upstream;

    struct Down;
    impl UpstreamSource for Down {
        fn upstream(&self) -> Upstream {
            Upstream::Down
        }
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    #[tokio::test]
    async fn apply_restart_and_port_conflict() {
        let g = { let k = Arc::new(KeyStore::in_memory()); Gateway::new(Arc::new(Down), Arc::clone(&k), Arc::new(AdminAuth::new(k))) };
        let port = free_port();
        let st = g.apply(GatewayConfig { port, ..Default::default() }).await;
        assert!(st.running, "{:?}", st.error);
        assert_eq!(st.urls, vec![format!("http://127.0.0.1:{port}/v1")]);
        let h: serde_json::Value =
            reqwest::get(format!("http://127.0.0.1:{port}/health")).await.unwrap().json().await.unwrap();
        assert_eq!(h["model"], "stopped");

        // a second gateway on the same port fails with a clear message
        let g2 = { let k = Arc::new(KeyStore::in_memory()); Gateway::new(Arc::new(Down), Arc::clone(&k), Arc::new(AdminAuth::new(k))) };
        let st2 = g2.apply(GatewayConfig { port, ..Default::default() }).await;
        assert!(!st2.running);
        assert!(st2.error.unwrap().contains("déjà utilisé"));

        // re-apply on another port frees the first one
        let port2 = free_port();
        assert!(g.apply(GatewayConfig { port: port2, ..Default::default() }).await.running);
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());

        g.stop().await;
        assert!(!g.status().running);
    }

    #[test]
    fn config_defaults_and_checks() {
        let c: GatewayConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c, GatewayConfig { port: 8080, lan: false, max_queue: 8, local_no_auth: false, admin_remote: false, trim_overflow: false });
        assert!(GatewayConfig { port: 0, ..c.clone() }.check().is_err());
        assert!(c.check().is_ok());
    }
}
