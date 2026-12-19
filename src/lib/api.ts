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
  size_mb?: number | null;
  n_layers?: number | null;
  is_moe: boolean;
  kv_bytes_per_token?: number | null;
  context_length?: number | null;
}

export interface DriveInfo {
  mount: string;
  label: string;
  file_system: string;
  kind: string;
  total_bytes: number;
  free_bytes: number;
  removable: boolean;
}

export interface GgufInfo {
  version: number;
  architecture: string | null;
  name: string | null;
  file_type: string | null;
  block_count: number | null;
  context_length: number | null;
  embedding_length: number | null;
  head_count: number | null;
  head_count_kv: number | null;
  key_length: number | null;
  value_length: number | null;
  expert_count: number | null;
  expert_used_count: number | null;
  full_attention_interval: number | null;
  split_count: number | null;
}

export interface ModelEntry {
  path: string;
  name: string;
  folder: string;
  files: string[];
  parts_found: number;
  parts_total: number;
  missing_parts: number[];
  complete: boolean;
  size_bytes: number;
  quant: string | null;
  is_mmproj: boolean;
  info: GgufInfo | null;
  info_error: string | null;
  hint: ModelHint;
}

export interface Settings {
  models_dir: string | null;
  model_path: string | null;
}

export interface Suggestion {
  threads: number;
  ngl: number;
  cpu_moe: boolean;
  ctx: number;
  notes: string[];
}

export type Channel = "stable" | "nightly";

export interface Asset {
  name: string;
  size: number;
  browser_download_url: string;
  digest: string | null;
}

export interface BuildChoice {
  tag: string;
  published_at: string | null;
  cuda: string;
  llama: Asset;
  cudart: Asset;
  available_cuda: string[];
  note: string | null;
}

export interface InstalledBuild {
  tag: string;
  cuda: string;
  dir: string;
  installed_at: number;
  cudart_sha256: string | null;
  cudart_files: string[];
  version: string | null;
  devices: string | null;
}

export interface EngineStatus {
  root: string;
  current: InstalledBuild | null;
  previous: InstalledBuild | null;
  cuda_ok: boolean;
}

export interface EngineProgress {
  stage: "resolving" | "downloading" | "verifying" | "extracting" | "reusing" | "probing" | "done";
  file: string | null;
  done: number;
  total: number;
}

export const api = {
  getSettings: () => invoke<Settings>("get_settings"),
  listDrives: () => invoke<DriveInfo[]>("list_drives"),
  scanModels: (dir: string) => invoke<ModelEntry[]>("scan_models", { dir }),
  selectModel: (path: string | null) => invoke<Settings>("select_model", { path }),

  getHardware: () => invoke<HardwareInfo>("get_hardware"),
  suggestParams: (model?: ModelHint) => invoke<Suggestion>("suggest_params", { model }),
  getGpuUsage: () => invoke<GpuInfo[]>("get_gpu_usage"),

  engineStatus: () => invoke<EngineStatus>("engine_status"),
  engineCheck: (channel: Channel, cuda?: string) => invoke<BuildChoice>("engine_check", { channel, cuda }),
  engineInstall: (channel: Channel, cuda?: string) =>
    invoke<InstalledBuild>("engine_install", { channel, cuda }),
  engineRollback: () => invoke<InstalledBuild>("engine_rollback"),
  engineValidateArgs: (args: string) => invoke<string[]>("engine_validate_args", { args }),
};

export const gb = (mb: number) => (mb / 1024).toFixed(1) + " Go";
export const gbBytes = (b: number) => (b / 1024 ** 3).toFixed(1) + " Go";
