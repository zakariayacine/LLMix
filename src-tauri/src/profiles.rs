//! Launch profiles: typed llama-server parameters + free-form extra arguments.
//!
//! A parameter left at `None` / `false` is not passed, so llama-server's own default applies.
//! `--host`, `--port` and other gateway-controlled flags are added by the process manager.

use serde::{Deserialize, Serialize};

use crate::engine::flags::split_args;
use crate::hw::{Suggestion, NGL_ALL};

pub const KV_TYPES: [&str; 10] =
    ["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"];
pub const SPEC_TYPES: [&str; 13] = [
    "none", "draft-simple", "draft-eagle3", "draft-mtp", "draft-dflash", "draft-dspark",
    "draft-dflash2", "draft-lilicorr", "ngram-simple", "ngram-map-k", "ngram-map-k4v",
    "ngram-mod", "ngram-cache",
];
/// `-lm` values of llama-server.
pub const LOAD_MODES: [&str; 6] = ["auto", "none", "mmap", "mlock", "mmap+mlock", "dio"];
/// Spec types that need a separate draft model file (`-md`).
const SPEC_NEEDS_DRAFT: [&str; 6] =
    ["draft-simple", "draft-eagle3", "draft-dflash", "draft-dspark", "draft-dflash2", "draft-lilicorr"];
/// Flags owned by LLMix (process manager / gateway): refused in extra args.
const RESERVED: [&str; 12] = [
    "-m", "--model", "--host", "--port", "--api-key", "--api-key-file", "-np", "--parallel", "--ui", "--webui", "-a", "--alias",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    /// -c
    pub ctx: Option<u32>,
    /// -t ; None = automatic (P-cores / physical cores)
    pub threads: Option<u32>,
    /// -ngl ; 999 = all layers
    pub ngl: Option<u32>,
    /// -b
    pub batch: Option<u32>,
    /// -ub
    pub ubatch: Option<u32>,
    /// -np ; LLMix serves one request at a time, 1 is recommended
    pub parallel: u32,
    /// -ctk / -ctv
    pub cache_type_k: Option<String>,
    pub cache_type_v: Option<String>,
    /// -fa on|off|auto
    pub flash_attn: Option<String>,
    /// -lm auto|none|mmap|mlock|mmap+mlock|dio
    pub load_mode: Option<String>,
    /// -fit on|off
    pub fit: Option<String>,
    /// --mlock
    pub mlock: bool,
    /// --cpu-moe
    pub cpu_moe: bool,
    /// --n-cpu-moe N
    pub n_cpu_moe: Option<u32>,
    /// --moe-cache-mib N
    pub moe_cache_mib: Option<u32>,
    /// --moe-cache-cpu-share F (0..1)
    pub moe_cache_cpu_share: Option<f32>,
    /// --spec-type
    pub spec_type: Option<String>,
    /// --spec-draft-n-max N
    pub spec_draft_n_max: Option<u32>,
    /// -md FNAME (draft model for draft-* spec types other than mtp)
    pub draft_model: Option<String>,
    /// Anything else, appended verbatim (double quotes group words).
    pub extra_args: String,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            ctx: None,
            threads: None,
            ngl: None,
            batch: None,
            ubatch: None,
            parallel: 1,
            cache_type_k: None,
            cache_type_v: None,
            flash_attn: None,
            load_mode: None,
            fit: None,
            mlock: false,
            cpu_moe: false,
            n_cpu_moe: None,
            moe_cache_mib: None,
            moe_cache_cpu_share: None,
            spec_type: None,
            spec_draft_n_max: None,
            draft_model: None,
            extra_args: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Built-in profile key ("8gb", "4gb", "custom"): can be reset, not deleted.
    pub builtin: Option<String>,
    pub description: String,
    pub params: Params,
}

impl Params {
    /// Arguments for llama-server, without host/port. `auto_threads` replaces `threads: None`.
    /// Order follows the reference command so the preview reads naturally.
    pub fn to_args(&self, model: &str, auto_threads: u32) -> Vec<String> {
        let mut a: Vec<String> = vec!["-m".into(), model.into()];
        let mut push = |flag: &str, v: Option<String>| {
            if let Some(v) = v {
                a.push(flag.into());
                a.push(v);
            }
        };
        push("--n-cpu-moe", self.n_cpu_moe.map(|v| v.to_string()));
        push("--moe-cache-mib", self.moe_cache_mib.map(|v| v.to_string()));
        push("--moe-cache-cpu-share", self.moe_cache_cpu_share.map(|v| format!("{v}")));
        push("-lm", self.load_mode.clone());
        push("-ngl", self.ngl.map(|v| v.to_string()));
        push("-c", self.ctx.map(|v| v.to_string()));
        push("-b", self.batch.map(|v| v.to_string()));
        push("-ub", self.ubatch.map(|v| v.to_string()));
        push("-np", Some(self.parallel.max(1).to_string()));
        push("-fit", self.fit.clone());
        push("-fa", self.flash_attn.clone());
        push("-ctk", self.cache_type_k.clone());
        push("-ctv", self.cache_type_v.clone());
        push("-t", Some(self.threads.unwrap_or(auto_threads).max(1).to_string()));
        push("--spec-type", self.spec_type.clone());
        push("--spec-draft-n-max", self.spec_draft_n_max.map(|v| v.to_string()));
        push("-md", self.draft_model.clone());
        drop(push);
        if self.cpu_moe {
            // flag without value, inserted right after the model
            a.insert(2, "--cpu-moe".into());
        }
        if self.mlock {
            a.push("--mlock".into());
        }
        a.extend(split_args(&self.extra_args));
        a
    }

    /// Value errors (blocking) and warnings, independent of the installed engine.
    pub fn check(&self) -> (Vec<String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        let one_of = |name: &str, v: &Option<String>, allowed: &[&str], errors: &mut Vec<String>| {
            if let Some(v) = v
                && !allowed.contains(&v.as_str()) {
                    errors.push(format!("{name} : « {v} » invalide (attendu : {})", allowed.join(", ")));
                }
        };
        one_of("Cache K", &self.cache_type_k, &KV_TYPES, &mut errors);
        one_of("Cache V", &self.cache_type_v, &KV_TYPES, &mut errors);
        one_of("Flash attention", &self.flash_attn, &["on", "off", "auto"], &mut errors);
        one_of("Mode de chargement", &self.load_mode, &LOAD_MODES, &mut errors);
        one_of("Fit", &self.fit, &["on", "off"], &mut errors);
        one_of("Décodage spéculatif", &self.spec_type, &SPEC_TYPES, &mut errors);

        if let Some(c) = self.ctx
            && !(256..=1_048_576).contains(&c) {
                errors.push(format!("Contexte {c} hors limites (256 – 1 048 576)."));
            }
        if let (Some(b), Some(ub)) = (self.batch, self.ubatch)
            && ub > b {
                errors.push(format!("-ub ({ub}) doit être ≤ -b ({b})."));
            }
        if let Some(s) = self.moe_cache_cpu_share
            && !(0.0..=1.0).contains(&s) {
                errors.push(format!("Part CPU du cache MoE {s} hors de [0, 1]."));
            }
        if self.cpu_moe && self.n_cpu_moe.is_some() {
            warnings.push("--cpu-moe et --n-cpu-moe ensemble : --cpu-moe l'emporte.".into());
        }
        if self.parallel > 1 {
            warnings.push(format!(
                "-np {} : la passerelle n'envoie qu'une requête à la fois, les slots supplémentaires consomment de la VRAM pour rien.",
                self.parallel
            ));
        }
        if self.cache_type_v.as_deref().is_some_and(|v| v != "f16" && v != "f32" && v != "bf16")
            && self.flash_attn.as_deref() == Some("off")
        {
            errors.push("Un cache V quantifié nécessite la flash attention (-fa on ou auto).".into());
        }
        match self.spec_type.as_deref() {
            Some(t) if SPEC_NEEDS_DRAFT.contains(&t) && self.draft_model.is_none() => {
                errors.push(format!("--spec-type {t} nécessite un modèle de brouillon (-md)."));
            }
            Some("draft-mtp") if self.draft_model.is_some() => {
                warnings.push("draft-mtp utilise les couches MTP du modèle principal : -md est ignoré.".into());
            }
            _ => {}
        }
        if let Some(md) = &self.draft_model
            && !std::path::Path::new(md).is_file() {
                errors.push(format!("Modèle de brouillon introuvable : {md}"));
            }
        for tok in split_args(&self.extra_args) {
            let name = tok.split_once('=').map_or(tok.as_str(), |(n, _)| n);
            if RESERVED.contains(&name) {
                errors.push(format!("{name} est géré par LLMix, retirez-le des arguments libres."));
            }
        }
        (errors, warnings)
    }
}

/// Quote an argument for display (Windows command line style).
pub fn command_line(exe: &str, args: &[String]) -> String {
    std::iter::once(exe.to_string())
        .chain(args.iter().cloned())
        .map(|a| if a.is_empty() || a.contains(' ') { format!("\"{a}\"") } else { a })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn builtin(key: &str) -> Option<Profile> {
    let (name, description, params) = match key {
        // Reference: modelchief.com/resources/qwen-4-35b-low-vram (8 GB VRAM)
        "8gb" => (
            "8 Go VRAM",
            "Commande de référence pour Qwen4-35B-A3B sur 8 Go : experts MoE en RAM avec cache GPU, \
             KV q8_0, décodage spéculatif MTP.",
            Params {
                cpu_moe: true,
                moe_cache_mib: Some(1000),
                moe_cache_cpu_share: Some(0.9),
                load_mode: Some("none".into()),
                ctx: Some(16384),
                ubatch: Some(256),
                parallel: 1,
                fit: Some("off".into()),
                cache_type_k: Some("q8_0".into()),
                cache_type_v: Some("q8_0".into()),
                threads: Some(8),
                spec_type: Some("draft-mtp".into()),
                spec_draft_n_max: Some(2),
                ..Params::default()
            },
        ),
        "4gb" => (
            "4 Go VRAM",
            "Dérivé du profil 8 Go : cache MoE réduit, contexte 8k, micro-batch 128, sans décodage \
             spéculatif (économise la VRAM). Point de départ à valider au benchmark.",
            Params {
                cpu_moe: true,
                moe_cache_mib: Some(256),
                moe_cache_cpu_share: Some(0.9),
                load_mode: Some("none".into()),
                ctx: Some(8192),
                ubatch: Some(128),
                parallel: 1,
                fit: Some("off".into()),
                cache_type_k: Some("q8_0".into()),
                cache_type_v: Some("q8_0".into()),
                threads: None,
                ..Params::default()
            },
        ),
        "custom" => (
            "Perso",
            "Profil libre, initialisé avec les valeurs suggérées par la détection matérielle.",
            Params {
                load_mode: Some("none".into()),
                parallel: 1,
                cache_type_k: Some("q8_0".into()),
                cache_type_v: Some("q8_0".into()),
                ..Params::default()
            },
        ),
        _ => return None,
    };
    Some(Profile {
        id: key.into(),
        name: name.into(),
        builtin: Some(key.into()),
        description: description.into(),
        params,
    })
}

/// Apply hardware suggestions (threads, -ngl, -c, --cpu-moe) to a profile.
pub fn apply_suggestion(p: &mut Params, s: &Suggestion) {
    p.threads = Some(s.threads);
    p.ctx = Some(s.ctx);
    p.cpu_moe = s.cpu_moe;
    p.ngl = (s.ngl != NGL_ALL || !s.cpu_moe).then_some(s.ngl);
}

pub const BUILTIN_KEYS: [&str; 3] = ["8gb", "4gb", "custom"];

/// Add missing built-in profiles (first run, or after an upgrade adding one).
pub fn ensure_builtins(profiles: &mut Vec<Profile>, suggestion: impl FnOnce() -> Suggestion) {
    let mut suggestion = Some(suggestion);
    for (i, key) in BUILTIN_KEYS.iter().enumerate() {
        if profiles.iter().any(|p| p.builtin.as_deref() == Some(key)) {
            continue;
        }
        let mut p = builtin(key).unwrap();
        if *key == "custom"
            && let Some(f) = suggestion.take() {
                apply_suggestion(&mut p.params, &f());
            }
        profiles.insert(i.min(profiles.len()), p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFERENCE: &str = "-m Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf --cpu-moe --moe-cache-mib 1000 \
        --moe-cache-cpu-share 0.9 -lm none -c 16384 -ub 256 -np 1 -fit off -ctk q8_0 -ctv q8_0 -t 8 \
        --spec-type draft-mtp --spec-draft-n-max 2";

    #[test]
    fn builtin_8gb_matches_reference_command_exactly() {
        let p = builtin("8gb").unwrap();
        let args = p.params.to_args("Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf", 24);
        assert_eq!(args, split_args(REFERENCE));
        let (errors, warnings) = p.params.check();
        assert!(errors.is_empty() && warnings.is_empty(), "{errors:?} {warnings:?}");
    }

    #[test]
    fn builtins_are_valid() {
        for k in BUILTIN_KEYS {
            let (errors, _) = builtin(k).unwrap().params.check();
            assert!(errors.is_empty(), "{k}: {errors:?}");
        }
    }

    #[test]
    fn auto_threads_and_extra_args() {
        let p = Params { extra_args: r#"--no-warmup --alias "my model""#.into(), mlock: true, ..Params::default() };
        let args = p.to_args(r"E:\models\m.gguf", 8);
        assert_eq!(
            args,
            [r"-m", r"E:\models\m.gguf", "-np", "1", "-t", "8", "--mlock", "--no-warmup", "--alias", "my model"]
        );
    }

    #[test]
    fn command_line_quotes_spaces() {
        let cl = command_line(r"C:\a b\llama-server.exe", &["-m".into(), r"D:\My Models\x.gguf".into()]);
        assert_eq!(cl, r#""C:\a b\llama-server.exe" -m "D:\My Models\x.gguf""#);
    }

    #[test]
    fn value_checks() {
        let bad = Params {
            cache_type_k: Some("q9_9".into()),
            batch: Some(256),
            ubatch: Some(512),
            moe_cache_cpu_share: Some(1.5),
            spec_type: Some("draft-dflash".into()),
            extra_args: "--port 1234 --host=0.0.0.0".into(),
            ..Params::default()
        };
        let (errors, _) = bad.check();
        let joined = errors.join("\n");
        for needle in ["Cache K", "-ub (512)", "Part CPU", "-md", "--port", "--host"] {
            assert!(joined.contains(needle), "missing {needle} in {joined}");
        }
    }

    #[test]
    fn quantized_v_cache_needs_flash_attention() {
        let p = Params { cache_type_v: Some("q8_0".into()), flash_attn: Some("off".into()), ..Params::default() };
        assert!(!p.check().0.is_empty());
    }

    #[test]
    fn parallel_warning() {
        let p = Params { parallel: 4, ..Params::default() };
        assert!(!p.check().1.is_empty());
    }

    #[test]
    fn ensure_builtins_seeds_once_and_keeps_user_profiles() {
        let sugg = || Suggestion { threads: 8, ngl: NGL_ALL, cpu_moe: true, ctx: 16384, notes: vec![] };
        let mut list = vec![Profile {
            id: "custom-1".into(),
            name: "Mien".into(),
            builtin: None,
            description: String::new(),
            params: Params::default(),
        }];
        ensure_builtins(&mut list, sugg);
        let ids: Vec<&str> = list.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["8gb", "4gb", "custom", "custom-1"]);
        let custom = &list[2].params;
        assert_eq!((custom.threads, custom.ctx, custom.cpu_moe, custom.ngl), (Some(8), Some(16384), true, None));

        list[0].params.ctx = Some(4096); // user edit survives
        ensure_builtins(&mut list, || unreachable!());
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].params.ctx, Some(4096));
    }
}
