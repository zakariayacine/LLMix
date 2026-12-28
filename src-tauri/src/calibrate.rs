//! Automatic settings ("normal" mode): llama-server parameters computed from the
//! detected hardware and the model's own metadata, so the user has nothing to tune.
//!
//! Rules, in order of importance:
//! 1. Never run out of VRAM: what goes on the GPU is sized from the VRAM free *now*.
//! 2. Fast (re)start: memory-mapped loading when the model fits in RAM, so a restart
//!    reuses the Windows file cache instead of reading the disk again.
//! 3. Speed: MoE experts in RAM with a GPU expert cache sized to the VRAM left, KV
//!    cache in q8_0, speculative decoding with the model's built-in MTP layers.
//!
//! When the engine refuses a setting (crash at load), [fallbacks] gives safer variants.

use serde::Serialize;

use crate::engine::VramEstimate;
use crate::hw::{self, HardwareInfo, ModelHint, NGL_ALL};
use crate::profiles::Params;

/// Pseudo profile id for the automatic settings.
pub const AUTO_ID: &str = "auto";
pub const AUTO_NAME: &str = "Automatique";

/// GPU expert cache bounds (MiB): below the minimum it is not worth it.
const MOE_CACHE_MIN_MB: i64 = 256;
const MOE_CACHE_MAX_MB: i64 = 4096;

/// Context sizes tried with the engine's own memory estimate, largest first.
/// 128k is the ceiling: enough for agents, and beyond it prompts take very long to read.
const CTX_TIERS: [u32; 8] = [131_072, 98_304, 65_536, 49_152, 32_768, 16_384, 8_192, 4_096];
/// Up to this context size, more context is worth losing the expert cache.
const CTX_BEFORE_CACHE: u32 = 32_768;
/// Fixed part of the draft-mtp overhead (MiB); the rest follows the main context.
const MTP_BASE_MB: u64 = 100;

#[derive(Debug, Clone, Serialize)]
pub struct AutoSettings {
    pub params: Params,
    /// Why each choice was made (French, shown in the UI).
    pub notes: Vec<String>,
}

pub fn auto_settings(hw: &HardwareInfo, model: &ModelHint) -> AutoSettings {
    let s = hw::suggest(hw, model);
    let mut notes = s.notes.clone();
    let mut p = Params {
        threads: Some(s.threads),
        ctx: Some(s.ctx),
        cpu_moe: s.cpu_moe,
        ngl: (s.ngl != NGL_ALL || !s.cpu_moe).then_some(s.ngl),
        parallel: 1,
        cache_type_k: Some("q8_0".into()),
        cache_type_v: Some("q8_0".into()),
        ..Params::default()
    };

    // Explicit layer placement: llama.cpp's own fitting would undo our choices.
    if hw.main_gpu().is_some() {
        p.fit = Some("off".into());
    }
    // Smaller micro-batches leave VRAM for the expert cache on MoE models.
    p.ubatch = Some(if s.cpu_moe { 256 } else { 512 });

    // Loading: memory-map when the whole model fits in RAM next to the system,
    // so the next start maps pages already in the Windows file cache.
    let size = model.size_mb.unwrap_or(0);
    let ram_free_for_model = hw.ram_total_mb.saturating_sub(hw::suggest::RAM_RESERVE_MB);
    if size > 0 && size <= ram_free_for_model {
        p.load_mode = Some("mmap".into());
        notes.push(format!(
            "Chargement mmap : le modèle ({:.1} Go) tient en RAM, un redémarrage réutilise le cache de Windows.",
            size as f64 / 1024.0
        ));
    } else if size > 0 {
        notes.push("Modèle plus gros que la RAM disponible : chargement standard.".into());
    }

    // MoE expert cache on the GPU with whatever VRAM is left.
    if s.cpu_moe
        && let Some(gpu) = hw.main_gpu()
    {
        let left = hw::vram_usable_mb(gpu)
            - hw::suggest::COMPUTE_BUFFER_MB as i64
            - (size as f64 * hw::suggest::MOE_GPU_SHARE) as i64
            - hw::kv_mb(model, s.ctx) as i64;
        let cache = (left.min(MOE_CACHE_MAX_MB) / 64) * 64;
        if cache >= MOE_CACHE_MIN_MB {
            p.moe_cache_mib = Some(cache as u32);
            p.moe_cache_cpu_share = Some(0.9);
            notes.push(cache_note(cache));
        }
    }

    if model.has_mtp {
        p.spec_type = Some("draft-mtp".into());
        p.spec_draft_n_max = Some(2);
        notes.push("Couches MTP intégrées au modèle : décodage spéculatif draft-mtp (2 tokens).".into());
    }

    AutoSettings { params: p, notes }
}

/// Arguments sets to measure with the engine, largest context first. Empty when the
/// measure does not apply (no GPU, or a dense model only partly on the GPU).
pub fn candidates(auto: &AutoSettings, hw: &HardwareInfo, model: &ModelHint) -> Vec<Params> {
    let p = &auto.params;
    let whole = p.cpu_moe || p.ngl == Some(NGL_ALL);
    if hw.main_gpu().is_none() || !whole || model.size_mb.is_none() {
        return Vec::new();
    }
    let max = model.context_length.unwrap_or(CTX_TIERS[5] as u64);
    CTX_TIERS
        .iter()
        .filter(|&&c| c as u64 <= max)
        .map(|&c| Params {
            ctx: Some(c),
            // Not known to the estimate tool, or sized afterwards from the result.
            moe_cache_mib: None,
            moe_cache_cpu_share: None,
            spec_type: None,
            spec_draft_n_max: None,
            fit: None,
            ..p.clone()
        })
        .collect()
}

/// Settings with context `ctx` if its measured need fits in the free VRAM.
pub fn with_estimate(auto: &AutoSettings, hw: &HardwareInfo, ctx: u32, est: VramEstimate) -> Option<AutoSettings> {
    let mut need = est.model + est.context + est.compute;
    if auto.params.spec_type.is_some() {
        // The MTP layers run in a context of their own (about 380 MiB measured at 16k).
        need += MTP_BASE_MB + est.compute + est.context / 8;
    }
    let left = hw::vram_usable_mb(hw.main_gpu()?) - need as i64;
    let cache = (left.min(MOE_CACHE_MAX_MB) / 64) * 64;
    let has_cache = auto.params.cpu_moe && cache >= MOE_CACHE_MIN_MB;
    if left < 0 || (auto.params.cpu_moe && !has_cache && ctx > CTX_BEFORE_CACHE) {
        return None;
    }

    let mut out = auto.clone();
    out.params.ctx = Some(ctx);
    out.params.moe_cache_mib = has_cache.then_some(cache as u32);
    out.params.moe_cache_cpu_share = has_cache.then_some(0.9);
    out.notes.retain(|n| !n.starts_with(CACHE_NOTE) && !n.starts_with("VRAM très juste"));
    out.notes.push(format!("Contexte de {ctx} tokens : {need} Mo de VRAM nécessaires d'après le moteur."));
    if has_cache {
        out.notes.push(cache_note(cache));
    }
    Some(out)
}

const CACHE_NOTE: &str = "Cache GPU des experts MoE";

fn cache_note(mb: i64) -> String {
    format!("{CACHE_NOTE} : {mb} Mo (VRAM restante).")
}

/// Safer variants tried in order when the automatic settings fail to load.
pub fn fallbacks(p: &Params) -> Vec<(Params, &'static str)> {
    let mut out = Vec::new();
    let mut cur = p.clone();
    if cur.spec_type.is_some() {
        cur.spec_type = None;
        cur.spec_draft_n_max = None;
        out.push((cur.clone(), "sans décodage spéculatif"));
    }
    if cur.moe_cache_mib.is_some() {
        cur.moe_cache_mib = None;
        cur.moe_cache_cpu_share = None;
        out.push((cur.clone(), "sans cache GPU des experts"));
    }
    if let Some(c) = cur.ctx.filter(|&c| c > 4096) {
        cur.ctx = Some(c / 2);
        cur.load_mode = None;
        out.push((cur.clone(), "contexte réduit, chargement standard"));
        if c / 2 > 16_384 {
            cur.ctx = Some(16_384);
            out.push((cur.clone(), "contexte de 16 384 tokens"));
        }
    }
    out
}

/// Drop the settings whose flag the installed llama-server does not know.
pub fn strip_unknown(p: &mut Params, unknown: &[String]) {
    for flag in unknown {
        match flag.as_str() {
            "--moe-cache-mib" | "--moe-cache-cpu-share" => {
                p.moe_cache_mib = None;
                p.moe_cache_cpu_share = None;
            }
            "--spec-type" | "--spec-draft-n-max" => {
                p.spec_type = None;
                p.spec_draft_n_max = None;
            }
            "-lm" => p.load_mode = None,
            "-fit" => p.fit = None,
            "--cpu-moe" => p.cpu_moe = false,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::GpuInfo;

    fn machine(vram_free: u64) -> HardwareInfo {
        HardwareInfo {
            cpu_name: "test".into(),
            cpu_physical_cores: 24,
            cpu_performance_cores: Some(8),
            cpu_logical_cores: 32,
            ram_total_mb: 65536,
            ram_available_mb: 50000,
            gpus: vec![GpuInfo {
                index: 0,
                name: "RTX 3070 Ti".into(),
                vram_total_mb: 8192,
                vram_used_mb: 8192 - vram_free,
                vram_free_mb: vram_free,
                compute_capability: Some("8.6".into()),
            }],
            driver_version: None,
            cuda_driver_version: None,
            nvml_error: None,
        }
    }

    fn qwen_moe() -> ModelHint {
        ModelHint {
            size_mb: Some(33_500),
            n_layers: Some(41),
            is_moe: true,
            kv_bytes_per_token: Some(12_000),
            context_length: Some(1_048_576),
            has_mtp: true,
        }
    }

    #[test]
    fn moe_model_on_8gb_gets_the_reference_shape() {
        let a = auto_settings(&machine(7000), &qwen_moe());
        let p = &a.params;
        assert!(p.cpu_moe);
        assert_eq!(p.threads, Some(8));
        assert_eq!(p.ctx, Some(16384));
        assert_eq!(p.ubatch, Some(256));
        assert_eq!(p.fit.as_deref(), Some("off"));
        assert_eq!(p.load_mode.as_deref(), Some("mmap"), "fits in 64 GB of RAM");
        assert_eq!(p.spec_type.as_deref(), Some("draft-mtp"));
        let cache = p.moe_cache_mib.expect("VRAM left for the expert cache");
        assert!((256..=4096).contains(&cache) && cache.is_multiple_of(64), "{cache}");
        assert!(p.check().0.is_empty(), "{:?}", p.check().0);
    }

    /// Values printed by llama-fit-params for the real Qwen4-35B-A3B Q4_K_M.
    const EST_128K: VramEstimate = VramEstimate { model: 2423, context: 1768, compute: 507 };

    #[test]
    fn measured_need_unlocks_a_128k_context_on_8gb() {
        let hw = machine(6300);
        let auto = auto_settings(&hw, &qwen_moe());
        let c = candidates(&auto, &hw, &qwen_moe());
        assert_eq!(c[0].ctx, Some(131_072));
        assert!(c.iter().all(|p| p.spec_type.is_none() && p.moe_cache_mib.is_none()));
        let a = with_estimate(&auto, &hw, 131_072, EST_128K).expect("fits");
        assert_eq!(a.params.ctx, Some(131_072));
        let cache = a.params.moe_cache_mib.expect("room for the expert cache");
        assert!((256..=640).contains(&cache), "{cache}");
        assert_eq!(a.params.spec_type.as_deref(), Some("draft-mtp"));
        assert_eq!(a.notes.iter().filter(|n| n.starts_with(CACHE_NOTE)).count(), 1);
        assert_eq!(fallbacks(&a.params).last().unwrap().0.ctx, Some(16_384));
    }

    #[test]
    fn large_context_is_refused_when_vram_is_busy() {
        let hw = machine(5000);
        let auto = auto_settings(&hw, &qwen_moe());
        assert!(with_estimate(&auto, &hw, 131_072, EST_128K).is_none());
    }

    #[test]
    fn candidates_respect_training_context_and_partial_offload() {
        let hw = machine(7000);
        let small = ModelHint { context_length: Some(40_000), ..qwen_moe() };
        assert_eq!(candidates(&auto_settings(&hw, &small), &hw, &small)[0].ctx, Some(32_768));
        let dense = ModelHint { size_mb: Some(16_000), n_layers: Some(40), ..Default::default() };
        assert!(candidates(&auto_settings(&hw, &dense), &hw, &dense).is_empty());
    }

    #[test]
    fn little_vram_means_no_expert_cache() {
        let a = auto_settings(&machine(2500), &qwen_moe());
        assert_eq!(a.params.moe_cache_mib, None);
    }

    #[test]
    fn model_bigger_than_ram_is_not_mmapped() {
        let big = ModelHint { size_mb: Some(70_000), ..qwen_moe() };
        assert_eq!(auto_settings(&machine(7000), &big).params.load_mode, None);
    }

    #[test]
    fn fallbacks_drop_risky_settings_step_by_step() {
        let a = auto_settings(&machine(7000), &qwen_moe());
        let f = fallbacks(&a.params);
        assert_eq!(f.len(), 3);
        assert_eq!(f[0].0.spec_type, None);
        assert!(f[0].0.moe_cache_mib.is_some());
        assert_eq!(f[1].0.moe_cache_mib, None);
        assert_eq!(f[2].0.ctx, Some(8192));
    }

    #[test]
    fn unknown_flags_are_removed() {
        let mut p = auto_settings(&machine(7000), &qwen_moe()).params;
        strip_unknown(&mut p, &["--moe-cache-mib".into(), "--spec-type".into()]);
        assert_eq!((p.moe_cache_mib, p.spec_type), (None, None));
    }
}
