//! Hugging Face catalogue: search public GGUF repositories, list their quantizations
//! (split files grouped), read the model header remotely (HTTP Range on the first
//! 16 MiB) and rate each quantization for this machine, with one recommendation.
//!
//! Public repositories only, no token. Only `https://huggingface.co/` URLs are used.

pub mod download;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::hw::{self, HardwareInfo};
use crate::models::gguf::{self, GgufInfo};
use crate::models::{hint_from, parse_quant, parse_split};

pub const HF: &str = "https://huggingface.co";

/// VRAM a MoE needs with its experts in RAM (attention, shared weights, buffers).
const MOE_MIN_VRAM_MB: u64 = 3072;

#[derive(Debug, thiserror::Error)]
pub enum HubError {
    #[error("Hugging Face injoignable : {0}")]
    Http(#[from] reqwest::Error),
    #[error("{0}")]
    Other(String),
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(crate::engine::github::USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .expect("http client")
}

/// `owner/name`, Hugging Face characters only (no traversal, no URL tricks).
pub fn valid_repo(repo: &str) -> bool {
    let ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 96
            && !s.starts_with('.')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    matches!(repo.split_once('/'), Some((a, b)) if ok(a) && ok(b) && !b.contains('/'))
}

/// A file path inside a repo: relative, no `..`, ends with `.gguf`.
pub fn valid_path(path: &str) -> bool {
    path.ends_with(".gguf")
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

pub fn file_url(repo: &str, path: &str) -> String {
    format!("{HF}/{repo}/resolve/main/{path}")
}

// ---------- search ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSummary {
    pub id: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub likes: u64,
    #[serde(default, rename(deserialize = "lastModified"))]
    pub last_modified: Option<String>,
}

/// GGUF repositories, most downloaded first. Empty query: the most popular GGUF
/// conversions (unsloth publishes the "UD" quants of the reference model).
pub async fn search(http: &reqwest::Client, query: &str) -> Result<Vec<RepoSummary>, HubError> {
    let q = query.trim();
    let mut params = vec![("filter", "gguf"), ("sort", "downloads"), ("direction", "-1"), ("limit", "30")];
    if q.is_empty() {
        params.push(("author", "unsloth"));
    } else {
        params.push(("search", q));
    }
    let url = reqwest::Url::parse_with_params(&format!("{HF}/api/models"), &params)
        .map_err(|e| HubError::Other(e.to_string()))?;
    let list: Vec<RepoSummary> = http.get(url).send().await?.error_for_status()?.json().await?;
    Ok(list.into_iter().filter(|r| valid_repo(&r.id)).collect())
}

// ---------- repository files ----------

#[derive(Debug, Clone, Deserialize)]
struct TreeEntry {
    #[serde(rename = "type")]
    kind: String,
    path: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    lfs: Option<Lfs>,
}

#[derive(Debug, Clone, Deserialize)]
struct Lfs {
    oid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteFile {
    pub path: String,
    pub size: u64,
    /// SHA-256 of the file (LFS object id) when known.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Quant {
    /// "UD-Q4_K_M", "Q8_0"…
    pub name: String,
    /// All parts, in order.
    pub files: Vec<RemoteFile>,
    pub size_bytes: u64,
}

/// Files that are not a language model to run (vision projector, importance matrix,
/// LoRA adapters, draft / MTP side models).
fn is_side_file(path: &str) -> bool {
    let l = path.to_ascii_lowercase();
    let name = l.rsplit('/').next().unwrap_or(&l);
    name.contains("mmproj")
        || name.contains("imatrix")
        || name.contains("lora")
        || name.contains("adapter")
        || name.starts_with("mtp-")
        || name.contains("dflash")
        || l.starts_with("mtp/")
}

fn group_quants(entries: Vec<TreeEntry>) -> Vec<Quant> {
    // key: (folder, base name, parts) → index → file
    let mut groups: BTreeMap<(String, String, u32), BTreeMap<u32, RemoteFile>> = BTreeMap::new();
    for e in entries {
        if e.kind != "file" || !valid_path(&e.path) || is_side_file(&e.path) {
            continue;
        }
        let (folder, file) = e.path.rsplit_once('/').unwrap_or(("", &e.path));
        let stem = file.trim_end_matches(".gguf");
        let (base, idx, total) = parse_split(stem).unwrap_or((stem, 1, 1));
        let rf = RemoteFile { path: e.path.clone(), size: e.size, sha256: e.lfs.map(|l| l.oid) };
        groups.entry((folder.into(), base.into(), total)).or_default().insert(idx, rf);
    }
    let mut found: Vec<(usize, Quant)> = groups
        .into_iter()
        .filter(|((_, _, total), parts)| parts.len() as u32 == *total) // incomplete uploads skipped
        .map(|((folder, base, _), parts)| {
            let files: Vec<RemoteFile> = parts.into_values().collect();
            let depth = if folder.is_empty() { 0 } else { folder.split('/').count() };
            let q = Quant {
                name: parse_quant(&base).unwrap_or(base),
                size_bytes: files.iter().map(|f| f.size).sum(),
                files,
            };
            (depth, q)
        })
        .collect();
    // Same quant published twice (e.g. an older copy in a sub-folder): keep the one
    // closest to the repository root, then the one in fewer files.
    found.sort_by_key(|(depth, q)| (*depth, q.files.len()));
    let mut out: Vec<Quant> = Vec::new();
    for (_, q) in found {
        if !out.iter().any(|o| o.name.eq_ignore_ascii_case(&q.name)) {
            out.push(q);
        }
    }
    out.sort_by_key(|q| q.size_bytes);
    out
}

pub async fn list_quants(http: &reqwest::Client, repo: &str) -> Result<Vec<Quant>, HubError> {
    if !valid_repo(repo) {
        return Err(HubError::Other(format!("Nom de dépôt invalide : {repo}")));
    }
    let url = format!("{HF}/api/models/{repo}/tree/main?recursive=true");
    let entries: Vec<TreeEntry> = http.get(url).send().await?.error_for_status()?.json().await?;
    Ok(group_quants(entries))
}

/// Read the GGUF header of a remote file with HTTP Range requests (16 MiB, then 64).
pub async fn probe(http: &reqwest::Client, repo: &str, path: &str) -> Result<GgufInfo, HubError> {
    if !valid_repo(repo) || !valid_path(path) {
        return Err(HubError::Other("Fichier invalide.".into()));
    }
    let mut last = String::new();
    for mib in [16u64, 64] {
        let resp = http
            .get(file_url(repo, path))
            .header(reqwest::header::RANGE, format!("bytes=0-{}", mib * 1024 * 1024 - 1))
            .send()
            .await?
            .error_for_status()?;
        let bytes = resp.bytes().await?;
        match gguf::read_info(std::io::Cursor::new(bytes)) {
            Ok(info) => return Ok(info),
            Err(e) => last = e.to_string(),
        }
    }
    Err(HubError::Other(format!("En-tête GGUF illisible : {last}")))
}

// ---------- rating for this machine ----------

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Whole model in VRAM: fastest.
    Gpu,
    /// MoE with experts in RAM (or mostly on GPU): fast.
    Good,
    /// Dense model split between VRAM and RAM: works, slowly.
    Slow,
    /// Does not fit in RAM + VRAM.
    TooBig,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuantView {
    #[serde(flatten)]
    pub quant: Quant,
    pub fit: Fit,
    pub note: String,
    /// Answer quality in plain words, from the quantization bits.
    pub quality: &'static str,
}

/// Plain-language quality of a quantization (fewer bits: smaller, faster, less accurate).
pub fn quality(name: &str) -> &'static str {
    let u = name.to_ascii_uppercase();
    let bits = |p: &str| u.contains(&format!("Q{p}"));
    if bits("8") || u.contains("F16") || u.contains("F32") {
        "Maximale"
    } else if bits("6") {
        "Excellente"
    } else if bits("5") {
        "Très bonne"
    } else if bits("4") || u.contains("FP4") {
        "Bonne"
    } else if bits("3") {
        "Correcte"
    } else {
        "Réduite"
    }
}

/// Order of preference among quants that run well: the reference Q4 "UD" quants
/// (best speed/quality balance), then a bit more quality, then smaller.
const PREFERRED: [&str; 12] = [
    "UD-Q4_K_XL", "UD-Q4_K_M", "Q4_K_M", "Q4_K_XL", "UD-Q5_K_XL", "Q5_K_M", "Q4_K_S", "IQ4_XS", "UD-Q3_K_XL",
    "Q3_K_M", "UD-IQ3_XXS", "Q3_K_S",
];

/// Unquantized or near-lossless formats: never recommended (too big, little gain).
fn is_full_precision(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    ["BF16", "F16", "F32"].iter().any(|f| u.contains(f))
}

pub fn rate(quants: Vec<Quant>, info: Option<&GgufInfo>, repo: &str, hw: &HardwareInfo) -> (Vec<QuantView>, Option<String>) {
    let usable_vram = hw.main_gpu().map(hw::vram_usable_mb).unwrap_or(0).max(0) as u64;
    let ram_room = hw.ram_total_mb.saturating_sub(hw::suggest::RAM_RESERVE_MB);
    let views: Vec<QuantView> = quants
        .into_iter()
        .map(|q| {
            let hint = hint_from(q.size_bytes, info, repo);
            let size = q.size_bytes / (1024 * 1024);
            let kv = hw::kv_mb(&hint, 8192);
            let gb = |mb: u64| format!("{:.1} Go", mb as f64 / 1024.0);
            let (fit, note) = if size + kv + hw::suggest::COMPUTE_BUFFER_MB <= usable_vram {
                (Fit::Gpu, format!("tient entièrement dans la VRAM ({} libres)", gb(usable_vram)))
            } else if hint.is_moe && size <= ram_room && usable_vram >= MOE_MIN_VRAM_MB {
                // --cpu-moe: every expert stays in RAM, the GPU only holds attention,
                // shared weights and buffers (~2-3 GB whatever the quant).
                (Fit::Good, "MoE : experts en RAM, attention sur le GPU — rapide".into())
            } else if size <= ram_room + usable_vram {
                (Fit::Slow, "réparti entre VRAM et RAM — fonctionne, mais lentement".into())
            } else {
                (Fit::TooBig, format!("trop gros pour {} de RAM + {} de VRAM", gb(hw.ram_total_mb), gb(usable_vram)))
            };
            QuantView { quality: quality(&q.name), quant: q, fit, note }
        })
        .collect();

    let usable = |v: &&QuantView| !is_full_precision(&v.quant.name);
    // 1. Fully on the GPU: the biggest (best quality) that fits.
    let best = views.iter().filter(usable).filter(|v| v.fit == Fit::Gpu).max_by_key(|v| v.quant.size_bytes);
    // 2. Runs well: by preference order, else the biggest that leaves half the RAM free.
    let best = best.or_else(|| {
        let good: Vec<&QuantView> = views.iter().filter(usable).filter(|v| v.fit == Fit::Good).collect();
        PREFERRED
            .iter()
            .find_map(|p| good.iter().find(|v| v.quant.name.eq_ignore_ascii_case(p)).copied())
            .or_else(|| good.iter().filter(|v| v.quant.size_bytes / (1024 * 1024) <= ram_room / 2).max_by_key(|v| v.quant.size_bytes).copied())
            .or_else(|| good.iter().min_by_key(|v| v.quant.size_bytes).copied())
    });
    // 3. Otherwise the smallest that works at all.
    let best = best.or_else(|| views.iter().filter(usable).filter(|v| v.fit == Fit::Slow).min_by_key(|v| v.quant.size_bytes));
    let rec = best.map(|v| v.quant.name.clone());
    (views, rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::GpuInfo;

    fn entry(path: &str, size: u64) -> TreeEntry {
        TreeEntry { kind: "file".into(), path: path.into(), size, lfs: Some(Lfs { oid: "ab".repeat(32) }) }
    }

    fn qwen_tree() -> Vec<TreeEntry> {
        vec![
            entry("UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf", 23_664_328_800),
            entry("UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf", 11_520_258_240),
            entry("Qwen4-35B-A3B-Q8_0.gguf", 37_000_000_000),
            entry("Qwen4-35B-A3B-UD-Q2_K_XL.gguf", 13_000_000_000),
            entry("BF16/Qwen4-35B-A3B-BF16-00001-of-00002.gguf", 40_000_000_000),
            entry("BF16/Qwen4-35B-A3B-BF16-00002-of-00002.gguf", 30_000_000_000),
            entry("UD-Q5_K_XL/Qwen4-35B-A3B-UD-Q5_K_XL-00001-of-00002.gguf", 30_000_000_000), // part 2 missing
            entry("mmproj-F16.gguf", 900_000_000),
            entry("MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf", 200_000_000),
            entry("imatrix_unsloth.gguf_file", 1_000_000),
            TreeEntry { kind: "directory".into(), path: "BF16".into(), size: 0, lfs: None },
        ]
    }

    fn machine() -> HardwareInfo {
        HardwareInfo {
            cpu_name: "t".into(),
            cpu_physical_cores: 24,
            cpu_performance_cores: Some(8),
            cpu_logical_cores: 32,
            ram_total_mb: 65536,
            ram_available_mb: 50000,
            gpus: vec![GpuInfo {
                index: 0,
                name: "RTX 3070 Ti".into(),
                vram_total_mb: 8192,
                vram_used_mb: 1000,
                vram_free_mb: 7192,
                compute_capability: None,
            }],
            driver_version: None,
            cuda_driver_version: None,
            nvml_error: None,
        }
    }

    fn moe_info() -> GgufInfo {
        GgufInfo { expert_count: Some(256), block_count: Some(41), ..Default::default() }
    }

    #[test]
    fn groups_split_quants_and_skips_side_files() {
        let q = group_quants(qwen_tree());
        let names: Vec<&str> = q.iter().map(|q| q.name.as_str()).collect();
        assert_eq!(names, ["UD-Q2_K_XL", "UD-Q4_K_M", "Q8_0", "BF16"]);
        let q4 = &q[1];
        assert_eq!(q4.files.len(), 2);
        assert!(q4.files[0].path.contains("00001"));
        assert_eq!(q4.size_bytes, 23_664_328_800 + 11_520_258_240);
        assert_eq!(q4.files[0].sha256.as_deref(), Some("ab".repeat(32).as_str()));
    }

    #[test]
    fn recommends_the_reference_quant_for_a_moe_on_8gb() {
        let (views, rec) = rate(group_quants(qwen_tree()), Some(&moe_info()), "unsloth/Qwen4-35B-A3B-GGUF", &machine());
        assert_eq!(rec.as_deref(), Some("UD-Q4_K_M"));
        let fit = |n: &str| views.iter().find(|v| v.quant.name == n).unwrap().fit;
        assert_eq!(fit("UD-Q4_K_M"), Fit::Good);
        assert_eq!(fit("BF16"), Fit::TooBig);
    }

    #[test]
    fn lora_adapters_and_older_copies_are_ignored() {
        let tree = vec![
            entry("Qwen4-35B-A3B-Uncensored-LoRA.gguf", 107_287_392),
            entry("Qwen4-35B-A3B-Uncensored-Repair-LoRA.gguf", 4_006_208),
            entry("Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00001-of-00002.gguf", 24_496_398_624),
            entry("Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00002-of-00002.gguf", 14_080_315_584),
            entry("Qwen4-35B-A3B-Uncensored-AD-IQ2_XXS-00001-of-00002.gguf", 11_619_170_592),
            entry("Qwen4-35B-A3B-Uncensored-AD-IQ2_XXS-00002-of-00002.gguf", 11_520_258_240),
            entry("recompute-20261205/gguf/Qwen4-35B-A3B-Uncensored-AD-Q4_K_M.gguf", 38_576_714_432),
            entry("recompute-20261205/Qwen4-35B-A3B-Uncensored-LoRA.gguf", 107_287_328),
        ];
        let q = group_quants(tree);
        let names: Vec<&str> = q.iter().map(|q| q.name.as_str()).collect();
        assert_eq!(names, ["IQ2_XXS", "Q4_K_M"]);
        assert_eq!(q[1].files.len(), 2, "root copy kept");

        // 5.6 GB of free VRAM (other apps running): a 36 GB MoE still runs well.
        let mut hw = machine();
        hw.gpus[0].vram_used_mb = 2300;
        hw.gpus[0].vram_free_mb = 5892;
        let info = GgufInfo { architecture: Some("qwen4exp".into()), ..Default::default() };
        let (views, rec) = rate(q, Some(&info), "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF", &hw);
        assert_eq!(rec.as_deref(), Some("Q4_K_M"));
        assert!(views.iter().all(|v| v.fit == Fit::Good), "{views:?}");
        assert_eq!(views[1].quality, "Bonne");
    }

    #[test]
    fn mtp_side_models_at_the_root_are_ignored() {
        let tree = vec![
            entry("Qwen4-35B-A3B-Uncensored-Q4_K_M.gguf", 33_500_000_000),
            entry("Qwen4-35B-A3B-Uncensored-Q8_0.gguf", 55_300_000_000),
            entry("mmproj-Qwen4-35B-A3B-Uncensored-BF16.gguf", 800_000_000),
            entry("mtp-Qwen4-35B-A3B-Uncensored-BF16.gguf", 3_500_000_000),
            entry("mtp-Qwen4-35B-A3B-Uncensored-Q4_K_M.gguf", 1_200_000_000),
            entry("mtp-Qwen4-35B-A3B-Uncensored-Q8_0.gguf", 1_900_000_000),
        ];
        let q = group_quants(tree);
        let sizes: Vec<(&str, u64)> = q.iter().map(|q| (q.name.as_str(), q.size_bytes)).collect();
        assert_eq!(sizes, [("Q4_K_M", 33_500_000_000), ("Q8_0", 55_300_000_000)]);
        let (_, rec) = rate(q, Some(&moe_info()), "OpenUncensored/Qwen4-35B-A3B-Uncensored-GGUF", &machine());
        assert_eq!(rec.as_deref(), Some("Q4_K_M"));
    }

    #[test]
    fn small_dense_model_goes_fully_on_gpu() {
        let tree = vec![
            entry("m-Q4_K_M.gguf", 4_000_000_000),
            entry("m-Q6_K.gguf", 5_500_000_000),
            entry("m-Q8_0.gguf", 7_500_000_000),
        ];
        let info = GgufInfo { block_count: Some(32), ..Default::default() };
        let (views, rec) = rate(group_quants(tree), Some(&info), "x/m-7B-GGUF", &machine());
        assert_eq!(rec.as_deref(), Some("Q4_K_M"), "{views:?}");
        assert_eq!(views[2].fit, Fit::Slow);
    }

    #[test]
    fn input_validation() {
        assert!(valid_repo("unsloth/Qwen4-35B-A3B-GGUF"));
        for bad in ["unsloth", "a/b/c", "../x", "a/..", "a/b?x=1", "a/b c", "/b"] {
            assert!(!valid_repo(bad), "{bad}");
        }
        assert!(valid_path("UD-Q4_K_M/x-00001-of-00002.gguf"));
        for bad in ["../x.gguf", "a/../x.gguf", "/x.gguf", "C:/x.gguf", "a\\x.gguf", "x.bin", "a//x.gguf"] {
            assert!(!valid_path(bad), "{bad}");
        }
    }
}
