import { invoke } from "@tauri-apps/api/core";
import type { KeysApi } from "./keys-api";

export const desktopKeysApi: KeysApi = {
  list: () => invoke("keys_list"),
  create: (params) => invoke("key_create", { params }),
  update: (id, params) => invoke("key_update", { id, params }),
  revoke: (id) => invoke("key_revoke", { id }),
  remove: (id) => invoke("key_delete", { id }),
  usage: (query) => invoke("usage_list", { query }),
};
