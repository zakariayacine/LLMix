//! Model lifecycle policy around the llama-server process:
//! - on-demand start: the first API request starts the model when it is stopped;
//! - idle unload: on demand, stop the model after N minutes without requests;
//! - preload: warm the Windows file cache with the selected model while it is stopped.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};

use crate::gateway::{Gateway, UpstreamSource};
use crate::preload::Preloader;
use crate::process::{ServerManager, State, Upstream};
use crate::settings::SettingsStore;

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub struct Supervisor {
    app: AppHandle,
    server: Arc<ServerManager>,
    /// Last API request start or end (unix seconds).
    last_activity: AtomicU64,
    /// A start triggered by a request is being resolved.
    waking: AtomicBool,
    /// When the last on-demand start failed (unix seconds): not retried right away.
    failed_at: AtomicU64,
}

impl Supervisor {
    pub fn new(app: AppHandle, server: Arc<ServerManager>) -> Arc<Self> {
        Arc::new(Self { app, server, last_activity: AtomicU64::new(now_s()), waking: AtomicBool::new(false), failed_at: AtomicU64::new(0) })
    }

    fn settings(&self) -> Arc<SettingsStore> {
        self.app.state::<Arc<SettingsStore>>().inner().clone()
    }

    /// Preload the selected model if it is worth it (stopped, fits in RAM, option on).
    pub fn preload_selected(&self) {
        let s = self.settings().get();
        let Some(model) = s.model_path else { return };
        if !s.app.preload || self.server.status().state != State::Stopped {
            return;
        }
        let files = crate::models::model_files(std::path::Path::new(&model));
        let size: u64 = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        let hw = crate::hw::detect();
        let room = hw.ram_total_mb.saturating_sub(crate::hw::suggest::RAM_RESERVE_MB) * 1024 * 1024;
        if size > 0 && size <= room {
            self.app.state::<Arc<Preloader>>().start(model, files);
        }
    }

    /// Every 30 s: stop an idle on-demand model.
    pub fn spawn_idle_watch(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let prefs = me.settings().get().app;
                if !prefs.on_demand || prefs.idle_unload_min == 0 {
                    continue;
                }
                let st = me.server.status();
                if st.state != State::Running {
                    continue;
                }
                let g = me.app.state::<Arc<Gateway>>().status();
                if g.active + g.queued > 0 {
                    continue;
                }
                // Idle since the last request, or since the model started if none came.
                let since_req = now_s().saturating_sub(me.last_activity.load(Ordering::Relaxed));
                let idle = since_req.min(st.uptime_s.unwrap_or(0));
                if idle >= prefs.idle_unload_min as u64 * 60 {
                    me.server.note(format!("Inactif depuis {} min : modèle déchargé (mode à la demande).", idle / 60));
                    me.server.stop_async().await;
                }
            }
        });
    }
}

impl UpstreamSource for Supervisor {
    fn upstream(&self) -> Upstream {
        self.server.upstream()
    }

    fn wake(&self) -> bool {
        if !self.settings().get().app.on_demand {
            return false;
        }
        if self.waking.load(Ordering::SeqCst) {
            return true;
        }
        if now_s().saturating_sub(self.failed_at.load(Ordering::SeqCst)) < 10 {
            return false;
        }
        match self.server.status().state {
            State::Starting | State::Running => return true,
            // A failed start is reported, not retried on every request.
            State::Crashed => return false,
            State::Stopped | State::Stopping => {}
        }
        if self.waking.swap(true, Ordering::SeqCst) {
            return true;
        }
        self.touch();
        let app = self.app.clone();
        let me = app.state::<Arc<Supervisor>>().inner().clone();
        tauri::async_runtime::spawn(async move {
            // A stop in progress must finish first.
            while me.server.status().state == State::Stopping {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if let Err(e) = crate::desktop::start_model(&app).await {
                me.server.note(format!("Démarrage à la demande impossible : {e}"));
                me.failed_at.store(now_s(), Ordering::SeqCst);
            }
            me.waking.store(false, Ordering::SeqCst);
        });
        true
    }

    fn touch(&self) {
        self.last_activity.store(now_s(), Ordering::Relaxed);
    }
}
