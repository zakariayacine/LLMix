<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, gb, type LogLine, type ServerStats, type ServerStatus } from "../lib/api";
import { store } from "../lib/store";

const UI_MAX_LINES = 1000;

const status = ref<ServerStatus | null>(null);
const stats = ref<ServerStats | null>(null);
const logs = ref<LogLine[]>([]);
const busy = ref(false);
const error = ref("");
const filter = ref("");
const autoscroll = ref(true);
const logBox = ref<HTMLElement | null>(null);
const now = ref(Date.now());

const LABELS = {
  stopped: "Arrêté",
  starting: "Chargement du modèle…",
  running: "Prêt",
  stopping: "Arrêt…",
  crashed: "Arrêt inattendu",
} as const;

const state = computed(() => status.value?.state ?? "stopped");
const live = computed(() => state.value === "starting" || state.value === "running");
const canStart = computed(() => !busy.value && !live.value && state.value !== "stopping");
const shown = computed(() => {
  const f = filter.value.trim().toLowerCase();
  return f ? logs.value.filter((l) => l.text.toLowerCase().includes(f)) : logs.value;
});
const modelName = computed(() => status.value?.model?.split(/[\\/]/).pop() ?? store.selectedModel?.name ?? "—");

function fmtDuration(s: number) {
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h ? `${h} h ${m} min` : m ? `${m} min ${s % 60} s` : `${s} s`;
}
const uptime = computed(() => {
  void now.value; // re-evaluated every second
  const s = status.value;
  return s?.uptime_s != null ? fmtDuration(s.uptime_s) : "—";
});
const tps = (v: number | null | undefined) => (v == null ? "—" : v >= 100 ? v.toFixed(0) : v.toFixed(1));
const time = (ts: number) => new Date(ts).toLocaleTimeString("fr-FR");

async function act(fn: () => Promise<ServerStatus>) {
  busy.value = true;
  error.value = "";
  try {
    status.value = await fn();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

function scrollDown() {
  if (autoscroll.value && logBox.value) {
    nextTick(() => logBox.value && (logBox.value.scrollTop = logBox.value.scrollHeight));
  }
}

// Stats are polled only while the server runs and the window is visible (idle cost ≈ 0).
let statsTimer: number | undefined;
let clockTimer: number | undefined;
async function pollStats() {
  if (document.visibilityState === "visible" && live.value) {
    try {
      stats.value = await api.serverStats();
    } catch {
      /* transient */
    }
  }
}
watch(live, (on) => {
  clearInterval(statsTimer);
  clearInterval(clockTimer);
  if (on) {
    pollStats();
    statsTimer = window.setInterval(pollStats, 2000);
    clockTimer = window.setInterval(() => (now.value = Date.now()), 1000);
  } else {
    stats.value = null;
  }
});

const unlisten: UnlistenFn[] = [];
onMounted(async () => {
  unlisten.push(
    await listen<ServerStatus>("server-status", (e) => (status.value = e.payload)),
    await listen<LogLine>("server-log", (e) => {
      logs.value.push(e.payload);
      if (logs.value.length > UI_MAX_LINES) logs.value.splice(0, logs.value.length - UI_MAX_LINES);
      scrollDown();
    }),
  );
  [status.value, logs.value] = await Promise.all([api.serverStatus(), api.serverLogs()]);
  logs.value = logs.value.slice(-UI_MAX_LINES);
  scrollDown();
});
onUnmounted(() => {
  unlisten.forEach((u) => u());
  clearInterval(statsTimer);
  clearInterval(clockTimer);
});
</script>

<template>
  <section class="card">
    <header>
      <div class="title">
        <h2>Serveur</h2>
        <span class="state" :class="state">{{ LABELS[state] }}</span>
      </div>
      <div class="row">
        <button class="primary" :disabled="!canStart" @click="act(api.serverStart)">Démarrer</button>
        <button :disabled="busy || !live" @click="act(api.serverStop)">Arrêter</button>
        <button :disabled="busy || state === 'stopping'" @click="act(api.serverRestart)">Redémarrer</button>
      </div>
    </header>

    <p v-if="error" class="error pre">{{ error }}</p>
    <p v-else-if="status?.error && state === 'crashed'" class="error">{{ status.error }}</p>

    <dl class="grid">
      <dt>Modèle</dt>
      <dd>{{ modelName }}</dd>
      <dt>Profil</dt>
      <dd>{{ status?.profile ?? "—" }}</dd>
      <dt>Depuis</dt>
      <dd>
        {{ uptime }}
        <span v-if="status?.load_s" class="muted">· chargé en {{ status.load_s.toFixed(1) }} s</span>
      </dd>
    </dl>

    <div class="tiles">
      <div class="tile">
        <div class="v">{{ tps(status?.speed.gen_tps) }}</div>
        <div class="k">tokens/s génération</div>
        <div v-if="status?.speed.gen_tokens" class="s">{{ status.speed.gen_tokens }} tokens</div>
      </div>
      <div class="tile">
        <div class="v">{{ tps(status?.speed.prompt_tps) }}</div>
        <div class="k">tokens/s prompt</div>
        <div v-if="status?.speed.prompt_tokens" class="s">{{ status.speed.prompt_tokens }} tokens</div>
      </div>
      <div class="tile">
        <div class="v">{{ stats?.ram_mb != null ? gb(stats.ram_mb) : "—" }}</div>
        <div class="k">RAM llama-server</div>
      </div>
      <div class="tile">
        <div class="v">
          {{ stats?.vram_process_mb != null ? gb(stats.vram_process_mb) : stats?.vram_delta_mb != null ? "≈ " + gb(stats.vram_delta_mb) : "—" }}
        </div>
        <div class="k">VRAM llama-server</div>
        <div v-if="stats?.vram_used_mb != null && stats.vram_total_mb" class="s">
          GPU : {{ gb(stats.vram_used_mb) }} / {{ gb(stats.vram_total_mb) }}
        </div>
      </div>
    </div>

    <details v-if="status?.command_line">
      <summary>Ligne de commande</summary>
      <pre class="cmd">{{ status.command_line }}</pre>
    </details>

    <div class="logs-head">
      <h3>Logs</h3>
      <div class="row">
        <input v-model="filter" placeholder="Filtrer…" aria-label="Filtrer les logs" />
        <label class="check"><input v-model="autoscroll" type="checkbox" /> défilement auto</label>
        <button @click="logs = []">Vider</button>
      </div>
    </div>
    <div ref="logBox" class="logs" role="log" aria-live="off">
      <div v-for="(l, i) in shown" :key="i" class="line" :class="{ llmix: l.text.startsWith('[LLMix]') }">
        <span class="ts">{{ time(l.ts) }}</span> {{ l.text }}
      </div>
      <div v-if="!shown.length" class="muted">Aucun log.</div>
    </div>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; }
header { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; }
.title { display: flex; align-items: center; gap: 10px; }
h2 { margin: 0; font-size: 1.1rem; }
h3 { margin: 0; font-size: 0.95rem; }
.row { display: flex; gap: 8px; align-items: center; }
.state { font-size: 0.8rem; padding: 3px 10px; border-radius: 10px; background: var(--code); color: var(--muted); }
.state.running { background: var(--ok); color: #fff; }
.state.starting, .state.stopping { background: var(--warn); color: #fff; }
.state.crashed { background: var(--danger); color: #fff; }
.grid { display: grid; grid-template-columns: 90px 1fr; gap: 6px 12px; margin: 14px 0 0; }
dt { color: var(--muted); }
dd { margin: 0; word-break: break-all; }
.tiles { display: grid; grid-template-columns: repeat(4, 1fr); gap: 10px; margin-top: 14px; }
.tile { background: var(--code); border-radius: 8px; padding: 10px 12px; }
.tile .v { font-size: 1.4rem; font-weight: 600; font-variant-numeric: tabular-nums; }
.tile .k { font-size: 0.8rem; color: var(--muted); }
.tile .s { font-size: 0.75rem; color: var(--muted); margin-top: 2px; }
details { margin-top: 12px; }
pre.cmd { background: var(--code); padding: 8px 10px; border-radius: 6px; font-size: 0.8rem; white-space: pre-wrap; word-break: break-all; }
.logs-head { display: flex; justify-content: space-between; align-items: center; margin-top: 16px; gap: 8px; }
.logs { margin-top: 8px; height: 260px; overflow: auto; background: var(--code); border-radius: 6px; padding: 8px 10px; font-family: Consolas, monospace; font-size: 0.78rem; line-height: 1.45; }
.line { white-space: pre-wrap; word-break: break-all; }
.line.llmix { color: var(--accent); }
.ts { color: var(--muted); }
input { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
.check { display: flex; gap: 4px; align-items: center; font-size: 0.85rem; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.error { color: var(--danger); }
.pre { white-space: pre-line; }
.muted { color: var(--muted); }
</style>
