use std::sync::OnceLock;

use nvml_wrapper::Nvml;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

use super::{GpuInfo, HardwareInfo, MIB};

/// NVML is initialised once (loading nvml.dll costs ~100 ms) and kept for the app lifetime.
fn nvml() -> &'static Result<Nvml, String> {
    static NVML: OnceLock<Result<Nvml, String>> = OnceLock::new();
    NVML.get_or_init(|| Nvml::init().map_err(|e| e.to_string()))
}

fn read_gpus(nvml: &Nvml) -> Vec<GpuInfo> {
    let count = nvml.device_count().unwrap_or(0);
    (0..count)
        .filter_map(|i| {
            let dev = nvml.device_by_index(i).ok()?;
            let mem = dev.memory_info().ok()?;
            Some(GpuInfo {
                index: i,
                name: dev.name().unwrap_or_else(|_| "GPU NVIDIA".into()),
                vram_total_mb: mem.total / MIB,
                vram_used_mb: mem.used / MIB,
                vram_free_mb: mem.free / MIB,
                compute_capability: dev
                    .cuda_compute_capability()
                    .ok()
                    .map(|c| format!("{}.{}", c.major, c.minor)),
            })
        })
        .collect()
}

/// Number of performance cores on hybrid CPUs (Intel 12th gen+: P-cores vs E-cores).
/// Returns `None` when all cores share the same efficiency class (non-hybrid CPU)
/// or when the information is unavailable.
#[cfg(windows)]
fn performance_core_count() -> Option<u32> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    let mut len: u32 = 0;
    // SAFETY: first call with a null buffer only writes the required length.
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len) };
    if len == 0 {
        return None;
    }
    // u64 storage keeps the buffer 8-byte aligned for the records.
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let ptr = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
    // SAFETY: buffer is at least `len` bytes and properly aligned.
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, ptr, &mut len) } == 0 {
        return None;
    }

    // Record layout: Relationship u32 @0, Size u32 @4, PROCESSOR_RELATIONSHIP { Flags u8 @8, EfficiencyClass u8 @9, .. }
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, len as usize) };
    let mut classes = Vec::new();
    let mut off = 0usize;
    while off + 10 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().ok()?) as usize;
        if size == 0 {
            break;
        }
        classes.push(bytes[off + 9]);
        off += size;
    }
    let max = *classes.iter().max()?;
    let min = *classes.iter().min()?;
    (max != min).then(|| classes.iter().filter(|&&c| c == max).count() as u32)
}

#[cfg(not(windows))]
fn performance_core_count() -> Option<u32> {
    None
}

/// CUDA version supported by the installed driver (e.g. 13040 → (13, 4)).
pub fn cuda_driver_version(nvml: &Nvml) -> Option<(u32, u32)> {
    let v = nvml.sys_cuda_driver_version().ok()?;
    Some((
        nvml_wrapper::cuda_driver_version_major(v) as u32,
        nvml_wrapper::cuda_driver_version_minor(v) as u32,
    ))
}

/// CUDA driver version without a full hardware snapshot.
pub fn cuda_version() -> Option<(u32, u32)> {
    nvml().as_ref().ok().and_then(cuda_driver_version)
}

/// Full hardware snapshot. Cheap enough to call on demand (no background polling).
pub fn detect() -> HardwareInfo {
    let sys = System::new_with_specifics(
        RefreshKind::nothing()
            .with_memory(MemoryRefreshKind::nothing().with_ram())
            .with_cpu(CpuRefreshKind::nothing()),
    )
    .ok();

    let (cpu_logical_cores, cpu_name, ram_total, ram_available) = match &sys {
        Some(s) => (
            s.cpus().len() as u32,
            s.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
            s.total_memory(),
            s.available_memory(),
        ),
        None => (
            std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1),
            String::new(),
            0,
            0,
        ),
    };
    let cpu_physical_cores = System::physical_core_count()
        .ok()
        .map(|n| n as u32)
        .unwrap_or(cpu_logical_cores)
        .max(1);

    let (gpus, driver_version, cuda_driver_version, nvml_error) = match nvml() {
        Ok(n) => (
            read_gpus(n),
            n.sys_driver_version().ok(),
            cuda_driver_version(n),
            None,
        ),
        Err(e) => (Vec::new(), None, None, Some(e.clone())),
    };

    HardwareInfo {
        cpu_name,
        cpu_physical_cores,
        cpu_performance_cores: performance_core_count(),
        cpu_logical_cores,
        ram_total_mb: ram_total / MIB,
        ram_available_mb: ram_available / MIB,
        gpus,
        driver_version,
        cuda_driver_version,
        nvml_error,
    }
}

/// Resident memory (working set) of a process, in MiB.
pub fn process_ram_mb(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
    let mut sys = System::new().ok()?;
    let pid = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    sys.process(pid).map(|p| p.memory() / MIB)
}

/// VRAM used by a process according to NVML. Under Windows WDDM the driver
/// often does not report it (returns None).
pub fn process_vram_mb(pid: u32) -> Option<u64> {
    use nvml_wrapper::enums::device::UsedGpuMemory;
    let nvml = nvml().as_ref().ok()?;
    let mut total = 0u64;
    let mut found = false;
    for i in 0..nvml.device_count().ok()? {
        let Ok(dev) = nvml.device_by_index(i) else { continue };
        for p in dev.running_compute_processes().unwrap_or_default() {
            if p.pid == pid
                && let UsedGpuMemory::Used(b) = p.used_gpu_memory
            {
                total += b;
                found = true;
            }
        }
    }
    found.then_some(total / MIB)
}

/// Lightweight GPU-only refresh (for live VRAM display while the model runs).
pub fn gpu_usage() -> Vec<GpuInfo> {
    match nvml() {
        Ok(n) => read_gpus(n),
        Err(_) => Vec::new(),
    }
}
