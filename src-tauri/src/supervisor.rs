//! Model lifecycle policy around the llama-server process:
//! - on-demand start: the first API request starts the model when it is stopped;
//! - idle unload: on demand, stop the model after N minutes without requests;
//! - watchdog: a frozen engine (no progress on a request) is replaced;
//! - preload: warm the Windows file cache with the selected model while it is stopped.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};

use crate::gateway::{Gateway, UpstreamSource};
use crate::bench::BenchManager;
use crate::preload::Preloader;
use crate::process::{watchdog, ServerManager, State, Upstream};
use crate::settings::SettingsStore;

/// Automatic restarts allowed per hour: beyond, the cause must be fixed first.
const MAX_RESTARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(3600);

/// Record a restart. None: too many already in the last hour.
fn allow_restart(past: &mut Vec<Instant>, now: Instant) -> Option<usize> {
    past.retain(|t| now.duration_since(*t) < RESTART_WINDOW);
    if past.len() >= MAX_RESTARTS {
        return None;
    }
    past.push(now);
    Some(past.len())
}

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
    /// Restarts made by the watchdog.
    restarts: Mutex<Vec<Instant>>,
}

impl Supervisor {
    pub fn new(app: AppHandle, server: Arc<ServerManager>) -> Arc<Self> {
        Arc::new(Self { app, server, last_activity: AtomicU64::new(now_s()), waking: AtomicBool::new(false), failed_at: AtomicU64::new(0), restarts: Mutex::new(Vec::new()) })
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

impl Supervisor {
    /// Replace the engine when it freezes during a request.
    pub fn spawn_watchdog(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Some((run, port)) = me.server.running() else { continue };
                // Only while the gateway has a request in progress: nothing to poll at rest.
                // A benchmark stops and starts the engine by itself.
                let busy = || {
                    me.app.state::<Arc<Gateway>>().status().active > 0
                        && !me.app.state::<Arc<BenchManager>>().progress().running
                };
                let alive = || me.server.running().is_some_and(|(r, _)| r == run);
                if watchdog::watch(port, watchdog::STALL_LIMIT, watchdog::TICK, busy, alive).await {
                    me.recover(run).await;
                }
            }
        });
    }

    async fn recover(&self, run: u64) {
        let min = watchdog::STALL_LIMIT.as_secs() / 60;
        self.server.note(format!("Moteur figé : aucun progrès depuis {min} min. Redémarrage automatique."));
        self.keep_logs();
        if !self.server.stop_frozen(run).await {
            return;
        }
        let count = allow_restart(&mut self.restarts.lock().unwrap(), Instant::now());
        let Some(count) = count else {
            self.server.fail(&format!(
                "Le moteur s'est figé {} fois en une heure : LLMix ne le relance plus. Redémarrez le PC, puis \
                 vérifiez le pilote de la carte graphique.",
                MAX_RESTARTS + 1
            ));
            return;
        };
        if let Err(e) = crate::desktop::start_model(&self.app).await {
            self.server.fail(&format!("Moteur figé, et son redémarrage a échoué : {e}"));
            return;
        }
        self.server.set_incident(format!(
            "Le moteur ne répondait plus : LLMix l'a redémarré automatiquement ({count} fois dans la dernière \
             heure). La requête en cours a été interrompue."
        ));
    }

    /// The log is cleared at the next start: keep the one of the frozen run.
    fn keep_logs(&self) {
        let Ok(dir) = self.app.path().app_local_data_dir() else { return };
        let text: String = self.server.logs().iter().map(|l| format!("{} {}\n", l.ts, l.text)).collect();
        if let Err(e) = std::fs::write(dir.join("last-freeze.log"), text) {
            eprintln!("LLMix: could not keep the log of the frozen engine: {e}");
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_are_limited_per_hour() {
        let (mut past, t0) = (Vec::new(), Instant::now());
        let at = |min: u64| t0 + Duration::from_secs(min * 60);
        assert_eq!(allow_restart(&mut past, at(0)), Some(1));
        assert_eq!(allow_restart(&mut past, at(10)), Some(2));
        assert_eq!(allow_restart(&mut past, at(20)), Some(3));
        assert_eq!(allow_restart(&mut past, at(30)), None);
        assert_eq!(allow_restart(&mut past, at(61)), Some(3), "the first one is forgotten");
    }
}
