//! Minimal GGUF header reader: reads only the metadata key/values
//! (never the tensors), and keeps the few keys LLMix needs.
//!
//! Spec: https://github.com/ggml-org/ggml/blob/master/docs/gguf.md

use std::io::{self, BufReader, Read};
use std::path::Path;

use serde::Serialize;

const MAGIC: &[u8; 4] = b"GGUF";
/// Guard against corrupted headers asking for gigantic allocations.
const MAX_STRING: u64 = 1 << 24;
const MAX_KV: u64 = 1 << 20;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct GgufInfo {
    pub version: u32,
    pub architecture: Option<String>,
    pub name: Option<String>,
    /// `general.file_type` (llama_ftype), mapped to a label when known.
    pub file_type: Option<String>,
    pub block_count: Option<u32>,
    pub context_length: Option<u64>,
    pub embedding_length: Option<u64>,
    pub head_count: Option<u32>,
    pub head_count_kv: Option<u32>,
    pub key_length: Option<u32>,
    pub value_length: Option<u32>,
    pub expert_count: Option<u32>,
    pub expert_used_count: Option<u32>,
    /// Layers per full-attention layer in hybrid models (e.g. 4 → 1 in 4 layers has a KV cache).
    pub full_attention_interval: Option<u32>,
    /// `split.count` when the model is split in several files.
    pub split_count: Option<u32>,
    /// Built-in multi-token-prediction layers (`{arch}.nextn_predict_layers`): enables `--spec-type draft-mtp`.
    pub nextn_predict_layers: Option<u32>,
}

impl GgufInfo {
    pub fn is_moe(&self) -> bool {
        self.expert_count.unwrap_or(0) > 1
    }

    pub fn has_mtp(&self) -> bool {
        self.nextn_predict_layers.unwrap_or(0) > 0
    }

    /// KV-cache bytes per token for q8_0 K and V (≈ 1.0625 byte / element),
    /// or `None` when the attention geometry is unknown.
    pub fn kv_bytes_per_token_q8(&self) -> Option<u64> {
        let layers = self.block_count? as u64;
        let attn_layers = match self.full_attention_interval {
            Some(i) if i > 1 => layers.div_ceil(i as u64),
            _ => layers,
        };
        let kv_heads = self.head_count_kv.or(self.head_count)? as u64;
        let head_dim = self
            .embedding_length
            .zip(self.head_count)
            .map(|(e, h)| e / h.max(1) as u64);
        let k = self.key_length.map(u64::from).or(head_dim)?;
        let v = self.value_length.map(u64::from).or(head_dim)?;
        Some(attn_layers * kv_heads * (k + v) * 17 / 16)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum GgufError {
    #[error("pas un fichier GGUF")]
    BadMagic,
    #[error("version GGUF {0} non gérée")]
    Version(u32),
    #[error("en-tête GGUF corrompu : {0}")]
    Corrupt(&'static str),
    #[error(transparent)]
    Io(#[from] io::Error),
}

enum Value {
    U(u64),
    I(i64),
    Str(String),
    Other,
}

impl Value {
    fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::U(v) => Some(v),
            Value::I(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
    }
}

struct R<T: Read>(T);

impl<T: Read> R<T> {
    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut b = [0u8; N];
        self.0.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.bytes()?))
    }
    fn skip(&mut self, n: u64) -> io::Result<()> {
        let copied = io::copy(&mut (&mut self.0).take(n), &mut io::sink())?;
        if copied != n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
    fn string(&mut self) -> Result<String, GgufError> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(GgufError::Corrupt("chaîne trop longue"));
        }
        let mut buf = vec![0u8; len as usize];
        self.0.read_exact(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Fixed size in bytes of a scalar type, `None` for string / array.
    fn scalar_size(ty: u32) -> Result<Option<u64>, GgufError> {
        Ok(match ty {
            0 | 1 | 7 => Some(1),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            8 | 9 => None,
            _ => return Err(GgufError::Corrupt("type de valeur inconnu")),
        })
    }

    fn value(&mut self, ty: u32) -> Result<Value, GgufError> {
        Ok(match ty {
            0 => Value::U(self.bytes::<1>()?[0] as u64),
            1 => Value::I(self.bytes::<1>()?[0] as i8 as i64),
            2 => Value::U(u16::from_le_bytes(self.bytes()?) as u64),
            3 => Value::I(i16::from_le_bytes(self.bytes()?) as i64),
            4 => Value::U(self.u32()? as u64),
            5 => Value::I(i32::from_le_bytes(self.bytes()?) as i64),
            10 => Value::U(self.u64()?),
            11 => Value::I(i64::from_le_bytes(self.bytes()?)),
            8 => Value::Str(self.string()?),
            9 => {
                // Arrays (tokenizer vocab: ~150k strings) are skipped without allocating.
                let item_ty = self.u32()?;
                let len = self.u64()?;
                match Self::scalar_size(item_ty)? {
                    Some(sz) => self.skip(sz.checked_mul(len).ok_or(GgufError::Corrupt("tableau"))?)?,
                    None if item_ty == 8 => {
                        for _ in 0..len {
                            let l = self.u64()?;
                            if l > MAX_STRING {
                                return Err(GgufError::Corrupt("chaîne trop longue"));
                            }
                            self.skip(l)?;
                        }
                    }
                    None => return Err(GgufError::Corrupt("tableau imbriqué")),
                }
                Value::Other
            }
            _ => {
                let sz = Self::scalar_size(ty)?.unwrap_or(0);
                self.skip(sz)?;
                Value::Other
            }
        })
    }
}

/// llama_ftype → label (subset; unknown values are shown as numbers).
fn ftype_label(v: u64) -> String {
    match v {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        _ => return format!("type {v}"),
    }
    .to_string()
}

pub fn read_info(reader: impl Read) -> Result<GgufInfo, GgufError> {
    let mut r = R(reader);
    if &r.bytes::<4>()? != MAGIC {
        return Err(GgufError::BadMagic);
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(GgufError::Version(version));
    }
    let _tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if kv_count > MAX_KV {
        return Err(GgufError::Corrupt("trop de métadonnées"));
    }

    let mut info = GgufInfo { version, ..Default::default() };
    let mut pending: Vec<(String, Value)> = Vec::new();
    for _ in 0..kv_count {
        let key = r.string()?;
        let ty = r.u32()?;
        let val = r.value(ty)?;
        match key.as_str() {
            "general.architecture" => {
                if let Value::Str(s) = val {
                    info.architecture = Some(s);
                }
            }
            "general.name" => {
                if let Value::Str(s) = val {
                    info.name = Some(s);
                }
            }
            "general.file_type" => info.file_type = val.as_u64().map(ftype_label),
            "split.count" => info.split_count = val.as_u64().map(|v| v as u32),
            // Arch-specific keys ("qwen3moe.block_count") may come before general.architecture.
            k if k.contains('.') && !matches!(val, Value::Other) => pending.push((key, val)),
            _ => {}
        }
    }

    if let Some(arch) = info.architecture.clone() {
        let prefix = format!("{arch}.");
        for (k, v) in pending {
            let Some(name) = k.strip_prefix(&prefix) else { continue };
            let n = v.as_u64();
            match name {
                "block_count" => info.block_count = n.map(|v| v as u32),
                "context_length" => info.context_length = n,
                "embedding_length" => info.embedding_length = n,
                "attention.head_count" => info.head_count = n.map(|v| v as u32),
                "attention.head_count_kv" => info.head_count_kv = n.map(|v| v as u32),
                "attention.key_length" => info.key_length = n.map(|v| v as u32),
                "attention.value_length" => info.value_length = n.map(|v| v as u32),
                "expert_count" => info.expert_count = n.map(|v| v as u32),
                "expert_used_count" => info.expert_used_count = n.map(|v| v as u32),
                "full_attention_interval" => info.full_attention_interval = n.map(|v| v as u32),
                "nextn_predict_layers" => info.nextn_predict_layers = n.map(|v| v as u32),
                _ => {}
            }
        }
    }
    Ok(info)
}

pub fn read_file(path: &Path) -> Result<GgufInfo, GgufError> {
    // 256 KiB buffer: the header (incl. vocab) is a few MB, read sequentially.
    read_info(BufReader::with_capacity(256 * 1024, std::fs::File::open(path)?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a small GGUF v3 header in memory.
    pub struct Builder {
        kvs: Vec<u8>,
        n: u64,
    }

    impl Builder {
        pub fn new() -> Self {
            Self { kvs: Vec::new(), n: 0 }
        }
        fn key(&mut self, k: &str, ty: u32) {
            self.kvs.extend((k.len() as u64).to_le_bytes());
            self.kvs.extend(k.as_bytes());
            self.kvs.extend(ty.to_le_bytes());
            self.n += 1;
        }
        pub fn str(mut self, k: &str, v: &str) -> Self {
            self.key(k, 8);
            self.kvs.extend((v.len() as u64).to_le_bytes());
            self.kvs.extend(v.as_bytes());
            self
        }
        pub fn u32(mut self, k: &str, v: u32) -> Self {
            self.key(k, 4);
            self.kvs.extend(v.to_le_bytes());
            self
        }
        pub fn u64(mut self, k: &str, v: u64) -> Self {
            self.key(k, 10);
            self.kvs.extend(v.to_le_bytes());
            self
        }
        pub fn f32(mut self, k: &str, v: f32) -> Self {
            self.key(k, 6);
            self.kvs.extend(v.to_le_bytes());
            self
        }
        pub fn str_array(mut self, k: &str, items: &[&str]) -> Self {
            self.key(k, 9);
            self.kvs.extend(8u32.to_le_bytes());
            self.kvs.extend((items.len() as u64).to_le_bytes());
            for s in items {
                self.kvs.extend((s.len() as u64).to_le_bytes());
                self.kvs.extend(s.as_bytes());
            }
            self
        }
        pub fn i32_array(mut self, k: &str, items: &[i32]) -> Self {
            self.key(k, 9);
            self.kvs.extend(5u32.to_le_bytes());
            self.kvs.extend((items.len() as u64).to_le_bytes());
            for v in items {
                self.kvs.extend(v.to_le_bytes());
            }
            self
        }
        pub fn build(self) -> Vec<u8> {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out.extend(self.n.to_le_bytes());
            out.extend(self.kvs);
            out
        }
    }

    pub fn qwen_moe_header() -> Vec<u8> {
        Builder::new()
            // arch-specific key before general.architecture: must still be picked up
            .u32("qwen3moe.block_count", 48)
            .str("general.architecture", "qwen3moe")
            .str("general.name", "Qwen Test 35B A3B")
            .u32("general.file_type", 15)
            .u64("qwen3moe.context_length", 262_144)
            .u32("qwen3moe.embedding_length", 2048)
            .u32("qwen3moe.attention.head_count", 32)
            .u32("qwen3moe.attention.head_count_kv", 4)
            .u32("qwen3moe.attention.key_length", 128)
            .u32("qwen3moe.attention.value_length", 128)
            .u32("qwen3moe.expert_count", 128)
            .u32("qwen3moe.expert_used_count", 8)
            .f32("qwen3moe.rope.freq_base", 1e6)
            .str_array("tokenizer.ggml.tokens", &["<s>", "hello", "world"])
            .i32_array("tokenizer.ggml.token_type", &[1, 1, 1])
            .u32("split.count", 2)
            .build()
    }

    #[test]
    fn reads_moe_metadata() {
        let info = read_info(&qwen_moe_header()[..]).unwrap();
        assert_eq!(info.architecture.as_deref(), Some("qwen3moe"));
        assert_eq!(info.name.as_deref(), Some("Qwen Test 35B A3B"));
        assert_eq!(info.file_type.as_deref(), Some("Q4_K_M"));
        assert_eq!(info.block_count, Some(48));
        assert_eq!(info.context_length, Some(262_144));
        assert_eq!(info.expert_count, Some(128));
        assert_eq!(info.split_count, Some(2));
        assert!(info.is_moe());
    }

    #[test]
    fn kv_estimate() {
        let info = read_info(&qwen_moe_header()[..]).unwrap();
        // 48 layers * 4 kv heads * (128+128) * 17/16 = 52 224 bytes/token ≈ 51 MiB per 1k tokens
        assert_eq!(info.kv_bytes_per_token_q8(), Some(52_224));
        let hybrid = GgufInfo { full_attention_interval: Some(4), ..info };
        assert_eq!(hybrid.kv_bytes_per_token_q8(), Some(13_056));
    }

    /// Real file (header only is enough): `$env:LLMIX_GGUF_SAMPLE="...gguf"; cargo test --lib real_gguf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_gguf() {
        let p = std::env::var("LLMIX_GGUF_SAMPLE").expect("LLMIX_GGUF_SAMPLE");
        let info = read_file(Path::new(&p)).expect("parse");
        println!("{info:#?}\nkv bytes/token (q8_0): {:?}", info.kv_bytes_per_token_q8());
        assert!(info.architecture.is_some());
        assert!(info.block_count.is_some());
    }

    #[test]
    fn rejects_non_gguf_and_truncated() {
        assert!(matches!(read_info(&b"PK\x03\x04xxxxxxxx"[..]), Err(GgufError::BadMagic)));
        let h = qwen_moe_header();
        assert!(read_info(&h[..h.len() - 3]).is_err());
    }

    #[test]
    fn rejects_huge_string_length() {
        let mut h = b"GGUF".to_vec();
        h.extend(3u32.to_le_bytes());
        h.extend(0u64.to_le_bytes());
        h.extend(1u64.to_le_bytes());
        h.extend(u64::MAX.to_le_bytes());
        assert!(matches!(read_info(&h[..]), Err(GgufError::Corrupt(_))));
    }
}
