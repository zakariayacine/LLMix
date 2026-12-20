//! Model download from Hugging Face: every part of one quantization, resumable
//! (`.part` files continued with HTTP Range), SHA-256 checked against the LFS id,
//! with disk-space check, progress events and cancellation. One download at a time.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{file_url, valid_path, valid_repo, RemoteFile};

/// Kept free on the destination drive after the download.
const DISK_MARGIN: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize)]
pub struct DlStatus {
    pub repo: Option<String>,
    pub quant: Option<String>,
    /// "downloading" | "verifying" | "done" | "error" | "cancelled"
    pub stage: String,
    pub file: Option<String>,
    pub file_index: usize,
    pub file_count: usize,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub bytes_per_s: u64,
    pub running: bool,
    pub error: Option<String>,
    /// First file of the model once everything is downloaded and verified.
    pub model_path: Option<String>,
}

#[derive(Default)]
pub struct Downloads {
    status: Mutex<DlStatus>,
    cancel: AtomicBool,
}

pub struct Job {
    pub repo: String,
    pub quant: String,
    pub files: Vec<RemoteFile>,
    /// Destination folder (created if needed).
    pub dest: PathBuf,
}

/// Local file name of a repo file: its last path segment.
fn local_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

async fn hash_existing(path: &Path, hasher: &mut Sha256, cancel: &AtomicBool) -> std::io::Result<u64> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    let mut n_total = 0;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("annulé"));
        }
        let n = f.read(&mut buf).await?;
        if n == 0 {
            return Ok(n_total);
        }
        hasher.update(&buf[..n]);
        n_total += n as u64;
    }
}

impl Downloads {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn status(&self) -> DlStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn set(&self, f: impl FnOnce(&mut DlStatus)) -> DlStatus {
        let mut s = self.status.lock().unwrap();
        f(&mut s);
        s.clone()
    }

    /// Check the job, then run it in the background. `emit` gets progress (≤ 4/s);
    /// `done` gets the first file's path once all parts are verified.
    pub fn start(
        self: &Arc<Self>,
        http: reqwest::Client,
        job: Job,
        free_bytes: Option<u64>,
        emit: impl Fn(DlStatus) + Send + Sync + 'static,
        done: impl FnOnce(String) + Send + 'static,
    ) -> Result<DlStatus, String> {
        if self.status().running {
            return Err("Un téléchargement est déjà en cours.".into());
        }
        if !valid_repo(&job.repo) || job.files.is_empty() || !job.files.iter().all(|f| valid_path(&f.path)) {
            return Err("Fichiers invalides.".into());
        }
        let total: u64 = job.files.iter().map(|f| f.size).sum();
        // Space still needed: what is not already on disk.
        let have: u64 = job
            .files
            .iter()
            .map(|f| {
                let p = job.dest.join(local_name(&f.path));
                let part = p.with_extension("gguf.part");
                std::fs::metadata(&p).or_else(|_| std::fs::metadata(&part)).map(|m| m.len().min(f.size)).unwrap_or(0)
            })
            .sum();
        if let Some(free) = free_bytes
            && total.saturating_sub(have) + DISK_MARGIN > free
        {
            return Err(format!(
                "Espace disque insuffisant : {:.1} Go nécessaires, {:.1} Go libres.",
                (total - have) as f64 / 1e9,
                free as f64 / 1e9
            ));
        }
        self.cancel.store(false, Ordering::SeqCst);
        let st = self.set(|s| {
            *s = DlStatus {
                repo: Some(job.repo.clone()),
                quant: Some(job.quant.clone()),
                stage: "downloading".into(),
                file_count: job.files.len(),
                total_bytes: total,
                running: true,
                ..Default::default()
            }
        });
        let me = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let result = me.run(&http, &job, &emit).await;
            let cancelled = me.cancel.load(Ordering::SeqCst);
            let st = me.set(|s| {
                s.running = false;
                s.bytes_per_s = 0;
                match &result {
                    Ok(p) => {
                        s.stage = "done".into();
                        s.model_path = Some(p.clone());
                    }
                    Err(_) if cancelled => s.stage = "cancelled".into(),
                    Err(e) => {
                        s.stage = "error".into();
                        s.error = Some(e.clone());
                    }
                }
            });
            emit(st);
            if let Ok(p) = result {
                done(p);
            }
        });
        Ok(st)
    }

    async fn run(&self, http: &reqwest::Client, job: &Job, emit: &impl Fn(DlStatus)) -> Result<String, String> {
        tokio::fs::create_dir_all(&job.dest).await.map_err(|e| format!("{} : {e}", job.dest.display()))?;
        let mut base_done = 0u64;
        for (i, f) in job.files.iter().enumerate() {
            let name = local_name(&f.path);
            let target = job.dest.join(name);
            self.set(|s| {
                s.file = Some(name.into());
                s.file_index = i;
                s.done_bytes = base_done;
            });
            // Already downloaded and verified (renamed only after the check).
            if std::fs::metadata(&target).is_ok_and(|m| m.len() == f.size) {
                base_done += f.size;
                continue;
            }
            self.fetch(http, &job.repo, f, &target, base_done, emit).await?;
            base_done += f.size;
        }
        Ok(job.dest.join(local_name(&job.files[0].path)).display().to_string())
    }

    async fn fetch(
        &self,
        http: &reqwest::Client,
        repo: &str,
        f: &RemoteFile,
        target: &Path,
        base_done: u64,
        emit: &impl Fn(DlStatus),
    ) -> Result<(), String> {
        let part = target.with_extension("gguf.part");
        let mut hasher = Sha256::new();
        let mut have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        if have > f.size {
            let _ = tokio::fs::remove_file(&part).await;
            have = 0;
        }
        if have > 0 {
            // The hash covers the whole file: read back what is already there.
            emit(self.set(|s| s.stage = "verifying".into()));
            have = hash_existing(&part, &mut hasher, &self.cancel).await.map_err(|e| e.to_string())?;
            emit(self.set(|s| s.stage = "downloading".into()));
        }

        if have < f.size {
            let mut req = http.get(file_url(repo, &f.path));
            if have > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
            }
            let resp = req.send().await.map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?;
            let mut file = if have > 0 && resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
                tokio::fs::OpenOptions::new().append(true).open(&part).await
            } else {
                // Range not honoured: start over.
                hasher = Sha256::new();
                have = 0;
                tokio::fs::File::create(&part).await
            }
            .map_err(|e| format!("{} : {e}", part.display()))?;

            let mut stream = resp.bytes_stream();
            let (mut last, mut window_start, mut window_bytes) = (Instant::now(), Instant::now(), 0u64);
            while let Some(chunk) = stream.next().await {
                if self.cancel.load(Ordering::SeqCst) {
                    let _ = file.flush().await;
                    return Err("Téléchargement annulé.".into());
                }
                let chunk = chunk.map_err(|e| format!("Connexion interrompue : {e}"))?;
                hasher.update(&chunk);
                file.write_all(&chunk).await.map_err(|e| format!("Écriture impossible : {e}"))?;
                have += chunk.len() as u64;
                window_bytes += chunk.len() as u64;
                if last.elapsed() >= Duration::from_millis(250) {
                    last = Instant::now();
                    let secs = window_start.elapsed().as_secs_f64();
                    let st = self.set(|s| {
                        s.done_bytes = base_done + have;
                        if secs >= 1.0 {
                            s.bytes_per_s = (window_bytes as f64 / secs) as u64;
                        }
                    });
                    if secs >= 3.0 {
                        window_start = Instant::now();
                        window_bytes = 0;
                    }
                    emit(st);
                }
            }
            file.flush().await.map_err(|e| e.to_string())?;
        }

        if have != f.size {
            return Err(format!("{} : taille {have} au lieu de {}.", local_name(&f.path), f.size));
        }
        emit(self.set(|s| {
            s.stage = "verifying".into();
            s.done_bytes = base_done + have;
        }));
        let actual = hex::encode(hasher.finalize());
        if let Some(expected) = &f.sha256
            && !expected.eq_ignore_ascii_case(&actual)
        {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(format!("{} : empreinte SHA-256 incorrecte, fichier supprimé.", local_name(&f.path)));
        }
        tokio::fs::rename(&part, target).await.map_err(|e| e.to_string())?;
        emit(self.set(|s| s.stage = "downloading".into()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_names_are_flat() {
        assert_eq!(local_name("UD-Q4_K_M/m-00001-of-00002.gguf"), "m-00001-of-00002.gguf");
        assert_eq!(local_name("m.gguf"), "m.gguf");
    }

    #[test]
    fn refuses_bad_jobs_and_missing_space() {
        let d = Downloads::new();
        let job = |path: &str| Job {
            repo: "a/b".into(),
            quant: "Q4_K_M".into(),
            files: vec![RemoteFile { path: path.into(), size: 10 * 1024 * 1024 * 1024, sha256: None }],
            dest: std::env::temp_dir().join("llmix-dl-test-none"),
        };
        let start = |j: Job, free: Option<u64>| d.start(reqwest::Client::new(), j, free, |_| {}, |_| {});
        assert!(start(job("../x.gguf"), None).is_err());
        let e = start(job("x.gguf"), Some(5 * 1024 * 1024 * 1024)).unwrap_err();
        assert!(e.contains("Espace disque insuffisant"), "{e}");
    }

    /// Real download from Hugging Face (135M model, ~100 MB). Run with --ignored.
    #[tokio::test]
    #[ignore]
    async fn real_download_with_resume() {
        let http = super::super::client();
        let repo = "bartowski/SmolLM2-135M-Instruct-GGUF";
        let quants = super::super::list_quants(&http, repo).await.unwrap();
        let q = quants.iter().find(|q| q.name == "Q4_K_M").unwrap().clone();
        let dest = std::env::temp_dir().join(format!("llmix-dl-{}", std::process::id()));
        // Simulate an interrupted download: first MiB already in the .part file.
        std::fs::create_dir_all(&dest).unwrap();
        let head = http
            .get(file_url(repo, &q.files[0].path))
            .header(reqwest::header::RANGE, "bytes=0-1048575")
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        std::fs::write(dest.join(local_name(&q.files[0].path)).with_extension("gguf.part"), &head).unwrap();

        let d = Downloads::new();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let tx = Mutex::new(Some(tx));
        d.start(http, Job { repo: repo.into(), quant: q.name, files: q.files.clone(), dest: dest.clone() }, None, |_| {}, move |p| {
            let _ = tx.lock().unwrap().take().unwrap().send(p);
        })
        .unwrap();
        let path = tokio::time::timeout(Duration::from_secs(300), rx).await.expect("timeout").expect("done");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), q.files[0].size);
        assert!(crate::models::gguf::read_file(Path::new(&path)).is_ok());
        let _ = std::fs::remove_dir_all(dest);
    }
}
