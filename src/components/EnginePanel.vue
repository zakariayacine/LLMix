<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type BuildChoice, type Channel, type EngineProgress, type EngineStatus } from "../lib/api";

const status = ref<EngineStatus | null>(null);
const latest = ref<BuildChoice | null>(null);
const channel = ref<Channel>("stable");
const cuda = ref<string>(""); // "" = automatic
const busy = ref(false);
const progress = ref<EngineProgress | null>(null);
const error = ref("");

const STAGES: Record<EngineProgress["stage"], string> = {
  resolving: "Recherche de la version",
  downloading: "Téléchargement",
  verifying: "Vérification SHA-256",
  extracting: "Extraction",
  reusing: "Réutilisation du runtime CUDA",
  probing: "Test de llama-server",
  done: "Terminé",
};

const mb = (b: number) => Math.round(b / 1048576);
const pct = computed(() =>
  progress.value && progress.value.total ? Math.round((progress.value.done / progress.value.total) * 100) : 0,
);
const upToDate = computed(
  () =>
    !!latest.value &&
    status.value?.current?.tag === latest.value.tag &&
    status.value?.current?.cuda === latest.value.cuda,
);
const installedAt = (s: number) => new Date(s * 1000).toLocaleString("fr-FR");

let unlisten: UnlistenFn | undefined;

async function run<T>(fn: () => Promise<T>) {
  busy.value = true;
  error.value = "";
  try {
    return await fn();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

const refresh = () => run(async () => (status.value = await api.engineStatus()));
const check = () => run(async () => (latest.value = await api.engineCheck(channel.value, cuda.value || undefined)));

async function install() {
  progress.value = null;
  await run(async () => {
    await api.engineInstall(channel.value, cuda.value || undefined);
    status.value = await api.engineStatus();
  });
  progress.value = null;
}

async function rollback() {
  await run(async () => {
    await api.engineRollback();
    status.value = await api.engineStatus();
  });
}

onMounted(async () => {
  unlisten = await listen<EngineProgress>("engine-progress", (e) => (progress.value = e.payload));
  await refresh();
  check();
});
onUnmounted(() => unlisten?.());
</script>

<template>
  <section class="card">
    <header>
      <h2>Moteur llama.cpp</h2>
      <div class="row">
        <select v-model="channel" :disabled="busy" @change="check">
          <option value="stable">Stable</option>
          <option value="nightly">Nightly</option>
        </select>
        <select v-model="cuda" :disabled="busy" @change="check" title="Variante CUDA">
          <option value="">CUDA auto</option>
          <option v-for="c in latest?.available_cuda ?? []" :key="c" :value="c">CUDA {{ c }}</option>
        </select>
        <button :disabled="busy" @click="check">Vérifier</button>
      </div>
    </header>

    <p v-if="error" class="error">{{ error }}</p>

    <dl class="grid">
      <dt>Installé</dt>
      <dd v-if="status?.current">
        <strong>{{ status.current.tag }}</strong> · CUDA {{ status.current.cuda }}
        <span class="muted">· {{ installedAt(status.current.installed_at) }}</span>
        <span :class="status.cuda_ok ? 'ok' : 'error'">
          · {{ status.cuda_ok ? "GPU CUDA détecté" : "GPU CUDA non détecté" }}
        </span>
      </dd>
      <dd v-else class="muted">Aucun moteur installé</dd>

      <template v-if="status?.previous">
        <dt>Précédent</dt>
        <dd>
          {{ status.previous.tag }} · CUDA {{ status.previous.cuda }}
          <button class="small" :disabled="busy" @click="rollback">Revenir à cette version</button>
        </dd>
      </template>

      <template v-if="latest">
        <dt>Disponible</dt>
        <dd>
          <strong>{{ latest.tag }}</strong> · CUDA {{ latest.cuda }}
          <span class="muted">· {{ mb(latest.llama.size) }} Mo + runtime {{ mb(latest.cudart.size) }} Mo</span>
          <span v-if="upToDate" class="ok"> · à jour</span>
        </dd>
      </template>
    </dl>

    <p v-if="latest?.note" class="muted note">{{ latest.note }}</p>

    <div v-if="busy && progress" class="progress">
      <div class="label">
        {{ STAGES[progress.stage] }}
        <span v-if="progress.file" class="muted">— {{ progress.file }}</span>
        <span v-if="progress.total"> · {{ mb(progress.done) }} / {{ mb(progress.total) }} Mo</span>
      </div>
      <div class="bar"><div :style="{ width: pct + '%' }" /></div>
    </div>

    <div class="row actions">
      <button :disabled="busy || !latest || upToDate" @click="install">
        {{ status?.current ? "Mettre à jour" : "Installer" }}
      </button>
      <span v-if="status" class="muted small-text">{{ status.root }}</span>
    </div>

    <details v-if="status?.current?.devices">
      <summary>Périphériques détectés par llama-server</summary>
      <pre>{{ status.current.devices }}</pre>
    </details>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; align-items: center; }
.grid { display: grid; grid-template-columns: 90px 1fr; gap: 6px 12px; margin: 14px 0 0; }
dt { color: var(--muted); }
dd { margin: 0; }
.muted { color: var(--muted); }
.ok { color: var(--ok); }
.error { color: var(--danger); }
.note { font-size: 0.9rem; margin: 10px 0 0; }
.actions { margin-top: 14px; }
.small { padding: 2px 8px; font-size: 0.85rem; margin-left: 8px; }
.small-text { font-size: 0.8rem; }
.progress { margin-top: 14px; }
.label { font-size: 0.9rem; margin-bottom: 6px; }
.bar { height: 6px; background: var(--code); border-radius: 3px; overflow: hidden; }
.bar > div { height: 100%; background: var(--accent); transition: width 0.25s; }
select { font: inherit; padding: 4px 6px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
details { margin-top: 12px; }
pre { background: var(--code); padding: 8px 10px; border-radius: 6px; font-size: 0.8rem; white-space: pre-wrap; }
</style>
