import { invoke } from "@tauri-apps/api/core";

export interface GpuInfo {
  index: number;
  name: string;
  vram_total_mb: number;
  vram_used_mb: number;
  vram_free_mb: number;
  compute_capability: string | null;
}

export interface HardwareInfo {
  cpu_name: string;
  cpu_physical_cores: number;
  cpu_performance_cores: number | null;
  cpu_logical_cores: number;
  ram_total_mb: number;
  ram_available_mb: number;
  gpus: GpuInfo[];
  driver_version: string | null;
  nvml_error: string | null;
}

export interface ModelHint {
  size_mb?: number;
  n_layers?: number;
  is_moe: boolean;
}

export interface Suggestion {
  threads: number;
  ngl: number;
  cpu_moe: boolean;
  ctx: number;
  notes: string[];
}

export const api = {
  getHardware: () => invoke<HardwareInfo>("get_hardware"),
  suggestParams: (model?: ModelHint) => invoke<Suggestion>("suggest_params", { model }),
  getGpuUsage: () => invoke<GpuInfo[]>("get_gpu_usage"),
};

export const gb = (mb: number) => (mb / 1024).toFixed(1) + " Go";
