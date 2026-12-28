// Navigation and interface mode (normal / expert), shared by the whole window.
import { reactive } from "vue";
import { api, type Prefs, type UiMode } from "./api";

export type Page = "home" | "chat" | "models" | "keys" | "profiles" | "bench" | "server" | "settings";

export const ui = reactive({
  page: "home" as Page,
  mode: "normal" as UiMode,
  prefs: null as Prefs | null,
});

/** Pages only shown in expert mode. */
export const EXPERT_PAGES: Page[] = ["profiles", "bench", "server"];

export function go(page: Page) {
  if (ui.mode === "normal" && EXPERT_PAGES.includes(page)) page = "home";
  ui.page = page;
}

export async function loadUi() {
  ui.prefs = await api.prefsGet();
  ui.mode = ui.prefs.ui_mode;
}

export async function setMode(mode: UiMode) {
  if (!ui.prefs || mode === ui.mode) return;
  ui.prefs = await api.prefsSet({ ...ui.prefs, ui_mode: mode });
  ui.mode = ui.prefs.ui_mode;
  if (ui.mode === "normal" && EXPERT_PAGES.includes(ui.page)) ui.page = "home";
}
