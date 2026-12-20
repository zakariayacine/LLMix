//! Hardware detection (GPU / VRAM via NVML, RAM / CPU via sysinfo)
//! and launch-parameter suggestions for llama-server.

mod detect;
pub mod suggest;

pub use detect::{cuda_version, detect, gpu_usage, process_ram_mb, process_vram_mb};
pub use suggest::{kv_mb, suggest, vram_usable_mb, ModelHint, Suggestion, NGL_ALL};

use serde::Serialize;

const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct GpuInfo {
    pub index: u32,
    pub name: String,
    pub vram_total_mb: u64,
    pub vram_used_mb: u64,
    pub vram_free_mb: u64,
    /// CUDA compute capability, e.g. "8.6".
    pub compute_capability: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwareInfo {
    pub cpu_name: String,
    pub cpu_physical_cores: u32,
    /// P-cores on hybrid CPUs (Intel 12th gen+), `None` if not hybrid.
    pub cpu_performance_cores: Option<u32>,
    pub cpu_logical_cores: u32,
    pub ram_total_mb: u64,
    pub ram_available_mb: u64,
    pub gpus: Vec<GpuInfo>,
    /// NVIDIA driver version, if NVML is available.
    pub driver_version: Option<String>,
    /// Highest CUDA version supported by the driver, e.g. (13, 4).
    pub cuda_driver_version: Option<(u32, u32)>,
    /// Why NVML could not be used (no NVIDIA driver, etc.).
    pub nvml_error: Option<String>,
}

impl HardwareInfo {
    /// GPU with the most VRAM (the one llama.cpp will use by default is index 0,
    /// but on single-GPU machines this is the same).
    pub fn main_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.iter().max_by_key(|g| g.vram_total_mb)
    }
}

#[cfg(test)]
mod tests {
    /// Runs real detection on the current machine; must never panic,
    /// even without an NVIDIA driver (CI runners).
    #[test]
    fn detect_on_this_machine() {
        let hw = super::detect();
        println!("{hw:#?}");
        assert!(hw.cpu_physical_cores >= 1);
        assert!(hw.cpu_logical_cores >= hw.cpu_physical_cores);
    }
}
