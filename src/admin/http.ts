// HTTP client for the web admin (/admin/api). The session is an HttpOnly cookie;
// every mutating call carries the anti-CSRF header the server requires.
import type { KeysApi, UsageQuery } from "../lib/keys-api";

export class HttpError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

/** Called on 401 so the app can return to the login screen. */
export let onUnauthorized: () => void = () => {};
export function setOnUnauthorized(f: () => void) {
  onUnauthorized = f;
}

export async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const r = await fetch(`./api/${path}`, {
    method,
    credentials: "same-origin",
    headers: {
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
      ...(method !== "GET" ? { "X-LLMix-Admin": "1" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const data = r.headers.get("content-type")?.includes("json") ? await r.json() : null;
  if (!r.ok) {
    if (r.status === 401 && path !== "login") onUnauthorized();
    throw new HttpError(r.status, data?.error ?? `Erreur ${r.status}`);
  }
  return data as T;
}

function qs(q: UsageQuery) {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(q)) if (v !== null && v !== undefined) p.set(k, String(v));
  return p.toString();
}

export const httpKeysApi: KeysApi = {
  list: () => call("GET", "keys"),
  create: (params) => call("POST", "keys", params),
  update: (id, params) => call("PUT", `keys/${id}`, params),
  revoke: (id) => call("POST", `keys/${id}/revoke`),
  remove: (id) => call("DELETE", `keys/${id}`),
  usage: (q) => call("GET", `usage?${qs(q)}`),
};

export interface Session {
  configured: boolean;
  authenticated: boolean;
}

export interface AdminStatus {
  model_state: "ready" | "loading" | "stopped";
  model: string | null;
  version: string;
}
