use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::flags::{parse_help, unknown_flags};
use super::github::{self, Asset, BuildChoice, Channel};
use super::EngineError;

const SERVER_EXE: &str = "llama-server.exe";
const FIT_EXE: &str = "llama-fit-params.exe";
const STATE_FILE: &str = "state.json";
const FLAGS_FILE: &str = "flags.txt";
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledBuild {
    pub tag: String,
    pub cuda: String,
    /// Directory name under the engine root.
    pub dir: String,
    /// Unix seconds.
    pub installed_at: u64,
    pub cudart_sha256: Option<String>,
    /// Files extracted from the cudart archive (relative paths), reused by later installs.
    pub cudart_files: Vec<String>,
    /// `llama-server --version` output.
    pub version: Option<String>,
    /// `llama-server --list-devices` output.
    pub devices: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    current: Option<InstalledBuild>,
    previous: Option<InstalledBuild>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub root: String,
    pub current: Option<InstalledBuild>,
    pub previous: Option<InstalledBuild>,
    /// True when the current build sees a CUDA device.
    pub cuda_ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    /// resolving | downloading | verifying | extracting | reusing | probing | done
    pub stage: &'static str,
    pub file: Option<String>,
    pub done: u64,
    pub total: u64,
}

impl Progress {
    fn stage(stage: &'static str) -> Self {
        Self { stage, file: None, done: 0, total: 0 }
    }
}

pub struct EngineManager {
    root: PathBuf,
    install_lock: tokio::sync::Mutex<()>,
    flags_cache: Mutex<Option<(String, BTreeSet<String>)>>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn dir_name(tag: &str, cuda: &str) -> Result<String, EngineError> {
    // Both parts end up in a path: accept only the expected shapes.
    let cuda_ok = !cuda.is_empty() && cuda.bytes().all(|c| c.is_ascii_digit() || c == b'.');
    if !github::is_build_tag(tag) || !cuda_ok {
        return Err(EngineError::Other(format!("nom de build inattendu : {tag} / {cuda}")));
    }
    Ok(format!("{tag}-cuda{cuda}"))
}

fn is_engine_dir(name: &str) -> bool {
    name.split_once("-cuda").is_some_and(|(tag, cuda)| {
        github::is_build_tag(tag) && !cuda.is_empty() && cuda.bytes().all(|c| c.is_ascii_digit() || c == b'.')
    })
}

fn has_cuda_device(devices: Option<&str>) -> bool {
    devices.is_some_and(|d| d.contains("CUDA"))
}

impl EngineManager {
    pub fn new(root: PathBuf) -> Self {
        Self { root, install_lock: tokio::sync::Mutex::new(()), flags_cache: Mutex::new(None) }
    }

    fn load_state(&self) -> State {
        std::fs::read(self.root.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_state(&self, s: &State) -> Result<(), EngineError> {
        std::fs::create_dir_all(&self.root)?;
        let tmp = self.root.join("state.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(s).map_err(|e| EngineError::Other(e.to_string()))?)?;
        std::fs::rename(tmp, self.root.join(STATE_FILE))?;
        Ok(())
    }

    pub fn status(&self) -> EngineStatus {
        let s = self.load_state();
        EngineStatus {
            root: self.root.display().to_string(),
            cuda_ok: has_cuda_device(s.current.as_ref().and_then(|c| c.devices.as_deref())),
            current: s.current,
            previous: s.previous,
        }
    }

    /// Path of the active `llama-server.exe`.
    #[allow(dead_code)] // used by the process manager (step 6)
    pub fn server_exe(&self) -> Result<PathBuf, EngineError> {
        let cur = self.load_state().current.ok_or(EngineError::NotInstalled)?;
        let exe = self.root.join(&cur.dir).join(SERVER_EXE);
        exe.is_file().then_some(exe).ok_or(EngineError::NotInstalled)
    }

    pub async fn check(&self, channel: Channel, cuda: Option<&str>) -> Result<BuildChoice, EngineError> {
        let http = github::client()?;
        let release = github::fetch_release(&http, channel).await?;
        github::select_build(&release, crate::hw::cuda_version(), cuda)
    }

    /// Download, verify, extract and activate a build. The previous build is kept for rollback.
    pub async fn install(
        &self,
        channel: Channel,
        cuda: Option<&str>,
        progress: impl Fn(Progress) + Send + Sync,
    ) -> Result<InstalledBuild, EngineError> {
        let _guard = self.install_lock.try_lock().map_err(|_| EngineError::Busy)?;
        progress(Progress::stage("resolving"));
        let choice = self.check(channel, cuda).await?;
        let dir = dir_name(&choice.tag, &choice.cuda)?;

        let mut state = self.load_state();
        if let Some(cur) = &state.current
            && cur.dir == dir
            && self.root.join(&dir).join(SERVER_EXE).is_file()
        {
            progress(Progress::stage("done"));
            return Ok(cur.clone());
        }

        let staging = self.root.join(format!(".staging-{dir}"));
        let result = self.install_into(&choice, &staging, &state, &progress).await;
        let mut build = match result {
            Ok(b) => b,
            Err(e) => {
                let _ = tokio::fs::remove_dir_all(&staging).await;
                return Err(e);
            }
        };

        let final_dir = self.root.join(&dir);
        if final_dir.exists() {
            tokio::fs::remove_dir_all(&final_dir).await?;
        }
        tokio::fs::rename(&staging, &final_dir).await?;
        build.dir = dir;

        state.previous = state.current.take().filter(|p| p.dir != build.dir);
        state.current = Some(build.clone());
        self.save_state(&state)?;
        self.cleanup(&state);
        *self.flags_cache.lock().unwrap() = None;
        progress(Progress::stage("done"));
        Ok(build)
    }

    async fn install_into(
        &self,
        choice: &BuildChoice,
        staging: &Path,
        state: &State,
        progress: &(impl Fn(Progress) + Send + Sync),
    ) -> Result<InstalledBuild, EngineError> {
        if staging.exists() {
            tokio::fs::remove_dir_all(staging).await?;
        }
        tokio::fs::create_dir_all(staging).await?;
        let http = github::client()?;

        // 1. llama.cpp binaries
        let zip = download(&http, &choice.llama, staging, progress).await?;
        extract(&zip, staging, progress).await?;
        tokio::fs::remove_file(&zip).await?;

        // 2. CUDA runtime: reuse the DLLs of an installed build with the same archive digest.
        let rt_sha = choice.cudart.sha256().map(str::to_string);
        let reusable = [&state.current, &state.previous].into_iter().flatten().find(|b| {
            rt_sha.is_some()
                && b.cudart_sha256 == rt_sha
                && !b.cudart_files.is_empty()
                && b.cudart_files.iter().all(|f| self.root.join(&b.dir).join(f).is_file())
        });
        let cudart_files = if let Some(src) = reusable {
            progress(Progress { file: Some(choice.cudart.name.clone()), ..Progress::stage("reusing") });
            for f in &src.cudart_files {
                let to = staging.join(f);
                if let Some(parent) = to.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                tokio::fs::copy(self.root.join(&src.dir).join(f), to).await?;
            }
            src.cudart_files.clone()
        } else {
            let zip = download(&http, &choice.cudart, staging, progress).await?;
            let files = extract(&zip, staging, progress).await?;
            tokio::fs::remove_file(&zip).await?;
            files
        };

        // 3. Sanity check: the exe starts and lists devices.
        let exe = staging.join(SERVER_EXE);
        if !exe.is_file() {
            return Err(EngineError::Other(format!("{SERVER_EXE} absent de l'archive {}", choice.llama.name)));
        }
        progress(Progress::stage("probing"));
        let version = run_capture(&exe, &["--version"]).await?;
        let devices = run_capture(&exe, &["--list-devices"]).await.ok();

        Ok(InstalledBuild {
            tag: choice.tag.clone(),
            cuda: choice.cuda.clone(),
            dir: String::new(),
            installed_at: now(),
            cudart_sha256: rt_sha,
            cudart_files,
            version: Some(version),
            devices,
        })
    }

    /// Swap current and previous builds.
    pub fn rollback(&self) -> Result<InstalledBuild, EngineError> {
        let mut s = self.load_state();
        let prev = s.previous.take().ok_or_else(|| EngineError::Other("aucune version précédente".into()))?;
        if !self.root.join(&prev.dir).join(SERVER_EXE).is_file() {
            return Err(EngineError::Other(format!("version précédente introuvable : {}", prev.dir)));
        }
        s.previous = s.current.take();
        s.current = Some(prev.clone());
        self.save_state(&s)?;
        *self.flags_cache.lock().unwrap() = None;
        Ok(prev)
    }

    /// Remove engine directories that are neither current nor previous.
    fn cleanup(&self, s: &State) {
        let keep: Vec<&str> = [&s.current, &s.previous].into_iter().flatten().map(|b| b.dir.as_str()).collect();
        let Ok(entries) = std::fs::read_dir(&self.root) else { return };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let stale_build = is_engine_dir(&name) && !keep.contains(&name.as_str());
            let stale_staging = name.starts_with(".staging-");
            if (stale_build || stale_staging) && e.path().is_dir() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Flags supported by the current build (cached in memory and in `flags.txt`).
    pub async fn flags(&self) -> Result<BTreeSet<String>, EngineError> {
        let cur = self.load_state().current.ok_or(EngineError::NotInstalled)?;
        if let Some((dir, f)) = self.flags_cache.lock().unwrap().as_ref()
            && *dir == cur.dir
        {
            return Ok(f.clone());
        }
        let dir = self.root.join(&cur.dir);
        let cache = dir.join(FLAGS_FILE);
        let flags: BTreeSet<String> = match tokio::fs::read_to_string(&cache).await {
            Ok(txt) => txt.lines().map(str::to_string).collect(),
            Err(_) => {
                let help = run_capture(&dir.join(SERVER_EXE), &["--help"]).await?;
                let f = parse_help(&help);
                if f.len() < 10 {
                    return Err(EngineError::Other("sortie --help inattendue".into()));
                }
                let _ = tokio::fs::write(&cache, f.iter().cloned().collect::<Vec<_>>().join("\n")).await;
                f
            }
        };
        *self.flags_cache.lock().unwrap() = Some((cur.dir, flags.clone()));
        Ok(flags)
    }

    /// Flags of `args` that the current build does not know.
    pub async fn validate_args(&self, args: &[String]) -> Result<Vec<String>, EngineError> {
        Ok(unknown_flags(args, &self.flags().await?))
    }

    /// VRAM (MiB) that llama.cpp says these launch arguments need, computed by the
    /// `llama-fit-params` tool shipped with the engine: nothing is loaded.
    pub async fn estimate_vram(&self, args: &[String]) -> Result<VramEstimate, EngineError> {
        let exe = self.server_exe()?.with_file_name(FIT_EXE);
        if !exe.is_file() {
            return Err(EngineError::Other(format!("{FIT_EXE} absent de ce build")));
        }
        let mut a: Vec<&str> = args.iter().map(String::as_str).collect();
        a.extend(["-fitp", "on"]);
        let out = run_capture(&exe, &a).await?;
        parse_estimate(&out).ok_or_else(|| EngineError::Other(format!("sortie {FIT_EXE} inattendue")))
    }
}

/// Memory needed on the GPU, in MiB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VramEstimate {
    pub model: u64,
    pub context: u64,
    pub compute: u64,
}

/// Reads the `CUDA0 <model> <context> <compute>` line.
fn parse_estimate(out: &str) -> Option<VramEstimate> {
    out.lines().find_map(|l| {
        let mut t = l.split_whitespace();
        if !t.next()?.starts_with("CUDA") {
            return None;
        }
        let v: Vec<u64> = t.map_while(|x| x.parse().ok()).collect();
        let [model, context, compute] = v[..] else { return None };
        Some(VramEstimate { model, context, compute })
    })
}

/// Stream an asset to `dir`, verifying size and SHA-256.
async fn download(
    http: &reqwest::Client,
    asset: &Asset,
    dir: &Path,
    progress: &(impl Fn(Progress) + Send + Sync),
) -> Result<PathBuf, EngineError> {
    if !github::is_trusted_url(&asset.browser_download_url) {
        return Err(EngineError::Untrusted(asset.browser_download_url.clone()));
    }
    if asset.name.contains(['/', '\\']) || asset.name.contains("..") {
        return Err(EngineError::Other(format!("nom d'asset invalide : {}", asset.name)));
    }
    let path = dir.join(&asset.name);
    let resp = http.get(&asset.browser_download_url).send().await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(asset.size);
    let mut file = tokio::fs::File::create(&path).await?;
    let mut hasher = Sha256::new();
    let mut stream = resp.bytes_stream();
    let mut done = 0u64;
    let mut last = Instant::now();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            progress(Progress { stage: "downloading", file: Some(asset.name.clone()), done, total });
        }
    }
    file.flush().await?;
    drop(file);

    progress(Progress { stage: "verifying", file: Some(asset.name.clone()), done, total });
    if done != asset.size {
        return Err(EngineError::Other(format!("{} : taille {done} au lieu de {}", asset.name, asset.size)));
    }
    let actual = hex::encode(hasher.finalize());
    match asset.sha256() {
        Some(expected) if !expected.eq_ignore_ascii_case(&actual) => {
            Err(EngineError::Checksum { file: asset.name.clone(), expected: expected.into(), actual })
        }
        _ => Ok(path),
    }
}

/// Extract a zip into `dest` (path-traversal safe). Returns extracted file paths, relative.
async fn extract(
    zip_path: &Path,
    dest: &Path,
    progress: &(impl Fn(Progress) + Send + Sync),
) -> Result<Vec<String>, EngineError> {
    progress(Progress {
        file: zip_path.file_name().map(|n| n.to_string_lossy().to_string()),
        ..Progress::stage("extracting")
    });
    let (zip_path, dest) = (zip_path.to_path_buf(), dest.to_path_buf());
    tokio::task::spawn_blocking(move || -> Result<Vec<String>, EngineError> {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path)?)?;
        let mut files = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            // enclosed_name() rejects absolute paths and `..` components.
            let Some(rel) = entry.enclosed_name() else { continue };
            let out = dest.join(&rel);
            if entry.is_dir() {
                std::fs::create_dir_all(&out)?;
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut f = std::fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut f)?;
            files.push(rel.to_string_lossy().replace('\\', "/"));
        }
        Ok(files)
    })
    .await
    .map_err(|e| EngineError::Other(e.to_string()))?
}

/// Run the exe with args, hidden, and return stdout+stderr (llama.cpp logs to stderr).
async fn run_capture(exe: &Path, args: &[&str]) -> Result<String, EngineError> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = tokio::time::timeout(PROBE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| EngineError::Other(format!("{} {:?} : délai dépassé", SERVER_EXE, args)))??;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if !out.status.success() && text.trim().is_empty() {
        return Err(EngineError::Other(format!(
            "{SERVER_EXE} {args:?} a échoué ({}) : DLL manquante ou pilote incompatible ?",
            out.status
        )));
    }
    Ok(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_names_are_validated() {
        assert_eq!(dir_name("b13368", "13.5").unwrap(), "b13368-cuda13.5");
        assert!(dir_name("../x", "13.5").is_err());
        assert!(dir_name("b1", "13.5/..").is_err());
        assert!(is_engine_dir("b13368-cuda13.5"));
        assert!(!is_engine_dir("models"));
        assert!(!is_engine_dir(".staging-b1-cuda13.5"));
    }

    #[test]
    fn cuda_device_detection() {
        assert!(has_cuda_device(Some("Available devices:\n  CUDA0: NVIDIA GeForce RTX 3070 Ti (8191 MiB, 7000 MiB free)")));
        assert!(!has_cuda_device(Some("Available devices:")));
        assert!(!has_cuda_device(None));
    }

    /// Real download + install (~650 MB). Run manually:
    /// `$env:LLMIX_ENGINE_ROOT="..."; cargo test --lib real_install -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_install() {
        let root = std::env::var("LLMIX_ENGINE_ROOT").expect("LLMIX_ENGINE_ROOT");
        let m = EngineManager::new(root.into());
        let b = m
            .install(Channel::Stable, None, |p| {
                if p.stage != "downloading" || p.done % (50 << 20) < (1 << 20) {
                    println!("{:<12} {:>5} / {:>5} Mo  {}", p.stage, p.done >> 20, p.total >> 20, p.file.unwrap_or_default());
                }
            })
            .await
            .expect("install");
        println!("installed: {} cuda {}\nversion: {:?}\ndevices: {:?}", b.tag, b.cuda, b.version, b.devices);
        let flags = m.flags().await.expect("flags");
        println!("{} flags", flags.len());
        let reference = crate::engine::flags::split_args(
            "-m x.gguf --cpu-moe --moe-cache-mib 1000 --moe-cache-cpu-share 0.9 -lm none -c 16384 -ub 256 -np 1 \
             -fit off -ctk q8_0 -ctv q8_0 -t 8 --spec-type draft-mtp --spec-draft-n-max 2",
        );
        println!("unknown flags in reference command: {:?}", m.validate_args(&reference).await.unwrap());
        assert!(m.server_exe().is_ok());
    }

    /// Update to nightly (cudart reused when its digest is unchanged), then roll back.
    /// Run after `real_install`, same LLMIX_ENGINE_ROOT.
    #[tokio::test]
    #[ignore]
    async fn real_update_and_rollback() {
        let root = std::env::var("LLMIX_ENGINE_ROOT").expect("LLMIX_ENGINE_ROOT");
        let m = EngineManager::new(root.into());
        let before = m.status().current.expect("run real_install first");
        let stages = Mutex::new(Vec::new());
        let nightly = m
            .install(Channel::Nightly, None, |p| {
                let mut s = stages.lock().unwrap();
                if s.last() != Some(&p.stage) {
                    s.push(p.stage);
                }
            })
            .await
            .expect("nightly install");
        println!("stages: {:?}", stages.lock().unwrap());
        println!("nightly: {} devices: {:?}", nightly.tag, nightly.devices);
        let st = m.status();
        assert_eq!(st.previous.as_ref().map(|p| p.dir.as_str()), Some(before.dir.as_str()));
        let back = m.rollback().expect("rollback");
        assert_eq!(back.dir, before.dir);
        assert_eq!(m.status().previous.map(|p| p.dir), Some(nightly.dir));
        println!("rolled back to {}", back.tag);
    }

    #[test]
    fn vram_estimate_is_read_from_the_cuda_line() {
        let out = "CUDA0 2423 1768 507 \nHost 33483 0 27 \n0.00.1 I llama_fit_params: printing estimated memory";
        assert_eq!(parse_estimate(out), Some(VramEstimate { model: 2423, context: 1768, compute: 507 }));
        assert_eq!(parse_estimate("Host 33483 0 27"), None);
        assert_eq!(parse_estimate("error: invalid argument"), None);
    }

    #[test]
    fn rollback_without_previous_fails_and_status_is_empty() {
        let root = std::env::temp_dir().join(format!("llmix-test-{}", now()));
        let m = EngineManager::new(root.clone());
        assert!(m.status().current.is_none());
        assert!(m.rollback().is_err());
        assert!(matches!(m.server_exe(), Err(EngineError::NotInstalled)));
        let _ = std::fs::remove_dir_all(root);
    }
}
