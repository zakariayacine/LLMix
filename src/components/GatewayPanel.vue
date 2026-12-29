<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { api, type GatewayConfig, type GatewayStatus } from "../lib/api";

const status = ref<GatewayStatus | null>(null);
const form = ref<GatewayConfig>({ port: 8080, lan: false, max_queue: 8, local_no_auth: false, admin_remote: false, trim_overflow: false });
const busy = ref(false);
const error = ref("");
const copied = ref("");

const dirty = computed(() => !!status.value && JSON.stringify(form.value) !== JSON.stringify(status.value.config));
const base = computed(() => status.value?.urls[0] ?? `http://127.0.0.1:${form.value.port}/v1`);
const curl = computed(
  () =>
    `curl ${base.value}/chat/completions -H "Authorization: Bearer llx-VOTRE_CLE" -H "Content-Type: application/json" ` +
    `-d "{\\"messages\\":[{\\"role\\":\\"user\\",\\"content\\":\\"Bonjour\\"}]}"`,
);

async function refresh() {
  if (document.visibilityState !== "visible") return;
  try {
    const s = await api.gatewayStatus();
    const first = !status.value;
    status.value = s;
    if (first) form.value = { ...s.config };
  } catch (e) {
    error.value = String(e);
  }
}

async function apply() {
  busy.value = true;
  error.value = "";
  try {
    status.value = await api.gatewayApply({ ...form.value });
    form.value = { ...status.value.config };
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

async function copy(text: string) {
  await navigator.clipboard.writeText(text);
  copied.value = text;
  setTimeout(() => (copied.value = ""), 1500);
}

let timer: number | undefined;
onMounted(() => {
  refresh();
  timer = window.setInterval(refresh, 2000);
});
onUnmounted(() => clearInterval(timer));
</script>

<template>
  <section class="card">
    <header>
      <div class="title">
        <h2>Passerelle API</h2>
        <span class="state" :class="{ on: status?.running, err: status && !status.running }">
          {{ status?.running ? "En écoute" : status ? "Arrêtée" : "…" }}
        </span>
      </div>
      <div v-if="status?.running" class="counters muted">
        {{ status.active ? "1 requête en cours" : "inactive" }}
        · {{ status.queued }} en attente · {{ status.served }} servies
        <span v-if="status.rejected"> · {{ status.rejected }} refusées (file pleine)</span>
      </div>
    </header>

    <p v-if="status?.error" class="error">{{ status.error }}</p>
    <p v-if="error" class="error">{{ error }}</p>

    <div v-if="status?.urls.length" class="urls">
      <div v-for="u in status.urls" :key="u" class="url">
        <code>{{ u }}</code>
        <button class="small" @click="copy(u)">{{ copied === u ? "Copié" : "Copier" }}</button>
      </div>
    </div>

    <div class="form">
      <label class="field">
        <span>Port</span>
        <input v-model.number="form.port" type="number" min="1" max="65535" />
      </label>
      <label class="field">
        <span>Requêtes en attente max</span>
        <input v-model.number="form.max_queue" type="number" min="0" max="1000" />
      </label>
      <label class="field check">
        <input v-model="form.lan" type="checkbox" />
        <span>Écouter sur le réseau local</span>
      </label>
      <label class="field check" title="Pratique pour tester ; les autres machines doivent toujours fournir une clé.">
        <input v-model="form.local_no_auth" type="checkbox" />
        <span>Sans clé depuis cette machine</span>
      </label>
      <label class="field check">
        <input v-model="form.trim_overflow" type="checkbox" />
        <span>Raccourcir les requêtes trop longues</span>
      </label>
      <label v-if="form.lan" class="field check" title="Par défaut, /admin n'est ouvert qu'à cette machine.">
        <input v-model="form.admin_remote" type="checkbox" />
        <span>Administration web depuis le réseau</span>
      </label>
      <button class="primary" :disabled="busy || !dirty" @click="apply">Appliquer</button>
    </div>
    <p v-if="status && !status.active_keys && !status.config.local_no_auth" class="warn small">
      Aucune clé API active : toutes les requêtes sont refusées (401). Créez une clé ci-dessous.
    </p>
    <p v-if="form.lan" class="warn small">
      Windows peut demander d'autoriser LLMix dans le pare-feu. Toute machine du réseau pourra appeler l'API avec une
      clé valide.
    </p>
    <p v-if="form.trim_overflow" class="warn small">
      Si une requête dépasse le contexte du modèle, LLMix raccourcit les plus anciens résultats d'outils au lieu de
      renvoyer une erreur : le modèle ne les voit plus en entier. Les instructions, vos messages et les 6 derniers
      messages restent intacts. Le journal d'usage signale chaque requête raccourcie.
    </p>
    <p v-if="form.local_no_auth" class="warn small">
      Les programmes de cette machine peuvent appeler l'API sans clé (requêtes journalisées « sans clé »).
    </p>
    <p class="muted small">
      Une seule requête modèle est traitée à la fois ; les suivantes attendent leur tour, et au-delà de la limite la
      passerelle répond 429. llama-server n'écoute que sur 127.0.0.1, sur un port interne.
    </p>

    <details>
      <summary>Exemple d'appel</summary>
      <pre>{{ curl }}</pre>
      <button class="small" @click="copy(curl)">{{ copied === curl ? "Copié" : "Copier" }}</button>
    </details>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; }
.title { display: flex; align-items: center; gap: 10px; }
h2 { margin: 0; font-size: 1.1rem; }
.state { font-size: 0.8rem; padding: 3px 10px; border-radius: 10px; background: var(--code); color: var(--muted); }
.state.on { background: var(--ok); color: #fff; }
.state.err { background: var(--danger); color: #fff; }
.counters { font-size: 0.85rem; }
.urls { margin-top: 12px; display: flex; flex-direction: column; gap: 6px; }
.url { display: flex; align-items: center; gap: 8px; }
.url code { background: var(--code); padding: 4px 8px; border-radius: 6px; font-size: 0.9rem; }
.form { display: flex; align-items: flex-end; gap: 16px; margin-top: 14px; flex-wrap: wrap; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 0.85rem; }
.field.check { flex-direction: row; align-items: center; gap: 6px; padding-bottom: 6px; }
input[type="number"] { width: 120px; font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
details { margin-top: 10px; }
pre { background: var(--code); padding: 8px 10px; border-radius: 6px; font-size: 0.8rem; white-space: pre-wrap; word-break: break-all; }
.small { font-size: 0.82rem; }
button.small { padding: 2px 8px; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.error { color: var(--danger); }
.warn { color: var(--warn); }
.muted { color: var(--muted); }
</style>
