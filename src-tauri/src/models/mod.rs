//! Model discovery: drives, GGUF files in a folder, multi-part grouping
//! (`name-00001-of-00002.gguf`) and header metadata.

pub mod gguf;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::hw::ModelHint;
use gguf::GgufInfo;

/// Subfolder depth explored under the models folder (`models/org/repo/file.gguf` fits).
const MAX_DEPTH: usize = 4;
const SKIP_DIRS: [&str; 3] = ["$recycle.bin", "system volume information", "windows"];

#[derive(Debug, Clone, Serialize)]
pub struct DriveInfo {
    /// e.g. "D:\"
    pub mount: String,
    pub label: String,
    pub file_system: String,
    /// "SSD" | "HDD" | "Inconnu"
    pub kind: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub removable: bool,
}

pub fn list_drives() -> Vec<DriveInfo> {
    let Ok(disks) = sysinfo::Disks::new_with_refreshed_list() else { return Vec::new() };
    let mut out: Vec<DriveInfo> = disks
        .iter()
        .map(|d| DriveInfo {
            mount: d.mount_point().display().to_string(),
            label: d.name().to_string_lossy().to_string(),
            file_system: d.file_system().to_string_lossy().to_string(),
            kind: match d.kind() {
                sysinfo::DiskKind::SSD => "SSD",
                sysinfo::DiskKind::HDD => "HDD",
                _ => "Inconnu",
            }
            .into(),
            total_bytes: d.total_space(),
            free_bytes: d.available_space(),
            removable: d.is_removable(),
        })
        .collect();
    out.sort_by(|a, b| a.mount.cmp(&b.mount));
    out.dedup_by(|a, b| a.mount == b.mount);
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelEntry {
    /// Absolute path of the file to pass to `-m` (first part for split models).
    pub path: String,
    /// File name without part suffix and extension.
    pub name: String,
    /// Folder, relative to the scanned root ("" for the root itself).
    pub folder: String,
    pub files: Vec<String>,
    pub parts_found: u32,
    pub parts_total: u32,
    pub missing_parts: Vec<u32>,
    pub complete: bool,
    pub size_bytes: u64,
    /// Quantization read from the file name, e.g. "UD-Q4_K_M".
    pub quant: Option<String>,
    /// Vision projector (mmproj), not a standalone model.
    pub is_mmproj: bool,
    pub info: Option<GgufInfo>,
    pub info_error: Option<String>,
    /// Input for launch-parameter suggestions.
    pub hint: ModelHint,
}

impl ModelEntry {
    fn compute_hint(&self) -> ModelHint {
        hint_from(self.size_bytes, self.info.as_ref(), &self.name)
    }
}

pub fn hint_from(size_bytes: u64, info: Option<&GgufInfo>, name: &str) -> ModelHint {
    ModelHint {
        size_mb: Some(size_bytes / (1024 * 1024)),
        n_layers: info.and_then(|i| i.block_count),
        is_moe: info.is_some_and(GgufInfo::is_moe) || looks_moe(name),
        kv_bytes_per_token: info.and_then(GgufInfo::kv_bytes_per_token_q8),
        context_length: info.and_then(|i| i.context_length),
        has_mtp: info.is_some_and(GgufInfo::has_mtp),
    }
}

/// Every file of the model whose first part is path (split parts next to it).
pub fn model_files(path: &Path) -> Vec<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let dir = path.parent().unwrap_or(Path::new("."));
    match parse_split(&stem) {
        Some((base, _, total)) => {
            (1..=total).map(|i| dir.join(format!("{base}-{i:05}-of-{total:05}.gguf"))).collect()
        }
        None => vec![path.to_path_buf()],
    }
}

/// Launch hint for the model at path (header metadata + total size of all parts).
pub fn hint_for_path(path: &Path) -> ModelHint {
    let size: u64 = model_files(path).iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    let info = gguf::read_file(path).ok();
    let name = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    hint_from(size, info.as_ref(), &name)
}

/// "Qwen4-35B-A3B" style names: total-B then active-B → Mixture of Experts.
fn looks_moe(name: &str) -> bool {
    name.split(['-', '_']).any(|t| {
        t.len() > 2
            && t.starts_with(['A', 'a'])
            && t.ends_with(['B', 'b'])
            && t[1..t.len() - 1].bytes().all(|c| c.is_ascii_digit() || c == b'.')
            && t.as_bytes()[1].is_ascii_digit()
    })
}

/// `base-00001-of-00003` → ("base", 1, 3)
pub fn parse_split(stem: &str) -> Option<(&str, u32, u32)> {
    let (rest, total) = stem.rsplit_once("-of-")?;
    let (base, idx) = rest.rsplit_once('-')?;
    let five = |s: &str| s.len() == 5 && s.bytes().all(|c| c.is_ascii_digit());
    if !five(idx) || !five(total) || base.is_empty() {
        return None;
    }
    let (i, t): (u32, u32) = (idx.parse().ok()?, total.parse().ok()?);
    (i >= 1 && t >= 1 && i <= t).then_some((base, i, t))
}

/// Quantization label from a file name: "Qwen4-35B-A3B-UD-Q4_K_M" → "UD-Q4_K_M".
pub fn parse_quant(stem: &str) -> Option<String> {
    let toks: Vec<&str> = stem.split(['-', '.']).collect();
    let is_quant = |t: &str| {
        let u = t.to_ascii_uppercase();
        let digit_after = |p: &str| u.strip_prefix(p).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
        digit_after("Q") || digit_after("IQ") || digit_after("TQ")
            || ["BF16", "F16", "F32", "MXFP4", "NVFP4"].contains(&u.as_str())
    };
    let pos = toks.iter().rposition(|t| is_quant(t))?;
    let q = toks[pos].to_string();
    Some(if pos > 0 && toks[pos - 1].eq_ignore_ascii_case("UD") { format!("UD-{q}") } else { q })
}

fn collect_gguf(dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let path = e.path();
        if ft.is_dir() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if depth < MAX_DEPTH && !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                collect_gguf(&path, depth + 1, out);
            }
        } else if ft.is_file()
            && path.extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf"))
        {
            out.push((path, e.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
}

/// Scan a folder for models. Split files are grouped; metadata comes from the first part.
pub fn scan(root: &Path) -> std::io::Result<Vec<ModelEntry>> {
    if !root.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "dossier introuvable"));
    }
    let mut files = Vec::new();
    collect_gguf(root, 0, &mut files);

    // key: (folder, base name, total parts)
    type Group = BTreeMap<u32, (PathBuf, u64)>;
    let mut groups: BTreeMap<(PathBuf, String, u32), Group> = BTreeMap::new();
    for (path, size) in files {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let parent = path.parent().unwrap_or(root).to_path_buf();
        let (base, idx, total) = match parse_split(&stem) {
            Some((b, i, t)) => (b.to_string(), i, t),
            None => (stem.clone(), 1, 1),
        };
        groups.entry((parent, base, total)).or_default().insert(idx, (path, size));
    }

    let mut models: Vec<ModelEntry> = groups
        .into_iter()
        .map(|((folder, name, total), parts)| {
            let missing_parts: Vec<u32> = (1..=total).filter(|i| !parts.contains_key(i)).collect();
            let size_bytes = parts.values().map(|(_, s)| s).sum();
            let first = parts.get(&1).map(|(p, _)| p.clone());
            let (info, info_error) = match &first {
                Some(p) => match gguf::read_file(p) {
                    Ok(i) => (Some(i), None),
                    Err(e) => (None, Some(e.to_string())),
                },
                None => (None, Some("partie 1 manquante".into())),
            };
            let path = first
                .or_else(|| parts.values().next().map(|(p, _)| p.clone()))
                .unwrap_or_default();
            let mut entry = ModelEntry {
                path: path.display().to_string(),
                quant: parse_quant(&name),
                is_mmproj: name.to_ascii_lowercase().contains("mmproj"),
                folder: folder
                    .strip_prefix(root)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                files: parts.values().map(|(p, _)| p.display().to_string()).collect(),
                parts_found: parts.len() as u32,
                parts_total: total,
                complete: missing_parts.is_empty() && info.is_some(),
                missing_parts,
                size_bytes,
                info,
                info_error,
                name,
                hint: ModelHint::default(),
            };
            entry.hint = entry.compute_hint();
            entry
        })
        .collect();
    // Real models first, then projectors; alphabetical.
    models.sort_by(|a, b| (a.is_mmproj, &a.folder, &a.name).cmp(&(b.is_mmproj, &b.folder, &b.name)));
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_names() {
        assert_eq!(
            parse_split("Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002"),
            Some(("Qwen4-35B-A3B-UD-Q4_K_M", 1, 2))
        );
        assert_eq!(parse_split("model-00002-of-00002"), Some(("model", 2, 2)));
        assert_eq!(parse_split("model-00003-of-00002"), None);
        assert_eq!(parse_split("model-1-of-2"), None);
        assert_eq!(parse_split("Qwen4-35B-A3B-UD-Q4_K_M"), None);
    }

    #[test]
    fn quant_names() {
        assert_eq!(parse_quant("Qwen4-35B-A3B-UD-Q4_K_M").as_deref(), Some("UD-Q4_K_M"));
        assert_eq!(parse_quant("Qwen4-35B-A3B-UD-Q5_K_XL").as_deref(), Some("UD-Q5_K_XL"));
        assert_eq!(parse_quant("gemma-3-12b-it-IQ4_XS").as_deref(), Some("IQ4_XS"));
        assert_eq!(parse_quant("model.Q8_0").as_deref(), Some("Q8_0"));
        assert_eq!(parse_quant("mmproj-F16").as_deref(), Some("F16"));
        assert_eq!(parse_quant("Qwen4-35B-A3B"), None);
    }

    #[test]
    fn moe_from_name() {
        assert!(looks_moe("Qwen4-35B-A3B-UD-Q4_K_M"));
        assert!(looks_moe("model-30B-A3.5B"));
        assert!(!looks_moe("Llama-3.1-8B-Instruct"));
        assert!(!looks_moe("AB-test"));
    }

    #[test]
    fn scan_groups_parts_and_reads_metadata() {
        let root = std::env::temp_dir().join(format!("llmix-scan-{}", std::process::id()));
        let sub = root.join("unsloth").join("Qwen4");
        std::fs::create_dir_all(&sub).unwrap();
        let header = gguf::tests::qwen_moe_header();
        std::fs::write(sub.join("Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf"), &header).unwrap();
        std::fs::write(sub.join("Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf"), [0u8; 100]).unwrap();
        // incomplete split model: part 2 of 3 only
        std::fs::write(root.join("Broken-Q8_0-00002-of-00003.gguf"), [0u8; 10]).unwrap();
        std::fs::write(root.join("mmproj-F16.gguf"), b"not a gguf").unwrap();
        std::fs::write(root.join("readme.txt"), b"x").unwrap();

        let models = scan(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(models.len(), 3, "{models:#?}");
        let broken = models.iter().find(|m| m.name == "Broken-Q8_0").unwrap();
        assert!(!broken.complete);
        assert_eq!(broken.missing_parts, [1, 3]);

        let qwen = models.iter().find(|m| m.name.starts_with("Qwen4")).unwrap();
        assert!(qwen.complete);
        assert_eq!((qwen.parts_found, qwen.parts_total), (2, 2));
        assert!(qwen.path.ends_with("00001-of-00002.gguf"));
        assert_eq!(qwen.size_bytes, header.len() as u64 + 100);
        assert_eq!(qwen.quant.as_deref(), Some("UD-Q4_K_M"));
        assert_eq!(qwen.folder, Path::new("unsloth").join("Qwen4").display().to_string());
        let hint = &qwen.hint;
        assert!(hint.is_moe);
        assert_eq!(hint.n_layers, Some(48));

        let mmproj = models.last().unwrap();
        assert!(mmproj.is_mmproj);
        assert!(mmproj.info_error.is_some());
    }
}
