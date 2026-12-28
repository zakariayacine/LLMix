//! Built-in benchmark: load each selected profile in turn, run the same fixed
//! workload against llama-server directly (not through the gateway), and keep the
//! results in SQLite so profiles can be compared.
//!
//! Per profile: load time, a short warm-up, then `runs` completions of exactly
//! `prompt_tokens` prompt tokens (prompt cache disabled) and `gen_tokens` generated
//! tokens (EOS ignored). Speeds are medians; RAM/VRAM are peaks sampled every 500 ms.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::EngineManager;
use crate::keys::KeyStore;
use crate::process::{ServerManager, State};
use crate::settings::SettingsStore;

/// Text tokenized then cut to the requested prompt length (repeated as needed).
const PROMPT_TEXT: &str = "The history of computing is a story of abstraction layered upon abstraction. \
Early machines were programmed by rewiring panels; then came stored programs, assemblers, compilers, \
operating systems, networks and finally the web. Each layer hid the details of the one below it, letting \
people build larger systems with less effort. Summarise the main turning points of this history, explain \
why each one mattered, and describe what the next layer of abstraction might look like. ";

#[derive(Debug, Clone, Deserialize)]
pub struct BenchRequest {
    pub profiles: Vec<String>,
    pub runs: u32,
    pub prompt_tokens: u32,
    pub gen_tokens: u32,
}

impl BenchRequest {
    pub fn check(&self) -> Result<(), String> {
        if self.profiles.is_empty() {
            return Err("Choisissez au moins un profil.".into());
        }
        if !(1..=10).contains(&self.runs) {
            return Err("Nombre de passes : 1 à 10.".into());
        }
        if !(16..=32768).contains(&self.prompt_tokens) {
            return Err("Taille du prompt : 16 à 32768 tokens.".into());
        }
        if !(8..=4096).contains(&self.gen_tokens) {
            return Err("Tokens générés : 8 à 4096.".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BenchResult {
    pub id: i64,
    pub ts: i64,
    pub profile_id: String,
    pub profile_name: String,
    pub model: String,
    pub args: String,
    pub runs: u32,
    pub prompt_tokens: Option<u32>,
    pub gen_tokens: Option<u32>,
    pub load_s: Option<f64>,
    /// Prompt processing speed (tokens/s), median.
    pub prompt_tps: Option<f64>,
    /// Generation speed (tokens/s), median, min and max over the runs.
    pub gen_tps: Option<f64>,
    pub gen_tps_min: Option<f64>,
    pub gen_tps_max: Option<f64>,
    /// Time to first token (prompt processing time), median.
    pub ttft_ms: Option<f64>,
    pub ram_peak_mb: Option<u64>,
    pub vram_peak_mb: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct BenchProgress {
    pub running: bool,
    /// Index of the profile being measured (0-based) and total.
    pub profile_index: usize,
    pub profile_count: usize,
    pub profile_name: Option<String>,
    /// "loading" | "warmup" | "run" | "restoring" | "done" | "cancelled" | "error"
    pub phase: String,
    pub run: u32,
    pub runs: u32,
    pub message: Option<String>,
}

/// One timed completion.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RunTimings {
    prompt_n: u32,
    prompt_tps: f64,
    prompt_ms: f64,
    gen_n: u32,
    gen_tps: f64,
}

fn parse_timings(v: &Value) -> Option<RunTimings> {
    let t = v.get("timings")?;
    let f = |k: &str| t.get(k).and_then(Value::as_f64);
    Some(RunTimings {
        prompt_n: f("prompt_n")? as u32,
        prompt_tps: f("prompt_per_second")?,
        prompt_ms: f("prompt_ms")?,
        gen_n: f("predicted_n")? as u32,
        gen_tps: f("predicted_per_second")?,
    })
}

fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 })
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Repeat `tokens` until exactly `n` long (the tokenized text is short).
fn fit_tokens(tokens: &[i64], n: usize) -> Vec<i64> {
    tokens.iter().copied().cycle().take(if tokens.is_empty() { 0 } else { n }).collect()
}

pub struct BenchManager {
    running: AtomicBool,
    cancel: AtomicBool,
    progress: Mutex<BenchProgress>,
    http: reqwest::Client,
}

pub struct Deps {
    pub server: Arc<ServerManager>,
    pub settings: Arc<SettingsStore>,
    pub engine: Arc<EngineManager>,
    pub store: Arc<KeyStore>,
    pub emit: Arc<dyn Fn(&BenchProgress) + Send + Sync>,
}

/// Clears the running flag however the run ends.
struct RunningGuard<'a>(&'a AtomicBool);
impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl BenchManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            progress: Mutex::new(BenchProgress { phase: "done".into(), ..Default::default() }),
            http: reqwest::Client::builder().no_proxy().build().expect("http client"),
        })
    }

    pub fn progress(&self) -> BenchProgress {
        self.progress.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn set(&self, deps: &Deps, f: impl FnOnce(&mut BenchProgress)) {
        let p = {
            let mut p = self.progress.lock().unwrap();
            f(&mut p);
            p.clone()
        };
        (deps.emit)(&p);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Start a benchmark in the background. Refused while one is running.
    pub fn start(self: &Arc<Self>, req: BenchRequest, deps: Deps) -> Result<(), String> {
        req.check()?;
        if self.running.swap(true, Ordering::SeqCst) {
            return Err("Un benchmark est déjà en cours.".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let _guard = RunningGuard(&me.running);
            me.run(req, deps).await;
        });
        Ok(())
    }

    async fn run(&self, req: BenchRequest, deps: Deps) {
        // Remember whether a model was serving, to bring it back afterwards.
        let was_live = matches!(deps.server.status().state, State::Running | State::Starting);
        let count = req.profiles.len();
        self.set(&deps, |p| {
            *p = BenchProgress {
                running: true,
                profile_count: count,
                runs: req.runs,
                phase: "loading".into(),
                ..Default::default()
            }
        });

        let mut failed = 0;
        for (i, id) in req.profiles.iter().enumerate() {
            if self.cancelled() {
                break;
            }
            let result = self.bench_profile(&req, &deps, i, id).await;
            if result.error.is_some() {
                failed += 1;
            }
            // A cancelled profile is not worth keeping.
            if !(self.cancelled() && result.gen_tps.is_none())
                && let Err(e) = save(&deps.store, &result)
            {
                eprintln!("LLMix: bench result not saved: {e}");
            }
        }

        deps.server.stop_async().await;
        // Failures are in the results table; don't leave the server panel in error.
        deps.server.clear_crash();
        if was_live {
            self.set(&deps, |p| {
                p.phase = "restoring".into();
                p.message = Some("Relance du modèle actif…".into());
            });
            match crate::commands::server::resolve(&deps.settings, &deps.engine).await {
                Ok(r) => {
                    let _ = crate::commands::server::start_resolved(&deps.server, r);
                }
                Err(e) => eprintln!("LLMix: could not restore the model after the benchmark: {e}"),
            }
        }
        let cancelled = self.cancelled();
        self.set(&deps, |p| {
            p.running = false;
            p.phase = if cancelled { "cancelled" } else if failed > 0 { "error" } else { "done" }.into();
            p.message = match (cancelled, failed) {
                (true, _) => Some("Benchmark annulé.".into()),
                (false, 0) => None,
                (false, n) => Some(format!("{n} profil(s) en échec : voir le tableau.")),
            };
        });
    }

    async fn bench_profile(&self, req: &BenchRequest, deps: &Deps, index: usize, id: &str) -> BenchResult {
        let mut r = BenchResult {
            id: 0,
            ts: crate::keys::now_ms(),
            profile_id: id.to_string(),
            profile_name: id.to_string(),
            model: String::new(),
            args: String::new(),
            runs: req.runs,
            prompt_tokens: None,
            gen_tokens: None,
            load_s: None,
            prompt_tps: None,
            gen_tps: None,
            gen_tps_min: None,
            gen_tps_max: None,
            ttft_ms: None,
            ram_peak_mb: None,
            vram_peak_mb: None,
            error: None,
        };
        if let Err(e) = self.measure(req, deps, index, id, &mut r).await {
            r.error = Some(if self.cancelled() { "Annulé.".into() } else { e });
        }
        r
    }

    async fn measure(
        &self,
        req: &BenchRequest,
        deps: &Deps,
        index: usize,
        id: &str,
        r: &mut BenchResult,
    ) -> Result<(), String> {
        // Stop first: the automatic settings are sized from the VRAM free now.
        deps.server.stop_async().await;
        let launch = crate::commands::server::resolve_profile(&deps.settings, &deps.engine, Some(id)).await?.launch;
        r.profile_name = launch.profile.clone();
        r.model = crate::process::model_alias(&launch.model);
        r.args = launch.args.join(" ");
        self.set(deps, |p| {
            p.profile_index = index;
            p.profile_name = Some(launch.profile.clone());
            p.phase = "loading".into();
            p.run = 0;
            p.message = None;
        });

        deps.server.start(launch)?;

        // Peak RAM/VRAM sampler, from the start of loading to the end of the runs.
        let peaks = Arc::new(Mutex::new((None::<u64>, None::<u64>)));
        let sampling = Arc::new(AtomicBool::new(true));
        let sampler = {
            let (server, peaks, sampling) = (Arc::clone(&deps.server), Arc::clone(&peaks), Arc::clone(&sampling));
            tauri::async_runtime::spawn(async move {
                while sampling.load(Ordering::SeqCst) {
                    let s = { let srv = Arc::clone(&server); tokio::task::spawn_blocking(move || srv.stats()).await };
                    if let Ok(s) = s {
                        let mut p = peaks.lock().unwrap();
                        let vram = s.vram_process_mb.or(s.vram_delta_mb);
                        p.0 = p.0.max(s.ram_mb);
                        p.1 = p.1.max(vram);
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            })
        };
        let out = self.timed_runs(req, deps, r).await;
        sampling.store(false, Ordering::SeqCst);
        let _ = sampler.await;
        let (ram, vram) = *peaks.lock().unwrap();
        r.ram_peak_mb = ram;
        r.vram_peak_mb = vram;
        out
    }

    async fn timed_runs(&self, req: &BenchRequest, deps: &Deps, r: &mut BenchResult) -> Result<(), String> {
        // Wait for the model (the server manager enforces its own load timeout).
        let t0 = Instant::now();
        let port = loop {
            if self.cancelled() {
                return Err("Annulé.".into());
            }
            let st = deps.server.status();
            match (st.state, st.port) {
                (State::Running, Some(port)) => {
                    r.load_s = Some(round1(st.load_s.unwrap_or_else(|| t0.elapsed().as_secs_f64())));
                    break port;
                }
                (State::Crashed | State::Stopped, _) => {
                    return Err(st.error.unwrap_or_else(|| "llama-server s'est arrêté pendant le chargement.".into()));
                }
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        };
        let base = format!("http://127.0.0.1:{port}");

        // Exact prompt length: tokenize a fixed text, repeat it, send token ids.
        let tok: Value = self.post(&format!("{base}/tokenize"), &json!({ "content": PROMPT_TEXT })).await?;
        let ids: Vec<i64> = tok["tokens"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
        if ids.is_empty() {
            return Err("tokenisation du prompt impossible".into());
        }
        let prompt = fit_tokens(&ids, req.prompt_tokens as usize);

        self.set(deps, |p| p.phase = "warmup".into());
        self.complete(&base, &prompt[..prompt.len().min(32)], 8).await?;

        let mut runs = Vec::new();
        for n in 1..=req.runs {
            if self.cancelled() {
                return Err("Annulé.".into());
            }
            self.set(deps, |p| {
                p.phase = "run".into();
                p.run = n;
            });
            runs.push(self.complete(&base, &prompt, req.gen_tokens).await?);
        }

        let speeds: Vec<f64> = runs.iter().map(|t| t.gen_tps).collect();
        r.prompt_tokens = runs.first().map(|t| t.prompt_n);
        r.gen_tokens = runs.first().map(|t| t.gen_n);
        r.prompt_tps = median(&runs.iter().map(|t| t.prompt_tps).collect::<Vec<_>>()).map(round1);
        r.ttft_ms = median(&runs.iter().map(|t| t.prompt_ms).collect::<Vec<_>>()).map(f64::round);
        r.gen_tps = median(&speeds).map(round1);
        r.gen_tps_min = speeds.iter().copied().reduce(f64::min).map(round1);
        r.gen_tps_max = speeds.iter().copied().reduce(f64::max).map(round1);
        Ok(())
    }

    async fn complete(&self, base: &str, prompt: &[i64], n_predict: u32) -> Result<RunTimings, String> {
        let body = json!({
            "prompt": prompt,
            "n_predict": n_predict,
            "ignore_eos": true,
            "cache_prompt": false,
            "temperature": 0,
            "seed": 42,
            "stream": false,
        });
        let v = self.post(&format!("{base}/completion"), &body).await?;
        parse_timings(&v).ok_or_else(|| "réponse de llama-server sans mesures (timings)".into())
    }

    async fn post(&self, url: &str, body: &Value) -> Result<Value, String> {
        let resp = self
            .http
            .post(url)
            .json(body)
            .timeout(Duration::from_secs(1800))
            .send()
            .await
            .map_err(|e| format!("llama-server injoignable : {e}"))?;
        let status = resp.status();
        let v: Value = resp.json().await.map_err(|e| format!("réponse illisible : {e}"))?;
        if !status.is_success() {
            let msg = v["error"]["message"].as_str().unwrap_or("erreur").to_string();
            return Err(format!("llama-server {status} : {msg}"));
        }
        Ok(v)
    }
}

// ---------- storage ----------

fn save(store: &KeyStore, r: &BenchResult) -> rusqlite::Result<i64> {
    let db = store.db();
    db.execute(
        "INSERT INTO bench (ts, profile_id, profile_name, model, args, runs, prompt_tokens, gen_tokens, load_s,
            prompt_tps, gen_tps, gen_tps_min, gen_tps_max, ttft_ms, ram_peak_mb, vram_peak_mb, error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            r.ts,
            r.profile_id,
            r.profile_name,
            r.model,
            r.args,
            r.runs,
            r.prompt_tokens,
            r.gen_tokens,
            r.load_s,
            r.prompt_tps,
            r.gen_tps,
            r.gen_tps_min,
            r.gen_tps_max,
            r.ttft_ms,
            r.ram_peak_mb.map(|v| v as i64),
            r.vram_peak_mb.map(|v| v as i64),
            r.error,
        ],
    )?;
    Ok(db.last_insert_rowid())
}

pub fn list(store: &KeyStore, limit: u32) -> rusqlite::Result<Vec<BenchResult>> {
    let db = store.db();
    let mut stmt = db.prepare(
        "SELECT id, ts, profile_id, profile_name, model, args, runs, prompt_tokens, gen_tokens, load_s, prompt_tps,
                gen_tps, gen_tps_min, gen_tps_max, ttft_ms, ram_peak_mb, vram_peak_mb, error
         FROM bench ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |row| {
        Ok(BenchResult {
            id: row.get(0)?,
            ts: row.get(1)?,
            profile_id: row.get(2)?,
            profile_name: row.get(3)?,
            model: row.get(4)?,
            args: row.get(5)?,
            runs: row.get(6)?,
            prompt_tokens: row.get(7)?,
            gen_tokens: row.get(8)?,
            load_s: row.get(9)?,
            prompt_tps: row.get(10)?,
            gen_tps: row.get(11)?,
            gen_tps_min: row.get(12)?,
            gen_tps_max: row.get(13)?,
            ttft_ms: row.get(14)?,
            ram_peak_mb: row.get::<_, Option<i64>>(15)?.map(|v| v as u64),
            vram_peak_mb: row.get::<_, Option<i64>>(16)?.map(|v| v as u64),
            error: row.get(17)?,
        })
    })?;
    rows.collect()
}

pub fn delete(store: &KeyStore, id: Option<i64>) -> rusqlite::Result<()> {
    let db = store.db();
    match id {
        Some(id) => db.execute("DELETE FROM bench WHERE id = ?1", [id])?,
        None => db.execute("DELETE FROM bench", [])?,
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_odd_even_empty() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn prompt_is_fitted_to_exact_length() {
        assert_eq!(fit_tokens(&[1, 2, 3], 7), vec![1, 2, 3, 1, 2, 3, 1]);
        assert_eq!(fit_tokens(&[1, 2, 3], 2), vec![1, 2]);
        assert!(fit_tokens(&[], 5).is_empty());
    }

    #[test]
    fn timings_are_parsed_from_llama_server_response() {
        let v = json!({"content": "…", "timings": {
            "prompt_n": 512, "prompt_ms": 120.5, "prompt_per_second": 4249.0,
            "predicted_n": 128, "predicted_ms": 4000.0, "predicted_per_second": 32.0
        }});
        let t = parse_timings(&v).unwrap();
        assert_eq!((t.prompt_n, t.gen_n), (512, 128));
        assert_eq!(t.gen_tps, 32.0);
        assert!(parse_timings(&json!({"content": "x"})).is_none());
    }

    #[test]
    fn request_limits() {
        let ok = BenchRequest { profiles: vec!["8gb".into()], runs: 3, prompt_tokens: 512, gen_tokens: 128 };
        assert!(ok.check().is_ok());
        assert!(BenchRequest { profiles: vec![], ..ok.clone() }.check().is_err());
        assert!(BenchRequest { runs: 0, ..ok.clone() }.check().is_err());
        assert!(BenchRequest { gen_tokens: 1, ..ok.clone() }.check().is_err());
    }

    #[test]
    fn results_are_stored_and_listed_newest_first() {
        let store = KeyStore::in_memory();
        let mut r = BenchResult {
            id: 0,
            ts: 1,
            profile_id: "8gb".into(),
            profile_name: "8 Go VRAM".into(),
            model: "m".into(),
            args: "-c 16384".into(),
            runs: 3,
            prompt_tokens: Some(512),
            gen_tokens: Some(128),
            load_s: Some(12.3),
            prompt_tps: Some(400.0),
            gen_tps: Some(30.5),
            gen_tps_min: Some(29.0),
            gen_tps_max: Some(31.0),
            ttft_ms: Some(1280.0),
            ram_peak_mb: Some(20000),
            vram_peak_mb: Some(7000),
            error: None,
        };
        let a = save(&store, &r).unwrap();
        r.profile_id = "4gb".into();
        r.error = Some("boom".into());
        let b = save(&store, &r).unwrap();
        let l = list(&store, 10).unwrap();
        assert_eq!(l.iter().map(|x| x.id).collect::<Vec<_>>(), vec![b, a]);
        assert_eq!(l[1].gen_tps, Some(30.5));
        assert_eq!(l[0].error.as_deref(), Some("boom"));
        delete(&store, Some(b)).unwrap();
        assert_eq!(list(&store, 10).unwrap().len(), 1);
        delete(&store, None).unwrap();
        assert!(list(&store, 10).unwrap().is_empty());
    }
}
