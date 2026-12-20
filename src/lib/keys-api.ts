// API key management, shared by the desktop window (Tauri invoke) and, later,
// the web admin page (HTTP): components receive a KeysApi implementation.
import { invoke } from "@tauri-apps/api/core";

export interface KeyParams {
  name: string;
  /** Unix ms; null = never. */
  expires_at: number | null;
  /** Requests per minute; null = unlimited. */
  rpm: number | null;
  /** Tokens over a sliding 24 h window; null = unlimited. */
  daily_tokens: number | null;
}

export interface KeyInfo extends KeyParams {
  id: number;
  prefix: string;
  created_at: number;
  revoked_at: number | null;
  last_used_at: number | null;
  requests_24h: number;
  tokens_24h: number;
  requests_total: number;
}

export interface CreatedKey {
  key: KeyInfo;
  secret: string;
}

export interface UsageRow {
  id: number;
  key_name: string | null;
  key_prefix: string | null;
  ts: number;
  key_id: number | null;
  endpoint: string;
  status: number;
  stream: boolean;
  prompt_tokens: number | null;
  completion_tokens: number | null;
  wait_ms: number;
  duration_ms: number;
  client: string;
}

export interface UsageQuery {
  key_id?: number | null;
  before?: number | null;
  limit?: number;
}

export interface KeysApi {
  list(): Promise<KeyInfo[]>;
  create(params: KeyParams): Promise<CreatedKey>;
  update(id: number, params: KeyParams): Promise<KeyInfo>;
  revoke(id: number): Promise<void>;
  remove(id: number): Promise<void>;
  usage(query: UsageQuery): Promise<UsageRow[]>;
}

export const desktopKeysApi: KeysApi = {
  list: () => invoke("keys_list"),
  create: (params) => invoke("key_create", { params }),
  update: (id, params) => invoke("key_update", { id, params }),
  revoke: (id) => invoke("key_revoke", { id }),
  remove: (id) => invoke("key_delete", { id }),
  usage: (query) => invoke("usage_list", { query }),
};

export type KeyState = "active" | "revoked" | "expired";

export function keyState(k: KeyInfo, now = Date.now()): KeyState {
  if (k.revoked_at) return "revoked";
  if (k.expires_at !== null && k.expires_at <= now) return "expired";
  return "active";
}

const dtf = new Intl.DateTimeFormat("fr-FR", { dateStyle: "short", timeStyle: "short" });
export const fmtDate = (ms: number | null) => (ms ? dtf.format(new Date(ms)) : "—");
export const fmtInt = (n: number | null | undefined) => (n == null ? "—" : n.toLocaleString("fr-FR"));
