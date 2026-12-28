//! Heuristics that turn a hardware snapshot (+ optional model info) into
//! starting values for `-t`, `-ngl`, `-c` and `--cpu-moe`.
//!
//! These are starting points, not guarantees: the user can override everything,
//! and the built-in benchmark is the source of truth.

use serde::{Deserialize, Serialize};

use super::HardwareInfo;

/// `-ngl` value meaning "offload every layer".
pub const NGL_ALL: u32 = 999;

/// VRAM kept free for the Windows desktop, CUDA context and driver.
pub(crate) const VRAM_RESERVE_MB: u64 = 600;
/// Margin kept on top of what is currently free (VRAM usage fluctuates).
pub(crate) const VRAM_FREE_MARGIN_MB: u64 = 300;
/// llama.cpp compute buffers (scales with -ub; 256-512 → ~1-1.5 GB).
pub(crate) const COMPUTE_BUFFER_MB: u64 = 1500;
/// KV cache cost per 1024 tokens with q8_0 K/V on a modern GQA model (conservative).
const KV_MB_PER_1K_CTX: u64 = 64;
/// Share of an MoE model's weights that stays on GPU with --cpu-moe
/// (attention, shared experts, embeddings). Conservative upper bound.
pub(crate) const MOE_GPU_SHARE: f64 = 0.12;
/// Context sizes tried, largest first. 16k is the ceiling for these rough estimates:
/// `calibrate` goes higher when the engine itself measures the memory needed.
const CTX_TIERS: [u32; 3] = [16384, 8192, 4096];
/// RAM kept for Windows + other apps.
pub(crate) const RAM_RESERVE_MB: u64 = 6144;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModelHint {
    /// Total size of all GGUF parts, in MiB.
    pub size_mb: Option<u64>,
    /// Number of transformer blocks (from GGUF metadata), if known.
    pub n_layers: Option<u32>,
    /// Mixture-of-Experts model (e.g. "...-A3B").
    pub is_moe: bool,
    /// KV-cache bytes per token with q8_0 K/V, computed from GGUF attention geometry.
    #[serde(default)]
    pub kv_bytes_per_token: Option<u64>,
    /// Training context length: no point suggesting more.
    #[serde(default)]
    pub context_length: Option<u64>,
    /// Built-in MTP layers: speculative decoding without a draft model.
    #[serde(default)]
    pub has_mtp: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub threads: u32,
    pub ngl: u32,
    pub cpu_moe: bool,
    pub ctx: u32,
    /// Human-readable explanations (French, shown in the UI).
    pub notes: Vec<String>,
}

/// Chooses `-c` from a VRAM budget, using the model's KV geometry when known.
struct CtxPicker {
    kv_mb_per_1k: u64,
    tiers: Vec<u32>,
}

impl CtxPicker {
    fn new(model: &ModelHint) -> Self {
        let kv_mb_per_1k = model
            .kv_bytes_per_token
            .map(|b| (b * 1024).div_ceil(1024 * 1024).max(1))
            .unwrap_or(KV_MB_PER_1K_CTX);
        let max = model.context_length.map_or(u32::MAX, |c| c.min(u32::MAX as u64) as u32);
        let mut tiers: Vec<u32> = CTX_TIERS.iter().copied().filter(|&c| c <= max).collect();
        if tiers.is_empty() {
            tiers.push(max.max(512));
        }
        Self { kv_mb_per_1k, tiers }
    }

    fn kv_mb(&self, ctx: u32) -> u64 {
        (ctx as u64).div_ceil(1024) * self.kv_mb_per_1k
    }

    /// Largest tier whose KV cache fits in `budget_mb`, or the smallest tier.
    fn pick(&self, budget_mb: i64) -> (u32, bool) {
        for &c in &self.tiers {
            if budget_mb >= self.kv_mb(c) as i64 {
                return (c, true);
            }
        }
        (*self.tiers.last().unwrap(), false)
    }
}

/// KV-cache size (MiB) of model for ctx tokens with q8_0 K/V.
pub fn kv_mb(model: &ModelHint, ctx: u32) -> u64 {
    CtxPicker::new(model).kv_mb(ctx)
}

/// VRAM usable for llama-server on gpu right now (free minus margins), in MiB.
pub fn vram_usable_mb(gpu: &super::GpuInfo) -> i64 {
    gpu.vram_total_mb
        .saturating_sub(VRAM_RESERVE_MB)
        .min(gpu.vram_free_mb.saturating_sub(VRAM_FREE_MARGIN_MB)) as i64
}

pub fn suggest(hw: &HardwareInfo, model: &ModelHint) -> Suggestion {
    let mut notes = Vec::new();
    // llama.cpp scales best on physical cores; hyper-threads hurt token generation,
    // and on hybrid CPUs the slow E-cores stall the P-cores at each sync point.
    let threads = match hw.cpu_performance_cores {
        Some(p) if p > 0 => {
            notes.push(format!(
                "-t {p} : CPU hybride, P-cores uniquement ({} E-cores ignorés).",
                hw.cpu_physical_cores.saturating_sub(p)
            ));
            p
        }
        _ => {
            let t = hw.cpu_physical_cores.max(1);
            notes.push(format!("-t {t} : un thread par cœur physique."));
            t
        }
    };

    let cp = CtxPicker::new(model);
    let ram_usable = hw.ram_total_mb.saturating_sub(RAM_RESERVE_MB);

    let Some(gpu) = hw.main_gpu() else {
        let (ctx, _) = cp.pick(ram_usable as i64 - model.size_mb.unwrap_or(0) as i64);
        notes.push("Aucun GPU NVIDIA détecté : exécution 100 % CPU (-ngl 0).".into());
        return Suggestion { threads, ngl: 0, cpu_moe: false, ctx, notes };
    };

    // What is really free now (desktop, browser…) minus a small margin, capped by total - reserve.
    let usable = vram_usable_mb(gpu);
    if gpu.vram_used_mb > VRAM_RESERVE_MB {
        notes.push(format!(
            "{} Mo de VRAM déjà utilisés par d'autres applications, pris en compte.",
            gpu.vram_used_mb
        ));
    }
    let compute = COMPUTE_BUFFER_MB as i64;

    let Some(size) = model.size_mb.map(|s| s as i64) else {
        let (ctx, _) = cp.pick(usable - compute - usable / 2);
        notes.push("Modèle non choisi : valeurs génériques, à affiner après sélection.".into());
        return Suggestion { threads, ngl: NGL_ALL, cpu_moe: false, ctx, notes };
    };

    if size as u64 > ram_usable + gpu.vram_total_mb {
        notes.push(format!(
            "Attention : le modèle ({size} Mo) dépasse RAM + VRAM disponibles, le système va paginer."
        ));
    }

    // 1. Whole model on GPU?
    let (ctx_full, fits_full) = cp.pick(usable - compute - size);
    if fits_full {
        notes.push(format!("Le modèle tient entièrement en VRAM ({} Mo) : -ngl {NGL_ALL}.", gpu.vram_total_mb));
        return Suggestion { threads, ngl: NGL_ALL, cpu_moe: false, ctx: ctx_full, notes };
    }

    // 2. MoE: keep experts in RAM, everything else on GPU.
    if model.is_moe {
        let gpu_weights = (size as f64 * MOE_GPU_SHARE) as i64;
        let (ctx, ok) = cp.pick(usable - compute - gpu_weights);
        notes.push(
            "Modèle MoE trop gros pour la VRAM : --cpu-moe (experts en RAM, attention sur GPU).".into(),
        );
        if !ok {
            notes.push(format!("VRAM très juste : contexte réduit à {ctx}, baisser -ub si OOM."));
        }
        return Suggestion { threads, ngl: NGL_ALL, cpu_moe: true, ctx, notes };
    }

    // 3. Dense model: partial offload, proportional to the VRAM left after KV.
    let (ctx, _) = cp.pick((usable - compute) / 4);
    let budget = (usable - compute - cp.kv_mb(ctx) as i64).max(0);
    let ngl = match model.n_layers {
        Some(n) if n > 0 => {
            let per_layer = (size / n as i64).max(1);
            ((budget / per_layer) as u32).min(n)
        }
        _ => {
            notes.push("Nombre de couches inconnu : -ngl 0 par défaut, à augmenter à la main.".into());
            0
        }
    };
    notes.push(format!("Modèle dense trop gros pour la VRAM : déchargement partiel (-ngl {ngl})."));
    Suggestion { threads, ngl, cpu_moe: false, ctx, notes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::GpuInfo;

    fn hw(vram_mb: Option<u64>, ram_mb: u64, cores: u32) -> HardwareInfo {
        HardwareInfo {
            cpu_name: "Test CPU".into(),
            cpu_physical_cores: cores,
            cpu_performance_cores: None,
            cpu_logical_cores: cores * 2,
            ram_total_mb: ram_mb,
            ram_available_mb: ram_mb / 2,
            gpus: vram_mb
                .map(|v| {
                    vec![GpuInfo {
                        index: 0,
                        name: "Test GPU".into(),
                        vram_total_mb: v,
                        vram_used_mb: 0,
                        vram_free_mb: v,
                        compute_capability: Some("8.6".into()),
                    }]
                })
                .unwrap_or_default(),
            driver_version: None,
            cuda_driver_version: None,
            nvml_error: None,
        }
    }

    // Qwen 35B-A3B UD-Q4_K_M is ~21 GB.
    const QWEN_MOE: ModelHint = ModelHint { size_mb: Some(21_500), n_layers: Some(48), is_moe: true, kv_bytes_per_token: None, context_length: None, has_mtp: false };

    #[test]
    fn rtx_3070ti_moe_matches_reference_profile() {
        let s = suggest(&hw(Some(8192), 65536, 8), &QWEN_MOE);
        assert_eq!(s.threads, 8);
        assert_eq!(s.ngl, NGL_ALL);
        assert!(s.cpu_moe);
        assert_eq!(s.ctx, 16384);
    }

    #[test]
    fn four_gb_moe_reduces_context() {
        let s = suggest(&hw(Some(4096), 32768, 6), &QWEN_MOE);
        assert!(s.cpu_moe);
        assert!(s.ctx < 16384, "ctx was {}", s.ctx);
    }

    #[test]
    fn small_model_fits_fully_on_gpu() {
        let m = ModelHint { size_mb: Some(4_500), n_layers: Some(32), is_moe: false, kv_bytes_per_token: None, context_length: None, has_mtp: false };
        let s = suggest(&hw(Some(8192), 65536, 8), &m);
        assert_eq!(s.ngl, NGL_ALL);
        assert!(!s.cpu_moe);
    }

    #[test]
    fn dense_model_partial_offload() {
        let m = ModelHint { size_mb: Some(16_000), n_layers: Some(40), is_moe: false, kv_bytes_per_token: None, context_length: None, has_mtp: false };
        let s = suggest(&hw(Some(8192), 65536, 8), &m);
        assert!(!s.cpu_moe);
        assert!(s.ngl > 0 && s.ngl < 40, "ngl was {}", s.ngl);
    }

    #[test]
    fn no_gpu_means_cpu_only() {
        let s = suggest(&hw(None, 65536, 8), &QWEN_MOE);
        assert_eq!(s.ngl, 0);
        assert!(!s.cpu_moe);
    }

    /// i9-14900K: 8 P + 16 E cores, 2 GB of VRAM already used by the desktop.
    #[test]
    fn hybrid_cpu_and_busy_vram_like_dev_machine() {
        let mut h = hw(Some(8192), 65536, 24);
        h.cpu_performance_cores = Some(8);
        h.gpus[0].vram_used_mb = 1968;
        h.gpus[0].vram_free_mb = 8192 - 1968;
        let s = suggest(&h, &QWEN_MOE);
        assert_eq!(s.threads, 8);
        assert!(s.cpu_moe);
        assert_eq!(s.ctx, 16384);
    }

    #[test]
    fn busy_vram_shrinks_context() {
        let mut h = hw(Some(8192), 65536, 8);
        h.gpus[0].vram_used_mb = 4500;
        h.gpus[0].vram_free_mb = 8192 - 4500;
        let s = suggest(&h, &QWEN_MOE);
        assert!(s.ctx < 16384, "ctx was {}", s.ctx);
    }

    /// Values read from the real unsloth Qwen4-35B-A3B UD-Q4_K_M header (2 parts, 32.8 GB),
    /// on the dev machine (8 P-cores, 2 GB of VRAM already used).
    #[test]
    fn real_qwen4_q4_on_dev_machine() {
        let m = ModelHint {
            size_mb: Some(33_560),
            n_layers: Some(41),
            is_moe: true,
            kv_bytes_per_token: Some(11_968),
            context_length: Some(1_048_576),
            has_mtp: true,
        };
        let mut h = hw(Some(8192), 65536, 24);
        h.cpu_performance_cores = Some(8);
        h.gpus[0].vram_used_mb = 1968;
        h.gpus[0].vram_free_mb = 8192 - 1968;
        let s = suggest(&h, &m);
        assert_eq!((s.threads, s.ngl, s.cpu_moe, s.ctx), (8, NGL_ALL, true, 16384));
    }

    #[test]
    fn context_capped_by_training_length() {
        let m = ModelHint { size_mb: Some(2_000), context_length: Some(8192), ..Default::default() };
        let s = suggest(&hw(Some(8192), 65536, 8), &m);
        assert_eq!(s.ctx, 8192);
        let tiny = ModelHint { size_mb: Some(500), context_length: Some(2048), ..Default::default() };
        assert_eq!(suggest(&hw(Some(8192), 65536, 8), &tiny).ctx, 2048);
    }

    #[test]
    fn heavy_kv_model_gets_smaller_context() {
        // Old-style MHA model: ~0.5 MiB/token ? 16k ctx would need 8 GB of KV.
        let m = ModelHint {
            size_mb: Some(4_000),
            n_layers: Some(32),
            kv_bytes_per_token: Some(557_056),
            ..Default::default()
        };
        let s = suggest(&hw(Some(8192), 65536, 8), &m);
        assert!(s.ctx < 16384, "ctx was {}", s.ctx);
    }

    #[test]
    fn threads_use_physical_cores() {
        let s = suggest(&hw(Some(8192), 65536, 12), &ModelHint::default());
        assert_eq!(s.threads, 12);
    }
}
