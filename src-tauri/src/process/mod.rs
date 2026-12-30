//! llama-server process manager: start / stop / restart, live logs, health,
//! speed (tokens/s) and memory usage.
//!
//! llama-server always listens on 127.0.0.1 on a free port chosen at start;
//! only the LLMix gateway talks to it.

mod job;
pub mod logs;
pub mod watchdog;

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::oneshot;

use job::Job;
use logs::{LogBuffer, LogLine, Speed};

/// Model loading can be long (tens of GB from disk): generous limit.
const START_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const HEALTH_INTERVAL: Duration = Duration::from_millis(400);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// A process frozen in the GPU driver can take long to die.
const FROZEN_STOP_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Stopped,
    Starting,
    Running,
    Stopping,
    Crashed,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerStatus {
    pub state: State,
    pub pid: Option<u32>,
    /// Loopback port of llama-server (internal, used by the gateway).
    pub port: Option<u16>,
    pub uptime_s: Option<u64>,
    /// Seconds spent loading the model (Starting → Running).
    pub load_s: Option<f64>,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub error: Option<String>,
    pub speed: Speed,
    pub command_line: Option<String>,
    /// Context size (tokens) reported by the running llama-server.
    pub ctx: Option<u32>,
    /// Working, but worse than it could be (shown on the home page).
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerStats {
    pub ram_mb: Option<u64>,
    /// VRAM used by llama-server itself (NVML; often unavailable under Windows WDDM).
    pub vram_process_mb: Option<u64>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    /// GPU VRAM used now minus before launch: estimate of llama-server's share when NVML
    /// cannot report per-process usage.
    pub vram_delta_mb: Option<u64>,
}

/// What to launch (resolved by the caller from settings, profile and engine).
pub struct Launch {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub profile: String,
    pub model: String,
    /// Automatic settings only: largest context the model supports, to notice when a
    /// busy GPU forced a much smaller one.
    pub auto_ctx_max: Option<u64>,
}

pub enum Event {
    Status(Box<ServerStatus>),
    Log(LogLine),
}

struct Inner {
    state: State,
    generation: u64,
    pid: Option<u32>,
    port: Option<u16>,
    started_at: Option<Instant>,
    load_s: Option<f64>,
    profile: Option<String>,
    model: Option<String>,
    error: Option<String>,
    command_line: Option<String>,
    kill: Option<oneshot::Sender<()>>,
    /// GPU VRAM used just before launch.
    vram_baseline_mb: Option<u64>,
    ctx: Option<u32>,
    warning: Option<String>,
    auto_ctx_max: Option<u64>,
}

pub struct ServerManager {
    inner: Mutex<Inner>,
    logs: Mutex<LogBuffer>,
    speed: Mutex<Speed>,
    emit: Box<dyn Fn(Event) + Send + Sync>,
    job: Option<Job>,
    /// Frozen engine being replaced: requests wait for the new one.
    recovering: AtomicBool,
    /// What the watchdog did, shown until the user stops the model.
    incident: Mutex<Option<String>>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// State of llama-server as seen by the API gateway.
#[derive(Debug, Clone, PartialEq)]
pub enum Upstream {
    Ready { port: u16, model: String, ctx: Option<u32> },
    Loading { model: String },
    Down,
}

/// API model name: file name without extension nor `-00001-of-00003` split suffix.
pub fn model_alias(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let stem = name.strip_suffix(".gguf").unwrap_or(name);
    let b = stem.as_bytes();
    let is_split = b.len() > 15
        && b[b.len() - 15] == b'-'
        && &stem[stem.len() - 9..stem.len() - 5] == "-of-"
        && stem[stem.len() - 14..stem.len() - 9].bytes().all(|c| c.is_ascii_digit())
        && stem[stem.len() - 5..].bytes().all(|c| c.is_ascii_digit());
    if is_split { stem[..stem.len() - 15].to_string() } else { stem.to_string() }
}

/// The root cause of a failed run: llama.cpp prints a short burst of error lines
/// ("failed to ...") ending with a generic one, so take the first line of the last
/// burst, without its timestamp/level prefix.
fn last_error_line(lines: &[LogLine]) -> Option<String> {
    let is_err = |t: &str| {
        let l = t.to_ascii_lowercase();
        !t.starts_with("[LLMix]") && (l.contains("error") || l.contains("failed"))
    };
    let recent: Vec<&str> = lines.iter().rev().take(60).map(|l| l.text.as_str()).collect();
    let last = recent.iter().position(|t| is_err(t))?;
    let mut first = last;
    // walk back (older lines) while the burst continues, tolerating one unrelated line
    let mut i = last + 1;
    while i < recent.len() && i <= first + 2 {
        if is_err(recent[i]) {
            first = i;
        }
        i += 1;
    }
    let t = recent[first];
    // "0.00.258.182 W llama_init_from_model: failed ..." -> "llama_init_from_model: failed ..."
    let msg = [" E ", " W ", " I "].iter().find_map(|m| t.split_once(m).map(|(_, r)| r)).unwrap_or(t).trim();
    Some(msg.chars().take(300).collect())
}

/// Context size of the running llama-server.
async fn read_ctx(http: &reqwest::Client, port: u16) -> Option<u32> {
    let v: serde_json::Value =
        http.get(format!("http://127.0.0.1:{port}/props")).send().await.ok()?.json().await.ok()?;
    u32::try_from(v["default_generation_settings"]["n_ctx"].as_u64()?).ok()
}

/// Below this context size, long conversations and agents fail.
const COMFORT_CTX: u64 = 32_768;
/// VRAM in use before our start above which other programs are to blame.
const BUSY_VRAM_MB: u64 = 1536;

/// The automatic settings got a small context because the GPU was already busy.
fn low_context_warning(ctx: Option<u32>, max: Option<u64>, vram_before_mb: Option<u64>) -> Option<String> {
    let (ctx, busy) = (ctx? as u64, vram_before_mb?);
    if ctx >= COMFORT_CTX.min(max?) || busy < BUSY_VRAM_MB {
        return None;
    }
    Some(format!(
        "Contexte réduit à {ctx} tokens : {:.1} Go de VRAM étaient déjà utilisés par d'autres programmes au \
         démarrage. Fermez-les, puis arrêtez et redémarrez le modèle.",
        busy as f64 / 1024.0
    ))
}

fn main_gpu_used() -> Option<u64> {
    crate::hw::gpu_usage().iter().max_by_key(|g| g.vram_total_mb).map(|g| g.vram_used_mb)
}

/// A free loopback port (bound then released; the tiny race is acceptable here).
fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

impl ServerManager {
    pub fn new(emit: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                state: State::Stopped,
                generation: 0,
                pid: None,
                port: None,
                started_at: None,
                load_s: None,
                profile: None,
                model: None,
                error: None,
                command_line: None,
                kill: None,
                vram_baseline_mb: None,
                ctx: None,
                warning: None,
                auto_ctx_max: None,
            }),
            logs: Mutex::new(LogBuffer::default()),
            speed: Mutex::new(Speed::default()),
            emit: Box::new(emit),
            job: Job::new().ok(),
            recovering: AtomicBool::new(false),
            incident: Mutex::new(None),
        })
    }

    pub fn status(&self) -> ServerStatus {
        let i = self.inner.lock().unwrap();
        ServerStatus {
            state: i.state,
            pid: i.pid,
            port: i.port,
            uptime_s: i.started_at.map(|t| t.elapsed().as_secs()),
            load_s: i.load_s,
            profile: i.profile.clone(),
            model: i.model.clone(),
            error: i.error.clone(),
            speed: *self.speed.lock().unwrap(),
            command_line: i.command_line.clone(),
            ctx: i.ctx,
            warning: i.warning.clone().or_else(|| self.incident.lock().unwrap().clone()),
        }
    }

    /// Where the gateway should send requests.
    pub fn upstream(&self) -> Upstream {
        let i = self.inner.lock().unwrap();
        let model = || i.model.as_deref().map(model_alias).unwrap_or_default();
        match (i.state, i.port) {
            (State::Running, Some(port)) => Upstream::Ready { port, model: model(), ctx: i.ctx },
            (State::Starting, _) => Upstream::Loading { model: model() },
            _ if self.recovering.load(Ordering::SeqCst) => Upstream::Loading { model: model() },
            _ => Upstream::Down,
        }
    }

    pub fn logs(&self) -> Vec<LogLine> {
        self.logs.lock().unwrap().snapshot()
    }

    fn emit_status(&self) {
        (self.emit)(Event::Status(Box::new(self.status())));
    }

    /// A message from LLMix itself in the server log.
    pub fn note(&self, text: impl Into<String>) {
        self.log(format!("[LLMix] {}", text.into()));
    }

    fn log(&self, text: String) {
        let line = LogLine { ts: now_ms(), text };
        self.logs.lock().unwrap().push(line.clone());
        (self.emit)(Event::Log(line));
    }

    /// Set the state only if `generation` is still the current run.
    fn set_state(&self, generation: u64, f: impl FnOnce(&mut Inner)) -> bool {
        let mut i = self.inner.lock().unwrap();
        if i.generation != generation {
            return false;
        }
        f(&mut i);
        drop(i);
        self.emit_status();
        true
    }

    pub fn start(self: &Arc<Self>, launch: Launch) -> Result<ServerStatus, String> {
        let mut inner = self.inner.lock().unwrap();
        if matches!(inner.state, State::Starting | State::Running | State::Stopping) {
            return Err("llama-server est déjà lancé.".into());
        }
        let port = free_port().map_err(|e| format!("aucun port libre : {e}"))?;
        let vram_baseline_mb = main_gpu_used();
        let mut args = launch.args.clone();
        args.extend(
            ["--host", "127.0.0.1", "--port", &port.to_string(), "--no-ui", "--metrics", "--alias"].map(String::from),
        );
        args.push(model_alias(&launch.model));
        args.extend(
            // The gateway sends one request at a time; streaming can be long.
            ["--timeout", "3600"].map(String::from),
        );
        let command_line = crate::profiles::command_line(&launch.exe.display().to_string(), &args);

        let mut cmd = tokio::process::Command::new(&launch.exe);
        cmd.args(&args)
            .current_dir(launch.exe.parent().unwrap_or(std::path::Path::new(".")))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| format!("lancement impossible : {e}"))?;

        #[cfg(windows)]
        if let (Some(job), Some(h)) = (&self.job, child.raw_handle()) {
            let _ = job.assign(h);
        }

        inner.generation += 1;
        let generation = inner.generation;
        let (kill_tx, kill_rx) = oneshot::channel();
        *inner = Inner {
            state: State::Starting,
            generation,
            pid: child.id(),
            port: Some(port),
            started_at: Some(Instant::now()),
            load_s: None,
            profile: Some(launch.profile),
            model: Some(launch.model),
            error: None,
            command_line: Some(command_line.clone()),
            kill: Some(kill_tx),
            vram_baseline_mb,
            ctx: None,
            warning: None,
            auto_ctx_max: launch.auto_ctx_max,
        };
        self.recovering.store(false, Ordering::SeqCst);
        drop(inner);

        self.logs.lock().unwrap().clear();
        *self.speed.lock().unwrap() = Speed::default();
        self.log(format!("[LLMix] {command_line}"));

        if let Some(out) = child.stdout.take() {
            self.spawn_reader(out, generation);
        }
        if let Some(err) = child.stderr.take() {
            self.spawn_reader(err, generation);
        }
        self.spawn_monitor(child, kill_rx, generation);
        self.spawn_health(port, generation);

        self.emit_status();
        Ok(self.status())
    }

    fn spawn_reader(self: &Arc<Self>, stream: impl AsyncRead + Unpin + Send + 'static, generation: u64) {
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if me.inner.lock().unwrap().generation != generation {
                    break;
                }
                let finished_request = me.speed.lock().unwrap().update(&line);
                me.log(line);
                if finished_request {
                    me.emit_status();
                }
            }
        });
    }

    fn spawn_monitor(
        self: &Arc<Self>,
        mut child: tokio::process::Child,
        kill_rx: oneshot::Receiver<()>,
        generation: u64,
    ) {
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let exit = tokio::select! {
                status = child.wait() => status,
                _ = kill_rx => {
                    let _ = child.kill().await;
                    child.wait().await
                }
            };
            let requested = me.inner.lock().unwrap().state == State::Stopping;
            let code = exit.as_ref().ok().and_then(|s| s.code());
            let code_text = code.map_or_else(|| "inconnu".to_string(), |c| c.to_string());
            me.log(format!("[LLMix] llama-server arrêté (code {code_text})"));
            let cause = if requested { None } else { last_error_line(&me.logs()) };
            me.set_state(generation, |i| {
                i.pid = None;
                i.port = None;
                i.started_at = None;
                i.kill = None;
                if requested {
                    i.state = State::Stopped;
                } else {
                    i.state = State::Crashed;
                    i.error.get_or_insert_with(|| match cause {
                        Some(cause) => format!("llama-server s'est arrêté (code {code_text}) : {cause}"),
                        None => format!("llama-server s'est arrêté de façon inattendue (code {code_text}). Voir les logs."),
                    });
                }
            });
        });
    }

    fn spawn_health(self: &Arc<Self>, port: u16, generation: u64) {
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let http = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().unwrap();
            let url = format!("http://127.0.0.1:{port}/health");
            let t0 = Instant::now();
            loop {
                tokio::time::sleep(HEALTH_INTERVAL).await;
                {
                    let i = me.inner.lock().unwrap();
                    if i.generation != generation || i.state != State::Starting {
                        return;
                    }
                }
                // 503 while loading, 200 when ready.
                if let Ok(r) = http.get(&url).send().await
                    && r.status().is_success()
                {
                    let load = t0.elapsed().as_secs_f64();
                    let ctx = read_ctx(&http, port).await;
                    me.set_state(generation, |i| {
                        if i.state == State::Starting {
                            i.state = State::Running;
                            i.load_s = Some(load);
                            i.ctx = ctx;
                            i.warning = low_context_warning(ctx, i.auto_ctx_max, i.vram_baseline_mb);
                        }
                    });
                    me.log(format!("[LLMix] modèle prêt en {load:.1} s"));
                    return;
                }
                if t0.elapsed() > START_TIMEOUT {
                    me.set_state(generation, |i| {
                        i.error = Some("Délai de chargement dépassé (15 min).".into());
                    });
                    me.stop_async().await;
                    return;
                }
            }
        });
    }

    /// Stop llama-server (TerminateProcess) and wait for it to exit.
    pub async fn stop_async(&self) {
        // Asked for by the user or by LLMix: a recovery under way must not restart the model.
        self.recovering.store(false, Ordering::SeqCst);
        *self.incident.lock().unwrap() = None;
        self.halt(None).await;
    }

    /// The current run while it is serving (see [watchdog]).
    pub fn running(&self) -> Option<(u64, u16)> {
        let i = self.inner.lock().unwrap();
        if i.state == State::Running { i.port.map(|p| (i.generation, p)) } else { None }
    }

    /// Stop the frozen run `generation`. True when the caller must start the model again;
    /// until then, requests wait as if it were loading.
    pub async fn stop_frozen(&self, generation: u64) -> bool {
        if self.running().is_none_or(|(g, _)| g != generation) {
            return false;
        }
        self.recovering.store(true, Ordering::SeqCst);
        self.halt(Some(generation)).await;
        let t0 = Instant::now();
        while self.status().state == State::Stopping && t0.elapsed() < FROZEN_STOP_TIMEOUT {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        match self.status().state {
            State::Stopped => self.recovering.load(Ordering::SeqCst),
            State::Stopping => {
                self.fail("Le moteur figé ne s'arrête pas : redémarrez le PC.");
                false
            }
            _ => {
                self.recovering.store(false, Ordering::SeqCst);
                false
            }
        }
    }

    /// Give up a recovery, with the reason shown to the user.
    pub fn fail(&self, reason: &str) {
        self.recovering.store(false, Ordering::SeqCst);
        self.note(reason);
        {
            let mut i = self.inner.lock().unwrap();
            i.state = State::Crashed;
            i.error = Some(reason.to_string());
        }
        self.emit_status();
    }

    pub fn set_incident(&self, text: String) {
        *self.incident.lock().unwrap() = Some(text);
        self.emit_status();
    }

    /// Terminate the process (only if it is run `only`, when given) and wait for its exit.
    async fn halt(&self, only: Option<u64>) {
        let kill = {
            let mut i = self.inner.lock().unwrap();
            if !matches!(i.state, State::Starting | State::Running) || only.is_some_and(|g| g != i.generation) {
                return;
            }
            i.state = State::Stopping;
            i.kill.take()
        };
        self.emit_status();
        if let Some(k) = kill {
            let _ = k.send(());
        }
        let t0 = Instant::now();
        while self.inner.lock().unwrap().state == State::Stopping && t0.elapsed() < STOP_TIMEOUT {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Forget a crash (state back to Stopped), e.g. after a benchmark that failed on purpose-built profiles.
    pub fn clear_crash(&self) {
        {
            let mut i = self.inner.lock().unwrap();
            if i.state != State::Crashed {
                return;
            }
            i.state = State::Stopped;
            i.error = None;
        }
        self.emit_status();
    }

    /// Memory usage of the running server.
    pub fn stats(&self) -> ServerStats {
        let (pid, baseline) = {
            let i = self.inner.lock().unwrap();
            (i.pid, i.vram_baseline_mb)
        };
        let gpu = crate::hw::gpu_usage();
        let main = gpu.iter().max_by_key(|g| g.vram_total_mb);
        ServerStats {
            ram_mb: pid.and_then(crate::hw::process_ram_mb),
            vram_process_mb: pid.and_then(crate::hw::process_vram_mb),
            vram_used_mb: main.map(|g| g.vram_used_mb),
            vram_total_mb: main.map(|g| g.vram_total_mb),
            vram_delta_mb: pid.and(baseline).zip(main).map(|(b, g)| g.vram_used_mb.saturating_sub(b)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_cause_is_the_first_line_of_the_last_error_burst() {
        let l = |t: &str| LogLine { ts: 0, text: t.into() };
        let lines = vec![
            l("0.00.100.000 I srv  load_model: loading model"),
            l("0.00.258.182 W llama_init_from_model: failed to initialize the context: MoE cache requires a MoE model"),
            l("0.00.258.185 E cmn  common_init_: failed to create context with model 'x.gguf'"),
            l("0.00.258.190 E srv  load_model: failed to load model, 'x.gguf'"),
            l("[LLMix] llama-server arrêté (code 1)"),
        ];
        assert_eq!(
            last_error_line(&lines).as_deref(),
            Some("llama_init_from_model: failed to initialize the context: MoE cache requires a MoE model")
        );
        assert_eq!(last_error_line(&lines[..1]), None);
    }

    #[test]
    fn small_context_is_flagged_only_when_the_gpu_was_busy() {
        let w = low_context_warning(Some(4096), Some(1_048_576), Some(6649)).unwrap();
        assert!(w.contains("4096") && w.contains("6.5 Go"), "{w}");
        assert_eq!(low_context_warning(Some(131_072), Some(1_048_576), Some(6649)), None);
        assert_eq!(low_context_warning(Some(4096), Some(1_048_576), Some(700)), None, "GPU simply too small");
        assert_eq!(low_context_warning(Some(8192), Some(8192), Some(6649)), None, "model's own maximum");
        assert_eq!(low_context_warning(Some(4096), None, Some(6649)), None, "chosen in a profile");
    }

    #[tokio::test]
    async fn requests_wait_during_a_recovery_and_a_user_stop_cancels_it() {
        let m = ServerManager::new(|_| {});
        let run = |state| {
            let mut i = m.inner.lock().unwrap();
            i.generation = 4;
            i.state = state;
            i.port = Some(1);
        };
        run(State::Running);
        assert!(!m.stop_frozen(3).await, "an older run");
        assert_eq!(m.status().state, State::Running);

        // No process here: play the part of its monitor.
        let exit = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(matches!(m.upstream(), Upstream::Loading { .. }));
            run(State::Stopped);
        };
        let (again, ()) = tokio::join!(m.stop_frozen(4), exit);
        assert!(again);
        assert!(matches!(m.upstream(), Upstream::Loading { .. }), "held until the new start");
        m.stop_async().await;
        assert_eq!(m.upstream(), Upstream::Down);

        run(State::Running);
        let user_stop = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            m.stop_async().await;
            run(State::Stopped);
        };
        let (again, ()) = tokio::join!(m.stop_frozen(4), user_stop);
        assert!(!again, "the user stopped the model meanwhile");
    }

    #[test]
    fn model_alias_strips_extension_and_split_suffix() {
        assert_eq!(model_alias(r"E:\m\Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf"), "Qwen4-35B-A3B-UD-Q4_K_M");
        assert_eq!(model_alias("/m/SmolLM2-135M-Instruct-Q4_K_M.gguf"), "SmolLM2-135M-Instruct-Q4_K_M");
        assert_eq!(model_alias("x-of-y.gguf"), "x-of-y");
    }

    #[test]
    fn free_port_is_loopback_and_nonzero() {
        assert!(free_port().unwrap() > 0);
    }

    /// Start the real llama-server with a small model, wait for Running, then stop.
    /// `$env:LLMIX_SERVER_EXE=...; $env:LLMIX_TEST_MODEL=...; cargo test --lib real_server -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn real_server_lifecycle() {
        let exe = std::env::var("LLMIX_SERVER_EXE").expect("LLMIX_SERVER_EXE");
        let model = std::env::var("LLMIX_TEST_MODEL").expect("LLMIX_TEST_MODEL");
        let events = Arc::new(Mutex::new(Vec::<State>::new()));
        let ev = Arc::clone(&events);
        let m = ServerManager::new(move |e| {
            if let Event::Status(s) = e {
                let mut v = ev.lock().unwrap();
                if v.last() != Some(&s.state) {
                    v.push(s.state);
                }
            }
        });
        let args = crate::profiles::builtin("custom").unwrap().params.to_args(&model, 8);
        m.start(Launch { exe: exe.into(), args, profile: "test".into(), model: model.clone(), auto_ctx_max: None }).unwrap();

        let t0 = Instant::now();
        while m.status().state == State::Starting && t0.elapsed() < Duration::from_secs(120) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let st = m.status();
        assert_eq!(st.state, State::Running, "logs: {:#?}", m.logs().iter().rev().take(20).collect::<Vec<_>>());
        println!("loaded in {:.1}s on port {:?}, pid {:?}", st.load_s.unwrap(), st.port, st.pid);

        // one completion to get timings
        let Upstream::Ready { port, .. } = m.upstream() else { panic!("not ready") };
        let body = serde_json::json!({"prompt": "Once upon a time", "n_predict": 32});
        let r: serde_json::Value = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/completion"))
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        println!("completion: {:?}", r["content"]);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let speed = m.status().speed;
        println!("speed: {speed:?}");
        println!("stats: {:?}", m.stats());
        assert!(speed.gen_tps.is_some(), "timing lines not parsed");

        m.stop_async().await;
        assert_eq!(m.status().state, State::Stopped);
        println!("states: {:?}", events.lock().unwrap());
        // llama-server must not listen anymore
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    }
}
