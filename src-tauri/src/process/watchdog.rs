//! Detects a frozen llama-server: alive, but making no progress on the current request
//! (seen when the GPU driver hangs). A long prompt that advances is never a stall.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use serde_json::Value;

/// No progress at all for this long: frozen. One batch takes seconds on a GPU and can
/// take minutes on a slow CPU.
pub const STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
pub const TICK: Duration = Duration::from_secs(10);

/// Work done so far by one busy slot: task, prompt tokens read, tokens written.
type Work = (i64, u64, u64);

#[derive(Debug, PartialEq)]
enum Probe {
    Busy(Vec<Work>),
    /// Idle, or a build that does not report its progress: nothing to hold against it.
    Fine,
    NoAnswer,
}

fn parse(slots: &Value) -> Probe {
    let Some(slots) = slots.as_array() else { return Probe::Fine };
    let busy = slots.iter().filter(|s| s["is_processing"] == Value::Bool(true));
    let work: Option<Vec<Work>> = busy
        .map(|s| {
            Some((
                s["id_task"].as_i64()?,
                s["n_prompt_tokens_processed"].as_u64()?,
                s["next_token"][0]["n_decoded"].as_u64()?,
            ))
        })
        .collect();
    match work {
        Some(w) if !w.is_empty() => Probe::Busy(w),
        _ => Probe::Fine,
    }
}

/// llama-server answers between two batches: a slow answer is normal, so no timeout here.
async fn probe(http: reqwest::Client, url: String) -> Probe {
    match http.get(url).send().await {
        Ok(r) if r.status().is_success() => r.json().await.map_or(Probe::Fine, |v| parse(&v)),
        Ok(_) => Probe::Fine,
        Err(_) => Probe::NoAnswer,
    }
}

/// Watch one run. True: frozen for `limit` while requests were in progress (`busy`).
/// False: the run ended (`alive`).
pub async fn watch(
    port: u16,
    limit: Duration,
    tick: Duration,
    busy: impl Fn() -> bool,
    alive: impl Fn() -> bool,
) -> bool {
    let http = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}/slots");
    let mut pending: Option<Pin<Box<dyn Future<Output = Probe> + Send>>> = None;
    let mut last = Probe::Fine;
    let mut stalled = Duration::ZERO;
    loop {
        let t = Instant::now();
        if !alive() {
            return false;
        }
        if !busy() {
            tokio::time::sleep(tick).await;
            continue;
        }
        let p = pending.get_or_insert_with(|| Box::pin(probe(http.clone(), url.clone())));
        let answer = tokio::select! {
            r = p.as_mut() => Some(r),
            _ = tokio::time::sleep(tick) => None,
        };
        let mut progress = false;
        if let Some(a) = answer {
            pending = None;
            progress = match &a {
                Probe::Fine => true,
                Probe::Busy(_) => a != last,
                Probe::NoAnswer => false,
            };
            if a != Probe::NoAnswer {
                last = a;
            }
            tokio::time::sleep(tick.saturating_sub(t.elapsed())).await;
        }
        if progress {
            stalled = Duration::ZERO;
        } else {
            // Bounded: the time the PC spent asleep does not count.
            stalled += t.elapsed().min(tick * 2);
            if stalled >= limit {
                return alive();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const T: Duration = Duration::from_millis(20);
    const LIMIT: Duration = Duration::from_millis(300);

    fn slots(processed: u64, decoded: u64) -> Value {
        json!([{ "is_processing": true, "id_task": 3, "n_prompt_tokens_processed": processed,
                 "next_token": [{ "n_decoded": decoded }] }])
    }

    /// Fake llama-server: `f(n)` is the n-th answer, None = never answers (frozen).
    async fn fake(f: impl Fn(u64) -> Option<Value> + Send + Sync + 'static) -> u16 {
        let (f, n) = (Arc::new(f), Arc::new(AtomicU64::new(0)));
        let app = Router::new().route(
            "/slots",
            get(move || {
                let answer = f(n.fetch_add(1, Ordering::SeqCst));
                async move {
                    match answer {
                        Some(v) => Json(v),
                        None => std::future::pending().await,
                    }
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        port
    }

    /// Outcome of a watch cut after 1.2 s (four times the limit).
    async fn outcome(port: u16, busy: bool) -> bool {
        let t0 = Instant::now();
        watch(port, LIMIT, T, || busy, move || t0.elapsed() < Duration::from_millis(1200)).await
    }

    #[tokio::test]
    async fn frozen_engine_is_detected() {
        let silent = fake(|n| (n < 3).then(|| slots(n, 0))).await;
        let same = fake(|_| Some(slots(2048, 0))).await;
        let (a, b) = tokio::join!(outcome(silent, true), outcome(same, true));
        assert!(a, "stops answering");
        assert!(b, "answers, but no longer advances");
    }

    #[tokio::test]
    async fn working_or_idle_engine_is_left_alone() {
        let reading = fake(|n| Some(slots(n * 2048, 0))).await;
        let writing = fake(|n| Some(slots(2048, n))).await;
        let idle = fake(|_| Some(json!([{ "is_processing": false }]))).await;
        let other_build = fake(|_| Some(json!([{ "is_processing": true }]))).await;
        let no_request = fake(|_| None).await;
        let r = tokio::join!(
            outcome(reading, true),
            outcome(writing, true),
            outcome(idle, true),
            outcome(other_build, true),
            outcome(no_request, false),
        );
        assert_eq!(r, (false, false, false, false, false));
    }

    #[test]
    fn reads_the_real_slots_format() {
        // From llama-server b13368.
        let v = json!([{"id":0,"n_ctx":131072,"is_processing":true,"id_task":7,"n_prompt_tokens":10240,
            "n_prompt_tokens_processed":8192,"next_token":[{"has_next_token":true,"n_remain":16384,"n_decoded":5}]}]);
        assert_eq!(parse(&v), Probe::Busy(vec![(7, 8192, 5)]));
        assert_eq!(parse(&json!({"error": {}})), Probe::Fine);
    }
}
