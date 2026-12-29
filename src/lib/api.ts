import { Channel as IpcChannel, invoke } from "@tauri-apps/api/core";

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
  nextn_predict_layers: number | null;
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
  active_profile: string | null;
}

export interface Params {
  ctx: number | null;
  threads: number | null;
  ngl: number | null;
  batch: number | null;
  ubatch: number | null;
  parallel: number;
  cache_type_k: string | null;
  cache_type_v: string | null;
  flash_attn: string | null;
  load_mode: string | null;
  fit: string | null;
  mlock: boolean;
  cpu_moe: boolean;
  n_cpu_moe: number | null;
  moe_cache_mib: number | null;
  moe_cache_cpu_share: number | null;
  spec_type: string | null;
  spec_draft_n_max: number | null;
  draft_model: string | null;
  extra_args: string;
}

export interface Profile {
  id: string;
  name: string;
  builtin: string | null;
  description: string;
  params: Params;
}

export interface ProfilesList {
  profiles: Profile[];
  active: string;
}

export interface ProfileCheck {
  args: string[];
  command_line: string;
  errors: string[];
  warnings: string[];
  unknown_flags: string[] | null;
}

export const KV_TYPES = ["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"];
export const SPEC_TYPES = [
  "none", "draft-mtp", "draft-simple", "draft-eagle3", "draft-dflash", "draft-dspark", "draft-dflash2",
  "draft-lilicorr", "ngram-simple", "ngram-map-k", "ngram-map-k4v", "ngram-mod", "ngram-cache",
];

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

export type ServerState = "stopped" | "starting" | "running" | "stopping" | "crashed";

export interface Speed {
  prompt_tps: number | null;
  prompt_tokens: number | null;
  gen_tps: number | null;
  gen_tokens: number | null;
}

export interface ServerStatus {
  state: ServerState;
  pid: number | null;
  port: number | null;
  uptime_s: number | null;
  load_s: number | null;
  profile: string | null;
  model: string | null;
  error: string | null;
  speed: Speed;
  command_line: string | null;
  /** Context size (tokens) of the running model. */
  ctx: number | null;
  warning: string | null;
}

export interface ServerStats {
  ram_mb: number | null;
  vram_process_mb: number | null;
  vram_used_mb: number | null;
  vram_total_mb: number | null;
  vram_delta_mb: number | null;
}

export interface LogLine {
  ts: number;
  text: string;
}

export interface GatewayConfig {
  port: number;
  lan: boolean;
  max_queue: number;
  local_no_auth: boolean;
  admin_remote: boolean;
  /** Shorten old tool results when a request exceeds the context. */
  trim_overflow: boolean;
}

export interface GatewayStatus {
  running: boolean;
  config: GatewayConfig;
  urls: string[];
  error: string | null;
  active: number;
  queued: number;
  served: number;
  rejected: number;
  active_keys: number;
  /** Latest request: [tokens used, context size]. */
  last_context: [number, number] | null;
}

export type UiMode = "normal" | "expert";

export interface Prefs {
  close_to_tray: boolean;
  autostart_model: boolean;
  ui_mode: UiMode;
  on_demand: boolean;
  idle_unload_min: number;
  preload: boolean;
  launch_at_login: boolean;
}

export interface AutoView {
  params: Params;
  notes: string[];
  command_line: string;
}

export interface RepoSummary {
  id: string;
  downloads: number;
  likes: number;
  last_modified: string | null;
}

export type Fit = "gpu" | "good" | "slow" | "too_big";

export interface QuantView {
  name: string;
  files: { path: string; size: number; sha256: string | null }[];
  size_bytes: number;
  fit: Fit;
  note: string;
  quality: string;
}

export interface RepoView {
  repo: string;
  info: GgufInfo | null;
  probe_error: string | null;
  quants: QuantView[];
  recommended: string | null;
  is_moe: boolean;
  has_mtp: boolean;
}

export interface DlStatus {
  repo: string | null;
  quant: string | null;
  stage: "" | "downloading" | "verifying" | "done" | "error" | "cancelled";
  file: string | null;
  file_index: number;
  file_count: number;
  done_bytes: number;
  total_bytes: number;
  bytes_per_s: number;
  running: boolean;
  error: string | null;
  model_path: string | null;
}

export interface PreloadStatus {
  model: string | null;
  done_bytes: number;
  total_bytes: number;
  running: boolean;
  finished: boolean;
}

export interface BenchRequest {
  profiles: string[];
  runs: number;
  prompt_tokens: number;
  gen_tokens: number;
}

export interface BenchResult {
  id: number;
  ts: number;
  profile_id: string;
  profile_name: string;
  model: string;
  args: string;
  runs: number;
  prompt_tokens: number | null;
  gen_tokens: number | null;
  load_s: number | null;
  prompt_tps: number | null;
  gen_tps: number | null;
  gen_tps_min: number | null;
  gen_tps_max: number | null;
  ttft_ms: number | null;
  ram_peak_mb: number | null;
  vram_peak_mb: number | null;
  error: string | null;
}

export interface BenchProgress {
  running: boolean;
  profile_index: number;
  profile_count: number;
  profile_name: string | null;
  phase: "loading" | "warmup" | "run" | "restoring" | "done" | "cancelled" | "error";
  run: number;
  runs: number;
  message: string | null;
}

export interface ChatMessage {
  role: "system" | "user" | "assistant";
  content: string;
}
export interface ChatRequest {
  messages: ChatMessage[];
  temperature?: number;
  max_tokens?: number;
  chat_template_kwargs?: Record<string, unknown>;
}
/** One streamed `chat.completion.chunk`, with the final llama.cpp timings. */
export interface ChatChunk {
  choices?: { delta?: { content?: string | null; reasoning_content?: string | null }; finish_reason?: string | null }[];
  timings?: { prompt_n?: number; cache_n?: number; predicted_n?: number; prompt_per_second?: number; predicted_per_second?: number };
  error?: { message?: string };
}

export const api = {
  /** Resolves at the end of the answer: true = complete, false = stopped. */
  chatSend: (request: ChatRequest, onChunk: (c: ChatChunk) => void) => {
    const onEvent = new IpcChannel<ChatChunk>();
    onEvent.onmessage = onChunk;
    return invoke<boolean>("chat_send", { request, onEvent });
  },
  chatStop: () => invoke<void>("chat_stop"),
  hubSearch: (query: string) => invoke<RepoSummary[]>("hub_search", { query }),
  hubRepo: (repo: string) => invoke<RepoView>("hub_repo", { repo }),
  hubDownload: (repo: string, quant: string) => invoke<DlStatus>("hub_download", { repo, quant }),
  hubCancel: () => invoke<void>("hub_cancel"),
  hubStatus: () => invoke<DlStatus>("hub_status"),
  autoSettings: () => invoke<AutoView>("auto_settings"),
  preloadStatus: () => invoke<PreloadStatus>("preload_status"),
  benchStart: (req: BenchRequest) => invoke<void>("bench_start", { req }),
  benchCancel: () => invoke<void>("bench_cancel"),
  benchProgress: () => invoke<BenchProgress>("bench_progress"),
  benchResults: () => invoke<BenchResult[]>("bench_results"),
  benchDelete: (id: number | null) => invoke<void>("bench_delete", { id }),
  prefsGet: () => invoke<Prefs>("prefs_get"),
  prefsSet: (prefs: Prefs) => invoke<Prefs>("prefs_set", { prefs }),
  adminInfo: () => invoke<{ configured: boolean; min_length: number }>("admin_info"),
  adminSetPassword: (password: string) =>
    invoke<{ configured: boolean; min_length: number }>("admin_set_password", { password }),
  gatewayStatus: () => invoke<GatewayStatus>("gateway_status"),
  gatewayApply: (config: GatewayConfig) => invoke<GatewayStatus>("gateway_apply", { config }),

  serverStart: () => invoke<ServerStatus>("server_start"),
  serverStop: () => invoke<ServerStatus>("server_stop"),
  serverRestart: () => invoke<ServerStatus>("server_restart"),
  serverStatus: () => invoke<ServerStatus>("server_status"),
  serverLogs: () => invoke<LogLine[]>("server_logs"),
  serverStats: () => invoke<ServerStats>("server_stats"),

  getSettings: () => invoke<Settings>("get_settings"),
  listDrives: () => invoke<DriveInfo[]>("list_drives"),
  scanModels: (dir: string) => invoke<ModelEntry[]>("scan_models", { dir }),
  selectModel: (path: string | null) => invoke<Settings>("select_model", { path }),

  listProfiles: () => invoke<ProfilesList>("list_profiles"),
  saveProfile: (profile: Profile) => invoke<Profile>("save_profile", { profile }),
  deleteProfile: (id: string) => invoke<void>("delete_profile", { id }),
  resetProfile: (id: string) => invoke<Profile>("reset_profile", { id }),
  setActiveProfile: (id: string) => invoke<void>("set_active_profile", { id }),
  checkProfile: (profile: Profile) => invoke<ProfileCheck>("check_profile", { profile }),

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
