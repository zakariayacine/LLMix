//! Background preload: read the model files once, sequentially, at background
//! priority (CPU and I/O), so that they sit in the Windows file cache. A memory-mapped
//! llama-server start then maps pages already in RAM instead of reading the disk.
//!
//! Only one preload runs at a time; starting another (new model) cancels the previous.

use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;

const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize)]
pub struct PreloadStatus {
    pub model: Option<String>,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub running: bool,
    pub finished: bool,
}

#[derive(Default)]
pub struct Preloader {
    /// Bumped by every new preload: an older worker stops when it sees a newer value.
    generation: AtomicU64,
    status: Mutex<PreloadStatus>,
}

#[cfg(windows)]
fn background_priority(on: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
    };
    // Background mode lowers both CPU and disk I/O priority of this thread.
    unsafe {
        SetThreadPriority(GetCurrentThread(), if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END });
    }
}

#[cfg(not(windows))]
fn background_priority(_on: bool) {}

impl Preloader {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn status(&self) -> PreloadStatus {
        self.status.lock().unwrap().clone()
    }

    /// Stop the current preload (e.g. llama-server is starting and reads the files itself).
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.status.lock().unwrap().running = false;
    }

    /// Start reading `files` (all parts of one model) in a background thread.
    pub fn start(self: &Arc<Self>, model: String, files: Vec<PathBuf>) {
        {
            let s = self.status.lock().unwrap();
            if s.model.as_deref() == Some(model.as_str()) && (s.running || s.finished) {
                return; // already done or in progress for this model
            }
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let total = files.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
        *self.status.lock().unwrap() =
            PreloadStatus { model: Some(model), done_bytes: 0, total_bytes: total, running: true, finished: false };
        let me = Arc::clone(self);
        std::thread::Builder::new()
            .name("llmix-preload".into())
            .spawn(move || {
                background_priority(true);
                let ok = me.read_all(generation, &files);
                background_priority(false);
                if me.generation.load(Ordering::SeqCst) == generation {
                    let mut s = me.status.lock().unwrap();
                    s.running = false;
                    s.finished = ok;
                }
            })
            .ok();
    }

    fn read_all(&self, generation: u64, files: &[PathBuf]) -> bool {
        let mut buf = vec![0u8; CHUNK];
        for path in files {
            let Ok(mut f) = std::fs::File::open(path) else { return false };
            loop {
                if self.generation.load(Ordering::SeqCst) != generation {
                    return false;
                }
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => self.status.lock().unwrap().done_bytes += n as u64,
                    Err(_) => return false,
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_part_and_skips_repeats() {
        let dir = std::env::temp_dir().join(format!("llmix-preload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("m-00001-of-00002.gguf");
        let b = dir.join("m-00002-of-00002.gguf");
        std::fs::write(&a, vec![1u8; 5 * 1024 * 1024]).unwrap();
        std::fs::write(&b, vec![2u8; 1024]).unwrap();
        let p = Preloader::new();
        p.start("m".into(), vec![a.clone(), b.clone()]);
        for _ in 0..200 {
            if p.status().finished {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let s = p.status();
        assert!(s.finished && !s.running, "{s:?}");
        assert_eq!(s.done_bytes, 5 * 1024 * 1024 + 1024);
        assert_eq!(s.total_bytes, s.done_bytes);
        // same model again: nothing restarts
        p.start("m".into(), vec![a, b]);
        assert!(p.status().finished);
        let _ = std::fs::remove_dir_all(dir);
    }
}
