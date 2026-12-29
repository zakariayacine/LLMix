<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { api, gb, type AutoView, type EngineStatus, type PreloadStatus, type Settings } from "../lib/api";
import { fmtDuration, refreshGateway, server, serverLive, serverState, STATE_LABEL, tps } from "../lib/server";
import { CTX_WARN, ctxShare, fmtInt, pct } from "../lib/keys-api";
import { go, ui } from "../lib/ui";
import SetupChecklist from "./SetupChecklist.vue";

const settings = ref<Settings | null>(null);
const engine = ref<EngineStatus | null>(null);
const busy = ref(false);
const error = ref("");
const copied = ref("");
const auto = ref<AutoView | null>(null);
const preload = ref<PreloadStatus | null>(null);
let preloadTimer: number | undefined;

const preloadPct = computed(() => {
  const p = preload.value;
  if (!p || !p.total_bytes || !(p.running || p.finished)) return null;
  return Math.min(100, Math.round((p.done_bytes / p.total_bytes) * 100));
});

async function loadAuto() {
  auto.value = null;
  if (ui.mode !== "normal" || !settings.value?.model_path) return;
  try {
    auto.value = await api.autoSettings();
  } catch {
    auto.value = null;
  }
}

async function pollPreload() {
  preload.value = await api.preloadStatus();
  if (preload.value.running) preloadTimer = window.setTimeout(pollPreload, 1500);
}

const st = computed(() => server.status);
const modelName = computed(() => {
  const p = st.value?.model ?? settings.value?.model_path;
  return p ? p.split(/[\\/]/).pop()!.replace(/(-\d{5}-of-\d{5})?\.gguf$/i, "") : null;
});
const ready = computed(() => !!settings.value?.model_path && !!engine.value?.current);
const loadingFor = computed(() => {
  void server.now;
  return server.startingSince ? Math.max(0, Math.round((server.now - server.startingSince) / 1000)) : 0;
});
const uptime = computed(() => {
  void server.now;
  return st.value?.uptime_s != null ? fmtDuration(st.value.uptime_s) : null;
});
/** How full the context was at the latest request (same context size as now only). */
const context = computed(() => {
  const size = st.value?.ctx;
  if (!size) return null;
  const last = server.gateway?.last_context;
  return { size, used: last && last[1] === size ? last[0] : null };
});
const contextShare = computed(() => ctxShare(context.value?.used ?? null, context.value?.size ?? null));
const contextHigh = computed(() => (contextShare.value ?? 0) >= CTX_WARN);
const apiUrl = computed(() => server.gateway?.urls[0] ?? null);
const vram = computed(() => {
  const s = server.stats;
  if (!s) return "—";
  return s.vram_process_mb != null ? gb(s.vram_process_mb) : s.vram_delta_mb != null ? "≈ " + gb(s.vram_delta_mb) : "—";
});
const curl = computed(
  () => `curl ${apiUrl.value ?? "http://127.0.0.1:8080/v1"}/chat/completions \\
  -H "Authorization: Bearer llx-VOTRE_CLE" -H "Content-Type: application/json" \\
  -d '{"model":"local","messages":[{"role":"user","content":"Bonjour"}]}'`,
);

async function toggle() {
  busy.value = true;
  error.value = "";
  try {
    server.status = serverLive.value ? await api.serverStop() : await api.serverStart();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

async function copy(text: string, what: string) {
  await navigator.clipboard.writeText(text);
  copied.value = what;
  setTimeout(() => (copied.value = ""), 1500);
}

async function reloadBasics() {
  [settings.value, engine.value] = await Promise.all([api.getSettings(), api.engineStatus()]);
}

onMounted(async () => {
  await reloadBasics();
  await refreshGateway();
  loadAuto();
  pollPreload();
});
onUnmounted(() => clearTimeout(preloadTimer));
watch(() => ui.mode, loadAuto);
</script>

<template>
  <SetupChecklist @changed="reloadBasics" />
  <section class="hero card" :class="serverState">
    <div class="hero-main">
      <div class="state-line">
        <span class="pill" :class="serverState">{{ STATE_LABEL[serverState] }}</span>
        <span v-if="serverState === 'starting'" class="muted">chargement du modèle depuis {{ loadingFor }} s…</span>
        <span v-else-if="serverState === 'running' && st?.load_s" class="muted">
          prêt en {{ st.load_s.toFixed(1) }} s<template v-if="uptime"> · actif depuis {{ uptime }}</template>
        </span>
      </div>
      <div class="model">{{ modelName ?? "Aucun modèle choisi" }}</div>
      <div class="muted small">
        <template v-if="ui.mode === 'normal'">Réglages automatiques, calibrés pour ce PC</template>
        <template v-else>Profil : {{ st?.profile ?? settings?.active_profile ?? "—" }}</template>
      </div>
    </div>
    <div class="hero-action">
      <button
        v-if="ready || serverLive"
        class="big"
        :class="serverLive ? 'stop' : 'start'"
        :disabled="busy || serverState === 'stopping'"
        @click="toggle"
      >
        {{ serverLive ? "Arrêter" : "Démarrer" }}
      </button>
      <template v-else>
        <button v-if="!engine?.current" class="big start" @click="go('settings')">Installer le moteur</button>
        <button v-else class="big start" @click="go('models')">Choisir un modèle</button>
      </template>
    </div>
    <p v-if="serverState === 'stopped' && preloadPct !== null" class="muted small full">
      <template v-if="preload?.finished">Modèle en cache mémoire : le prochain démarrage évite le disque.</template>
      <template v-else>Préchargement en mémoire… {{ preloadPct }} %</template>
    </p>
    <details v-if="auto" class="full auto">
      <summary>Réglages calculés pour ce PC</summary>
      <ul>
        <li v-for="n in auto.notes" :key="n">{{ n }}</li>
      </ul>
      <pre class="code">{{ auto.command_line }}</pre>
    </details>
    <p v-if="serverState === 'running' && st?.warning" class="warn full">{{ st.warning }}</p>
    <p v-if="error" class="error pre full">{{ error }}</p>
    <p v-else-if="serverState === 'crashed' && st?.error" class="error full">{{ st.error }}</p>
  </section>

  <section class="card api">
    <div class="api-head">
      <h2>API compatible OpenAI</h2>
      <span class="muted small">{{ server.gateway?.active_keys ?? 0 }} clé(s) active(s)</span>
    </div>
    <div v-if="apiUrl" class="url-row">
      <code class="url">{{ apiUrl }}</code>
      <button @click="copy(apiUrl, 'url')">{{ copied === "url" ? "Copié ✓" : "Copier" }}</button>
      <button v-if="!server.gateway?.active_keys" class="primary" @click="go('keys')">Créer une clé</button>
      <button v-else @click="go('keys')">Gérer les clés</button>
    </div>
    <p v-else class="error small">{{ server.gateway?.error ?? "Passerelle arrêtée." }}</p>
    <details>
      <summary>Exemple d'appel</summary>
      <pre class="code">{{ curl }}</pre>
      <button class="small-btn" @click="copy(curl, 'curl')">{{ copied === "curl" ? "Copié ✓" : "Copier" }}</button>
    </details>
  </section>

  <section class="tiles">
    <div class="tile">
      <div class="v">{{ tps(st?.speed.gen_tps) }}</div>
      <div class="k">tokens/s génération</div>
    </div>
    <div class="tile">
      <div class="v">{{ tps(st?.speed.prompt_tps) }}</div>
      <div class="k">tokens/s prompt</div>
    </div>
    <div class="tile">
      <div class="v">{{ server.stats?.ram_mb != null ? gb(server.stats.ram_mb) : "—" }}</div>
      <div class="k">RAM du modèle</div>
    </div>
    <div class="tile">
      <div class="v">{{ vram }}</div>
      <div class="k">VRAM du modèle</div>
      <div v-if="server.stats?.vram_used_mb != null && server.stats.vram_total_mb" class="s">
        GPU {{ gb(server.stats.vram_used_mb) }} / {{ gb(server.stats.vram_total_mb) }}
      </div>
    </div>
    <div class="tile wide">
      <div class="k">Contexte occupé par la dernière requête</div>
      <template v-if="context">
        <div class="bar" role="meter" aria-label="Contexte occupé" aria-valuemin="0" aria-valuemax="100"
          :aria-valuenow="Math.round((contextShare ?? 0) * 100)">
          <div class="fill" :class="{ high: contextHigh }" :style="{ width: `${(contextShare ?? 0) * 100}%` }" />
        </div>
        <div class="s">
          <template v-if="context.used != null">
            {{ pct(contextShare) }} · {{ fmtInt(context.used) }} sur {{ fmtInt(context.size) }} tokens
          </template>
          <template v-else>Aucune requête pour l'instant · {{ fmtInt(context.size) }} tokens disponibles</template>
        </div>
        <p v-if="contextHigh" class="warn small ctx-warn">
          Presque plein : résumez la conversation ou commencez-en une nouvelle dans votre logiciel.
        </p>
      </template>
      <div v-else class="v">—</div>
    </div>
  </section>
  <p v-if="ui.mode === 'expert'" class="muted small links">
    <button class="link" @click="go('server')">Logs et ligne de commande</button> ·
    <button class="link" @click="go('bench')">Comparer les profils</button>
  </p>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 18px 22px; }
.hero { display: grid; grid-template-columns: 1fr auto; gap: 12px 24px; align-items: center; border-left: 4px solid var(--border); }
.hero.running { border-left-color: var(--ok); }
.hero.starting, .hero.stopping { border-left-color: var(--warn); }
.hero.crashed { border-left-color: var(--danger); }
.state-line { display: flex; align-items: center; gap: 10px; }
.pill { font-size: 0.78rem; padding: 3px 10px; border-radius: 10px; background: var(--code); color: var(--muted); font-weight: 600; }
.pill.running { background: var(--ok); color: #fff; }
.pill.starting, .pill.stopping { background: var(--warn); color: #fff; }
.pill.crashed { background: var(--danger); color: #fff; }
.model { font-size: 1.35rem; font-weight: 600; margin: 8px 0 2px; word-break: break-all; }
.big { font-size: 1.05rem; font-weight: 600; padding: 12px 30px; border-radius: 10px; min-width: 170px; }
.big.start { background: var(--accent); border-color: var(--accent); color: #fff; }
.big.stop { background: var(--panel); }
.full { grid-column: 1 / -1; margin: 0; }
.api-head { display: flex; justify-content: space-between; align-items: baseline; }
h2 { margin: 0; font-size: 1.05rem; }
.url-row { display: flex; gap: 8px; align-items: center; margin-top: 12px; flex-wrap: wrap; }
.url { font-size: 0.95rem; background: var(--code); padding: 6px 10px; border-radius: 6px; }
details { margin-top: 12px; }
.auto { margin-top: 0; }
.auto ul { margin: 8px 0; padding-left: 18px; font-size: 0.85rem; color: var(--muted); }
summary { cursor: pointer; color: var(--muted); font-size: 0.88rem; }
.code { background: var(--code); padding: 10px 12px; border-radius: 6px; font-size: 0.8rem; white-space: pre-wrap; word-break: break-all; }
.small-btn { font-size: 0.82rem; padding: 3px 10px; }
.tiles { display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px; }
.tile { background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 14px 16px; }
.tile .v { font-size: 1.5rem; font-weight: 600; font-variant-numeric: tabular-nums; }
.tile .k { font-size: 0.8rem; color: var(--muted); }
.tile .s { font-size: 0.75rem; color: var(--muted); margin-top: 2px; }
.wide { grid-column: 1 / -1; }
.bar { height: 8px; margin: 8px 0 6px; border-radius: 4px; background: var(--code); overflow: hidden; }
.fill { height: 100%; border-radius: 4px; background: var(--accent); }
.fill.high { background: var(--warn); }
.warn { color: var(--warn); }
.ctx-warn { margin: 6px 0 0; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.link { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; }
.links { margin: 0; }
.small { font-size: 0.85rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
.pre { white-space: pre-line; }
@media (max-width: 900px) { .tiles { grid-template-columns: repeat(2, 1fr); } }
</style>
