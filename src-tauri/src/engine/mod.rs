//! llama.cpp engine management: download / update / rollback of the official
//! Windows CUDA build of `llama-server.exe`, and discovery of its supported flags.
//!
//! Layout under `<app local data>/engine/`:
//! ```text
//! state.json            current + previous installed builds
//! b13368-cuda13.5/      llama.cpp binaries + CUDA runtime DLLs (+ flags.txt cache)
//! .staging-<tag>/       temporary, during an install
//! ```

pub mod flags;
pub mod github;
mod install;

pub use github::{BuildChoice, Channel};
pub use install::{EngineManager, EngineStatus, InstalledBuild, VramEstimate};

use serde::Serialize;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("réseau : {0}")]
    Http(#[from] reqwest::Error),
    #[error("fichier : {0}")]
    Io(#[from] std::io::Error),
    #[error("archive : {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("aucun build Windows CUDA trouvé : {0}")]
    NoCudaBuild(String),
    #[error("somme SHA-256 invalide pour {file} (attendu {expected}, obtenu {actual})")]
    Checksum { file: String, expected: String, actual: String },
    #[error("URL de téléchargement non officielle refusée : {0}")]
    Untrusted(String),
    #[error("aucun moteur installé")]
    NotInstalled,
    #[error("une installation est déjà en cours")]
    Busy,
    #[error("{0}")]
    Other(String),
}

// Tauri commands return errors to the UI as plain strings.
impl Serialize for EngineError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
