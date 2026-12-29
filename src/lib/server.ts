// Shared, app-wide view of llama-server (status, live stats) and of the gateway,
// so the home page, the sidebar and the server page don't each poll on their own.
import { computed, reactive } from "vue";
import { listen } from "@tauri-apps/api/event";
import { api, type GatewayStatus, type ServerStats, type ServerStatus } from "./api";

export const server = reactive({
  status: null as ServerStatus | null,
  stats: null as ServerStats | null,
  gateway: null as GatewayStatus | null,
  /** Client-side start time, to show a live "loading for N s" counter. */
  startingSince: null as number | null,
  now: Date.now(),
});

export const serverState = computed(() => server.status?.state ?? "stopped");
export const serverLive = computed(() => serverState.value === "starting" || serverState.value === "running");

export const STATE_LABEL = {
  stopped: "Arrêté",
  starting: "Chargement…",
  running: "Prêt",
  stopping: "Arrêt…",
  crashed: "Erreur",
} as const;

let started = false;
let statsTimer: number | undefined;
let clock: number | undefined;

function onStatus(s: ServerStatus) {
  const was = server.status?.state;
  server.status = s;
  if (s.state === "starting" && was !== "starting") server.startingSince = Date.now();
  if (s.state !== "starting") server.startingSince = null;
  schedule();
}

async function pollStats() {
  // Polled only while the model runs and the window is visible: idle cost ≈ 0.
  if (document.visibilityState !== "visible" || !serverLive.value) return;
  try {
    server.stats = await api.serverStats();
    await refreshGateway();
  } catch {
    /* transient */
  }
}

function schedule() {
  clearInterval(statsTimer);
  clearInterval(clock);
  if (serverLive.value) {
    pollStats();
    statsTimer = window.setInterval(pollStats, 2000);
    clock = window.setInterval(() => (server.now = Date.now()), 1000);
  } else {
    server.stats = null;
  }
}

export async function refreshGateway() {
  server.gateway = await api.gatewayStatus();
}

/** Subscribe once for the whole app lifetime. */
export async function initServerStore() {
  if (started) return;
  started = true;
  await listen<ServerStatus>("server-status", (e) => onStatus(e.payload));
  onStatus(await api.serverStatus());
  await refreshGateway();
}

export function fmtDuration(s: number) {
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h} h ${m} min` : m ? `${m} min ${s % 60} s` : `${s} s`;
}

export const tps = (v: number | null | undefined) => (v == null ? "—" : v >= 100 ? v.toFixed(0) : v.toFixed(1));
