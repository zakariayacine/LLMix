//! GitHub Releases lookup for official llama.cpp Windows CUDA builds.
//!
//! Release layout (ggml-org/llama.cpp, late 2026):
//! - stable releases `vX.Y.Z` carry a single `nightly-tag.txt` pointing to a build tag `bNNNNN`;
//! - build tags `bNNNNN` (marked prerelease) carry the binaries:
//!   `llama-bNNNNN-bin-win-cuda-<cuda>-x64.zip` and `cudart-llama-bin-win-cuda-<cuda>-x64.zip`,
//!   each with a `sha256:` digest.

use serde::{Deserialize, Serialize};

use super::EngineError;

const API: &str = "https://api.github.com/repos/ggml-org/llama.cpp";
pub const USER_AGENT: &str = concat!("LLMix/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Build referenced by the latest stable `vX.Y.Z` release.
    #[default]
    Stable,
    /// Most recent build tag (several per day).
    Nightly,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub published_at: Option<String>,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    /// "sha256:<hex>" when GitHub computed it.
    pub digest: Option<String>,
}

impl Asset {
    pub fn sha256(&self) -> Option<&str> {
        self.digest.as_deref()?.strip_prefix("sha256:")
    }
}

/// CUDA variant chosen for a release: the llama.cpp zip plus its CUDA runtime zip.
#[derive(Debug, Clone, Serialize)]
pub struct BuildChoice {
    pub tag: String,
    pub published_at: Option<String>,
    /// e.g. "13.5"
    pub cuda: String,
    pub llama: Asset,
    pub cudart: Asset,
    /// All CUDA variants available in this release, for manual override.
    pub available_cuda: Vec<String>,
    /// Explanation shown in the UI when the choice relies on CUDA minor-version compatibility.
    pub note: Option<String>,
}

fn parse_cuda(v: &str) -> Option<(u32, u32)> {
    let (a, b) = v.split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// CUDA versions of the Windows x64 CUDA builds present in a release, with their assets.
fn cuda_variants(release: &Release) -> Vec<(String, Asset, Asset)> {
    let prefix = format!("llama-{}-bin-win-cuda-", release.tag_name);
    let mut out: Vec<(String, Asset, Asset)> = release
        .assets
        .iter()
        .filter_map(|a| {
            let cuda = a.name.strip_prefix(&prefix)?.strip_suffix("-x64.zip")?;
            parse_cuda(cuda)?;
            let rt_name = format!("cudart-llama-bin-win-cuda-{cuda}-x64.zip");
            let rt = release.assets.iter().find(|r| r.name == rt_name)?;
            Some((cuda.to_string(), a.clone(), rt.clone()))
        })
        .collect();
    out.sort_by_key(|(c, _, _)| parse_cuda(c));
    out
}

/// Pick the CUDA variant for this driver.
///
/// Rule: highest variant with the same major version as the driver (CUDA minor-version
/// compatibility lets a 13.5 runtime run on a 13.4 driver), otherwise the highest variant
/// with a lower major. `forced` overrides the choice when available.
pub fn select_build(
    release: &Release,
    driver_cuda: Option<(u32, u32)>,
    forced: Option<&str>,
) -> Result<BuildChoice, EngineError> {
    let variants = cuda_variants(release);
    if variants.is_empty() {
        return Err(EngineError::NoCudaBuild(release.tag_name.clone()));
    }
    let available_cuda: Vec<String> = variants.iter().map(|(c, _, _)| c.clone()).collect();

    let mut note = None;
    let pick = if let Some(f) = forced {
        variants
            .iter()
            .find(|(c, _, _)| c == f)
            .ok_or_else(|| EngineError::NoCudaBuild(format!("{} (CUDA {f})", release.tag_name)))?
    } else if let Some((dmaj, dmin)) = driver_cuda {
        let same_major = variants.iter().rev().find(|(c, _, _)| parse_cuda(c).unwrap().0 == dmaj);
        match same_major {
            Some(v) => {
                let (_, min) = parse_cuda(&v.0).unwrap();
                if min > dmin {
                    note = Some(format!(
                        "Pilote CUDA {dmaj}.{dmin}, build CUDA {} : compatibilité de version mineure. \
                         Mettre à jour le pilote NVIDIA si le GPU n'est pas détecté.",
                        v.0
                    ));
                }
                v
            }
            None => variants
                .iter()
                .rev()
                .find(|(c, _, _)| parse_cuda(c).unwrap().0 < dmaj)
                .ok_or_else(|| {
                    EngineError::NoCudaBuild(format!(
                        "{} : aucun build compatible avec le pilote CUDA {dmaj}.{dmin}, mettre à jour le pilote",
                        release.tag_name
                    ))
                })?,
        }
    } else {
        note = Some("Version CUDA du pilote inconnue : build le plus récent choisi.".into());
        variants.last().unwrap()
    };

    Ok(BuildChoice {
        tag: release.tag_name.clone(),
        published_at: release.published_at.clone(),
        cuda: pick.0.clone(),
        llama: pick.1.clone(),
        cudart: pick.2.clone(),
        available_cuda,
        note,
    })
}

pub fn client() -> Result<reqwest::Client, EngineError> {
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()?)
}

async fn get_release(http: &reqwest::Client, path: &str) -> Result<Release, EngineError> {
    Ok(http
        .get(format!("{API}/{path}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// Resolve the release holding the binaries for a channel.
pub async fn fetch_release(http: &reqwest::Client, channel: Channel) -> Result<Release, EngineError> {
    match channel {
        Channel::Stable => {
            let latest = get_release(http, "releases/latest").await?;
            if !cuda_variants(&latest).is_empty() {
                return Ok(latest);
            }
            let pointer = latest
                .assets
                .iter()
                .find(|a| a.name == "nightly-tag.txt")
                .ok_or_else(|| EngineError::NoCudaBuild(latest.tag_name.clone()))?;
            let tag = http
                .get(&pointer.browser_download_url)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            let tag = tag.trim();
            if !is_build_tag(tag) {
                return Err(EngineError::Other(format!("nightly-tag.txt invalide : {tag:?}")));
            }
            get_release(http, &format!("releases/tags/{tag}")).await
        }
        Channel::Nightly => {
            let list: Vec<Release> = http
                .get(format!("{API}/releases?per_page=10"))
                .header("Accept", "application/vnd.github+json")
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            list.into_iter()
                .find(|r| !cuda_variants(r).is_empty())
                .ok_or_else(|| EngineError::NoCudaBuild("nightly".into()))
        }
    }
}

/// `b` followed by digits only: used both to validate the pointer file and directory names.
pub fn is_build_tag(s: &str) -> bool {
    s.len() > 1 && s.starts_with('b') && s[1..].bytes().all(|c| c.is_ascii_digit())
}

/// Only official GitHub release downloads are accepted.
pub fn is_trusted_url(url: &str) -> bool {
    url.starts_with("https://github.com/ggml-org/llama.cpp/releases/download/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            size: 1,
            browser_download_url: format!(
                "https://github.com/ggml-org/llama.cpp/releases/download/b100/{name}"
            ),
            digest: Some("sha256:ab".into()),
        }
    }

    fn release() -> Release {
        Release {
            tag_name: "b100".into(),
            published_at: None,
            assets: [
                "cudart-llama-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-13.5-x64.zip",
                "cudart-llama-bin-win-cuda-13.5-arm64.zip",
                "llama-b100-bin-win-cuda-12.4-x64.zip",
                "llama-b100-bin-win-cuda-13.5-x64.zip",
                "llama-b100-bin-win-cuda-13.5-arm64.zip",
                "llama-b100-bin-win-vulkan-x64.zip",
                "llama-b100-bin-ubuntu-cuda-13.5-x64.tar.gz",
            ]
            .into_iter()
            .map(asset)
            .collect(),
        }
    }

    #[test]
    fn finds_only_windows_x64_cuda_variants() {
        let v: Vec<String> = cuda_variants(&release()).into_iter().map(|v| v.0).collect();
        assert_eq!(v, ["12.4", "13.5"]);
    }

    #[test]
    fn same_major_uses_minor_compatibility_with_note() {
        let c = select_build(&release(), Some((13, 4)), None).unwrap();
        assert_eq!(c.cuda, "13.5");
        assert_eq!(c.llama.name, "llama-b100-bin-win-cuda-13.5-x64.zip");
        assert_eq!(c.cudart.name, "cudart-llama-bin-win-cuda-13.5-x64.zip");
        assert!(c.note.is_some());
    }

    #[test]
    fn exact_or_newer_driver_has_no_note() {
        let c = select_build(&release(), Some((13, 6)), None).unwrap();
        assert_eq!(c.cuda, "13.5");
        assert!(c.note.is_none());
    }

    #[test]
    fn old_driver_falls_back_to_lower_major() {
        let c = select_build(&release(), Some((12, 8)), None).unwrap();
        assert_eq!(c.cuda, "12.4");
    }

    #[test]
    fn too_old_driver_is_an_error() {
        assert!(select_build(&release(), Some((11, 8)), None).is_err());
    }

    #[test]
    fn forced_variant() {
        let c = select_build(&release(), Some((13, 4)), Some("12.4")).unwrap();
        assert_eq!(c.cuda, "12.4");
        assert!(select_build(&release(), None, Some("11.0")).is_err());
    }

    #[test]
    fn build_tag_and_url_validation() {
        assert!(is_build_tag("b13368"));
        assert!(!is_build_tag("b13368/../x"));
        assert!(!is_build_tag("v1.2.0"));
        assert!(is_trusted_url(&asset("x.zip").browser_download_url));
        assert!(!is_trusted_url("https://evil.example/llama.zip"));
    }

    #[test]
    fn sha256_digest_prefix() {
        assert_eq!(asset("x").sha256(), Some("ab"));
    }
}
