<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, gb, type BenchProgress, type BenchResult, type Profile } from "../lib/api";

const profiles = ref<Profile[]>([]);
const selected = ref<string[]>([]);
const form = ref({ runs: 3, prompt_tokens: 512, gen_tokens: 128 });
const progress = ref<BenchProgress | null>(null);
const results = ref<BenchResult[]>([]);
const error = ref("");
const showArgs = ref<number | null>(null);
let unlisten: UnlistenFn | undefined;

const running = computed(() => progress.value?.running ?? false);

const PHASE: Record<string, string> = {
  loading: "chargement du modèle",
  warmup: "préchauffage",
  run: "mesure",
  restoring: "relance du modèle actif",
};

const progressText = computed(() => {
  const p = progress.value;
  if (!p?.running) return "";
  const head = `Profil ${p.profile_index + 1}/${p.profile_count}${p.profile_name ? ` « ${p.profile_name} »` : ""}`;
  const phase = PHASE[p.phase] ?? p.phase;
  return p.phase === "run" ? `${head} — ${phase} ${p.run}/${p.runs}` : p.phase === "restoring" ? phase : `${head} — ${phase}`;
});

/** Best value per column among successful rows, to highlight it. */
const best = computed(() => {
  const ok = results.value.filter((r) => !r.error);
  const max = (f: (r: BenchResult) => number | null) => Math.max(...ok.map((r) => f(r) ?? -Infinity));
  const min = (f: (r: BenchResult) => number | null) => Math.min(...ok.map((r) => f(r) ?? Infinity));
  return {
    gen: max((r) => r.gen_tps),
    prompt: max((r) => r.prompt_tps),
    load: min((r) => r.load_s),
    ttft: min((r) => r.ttft_ms),
  };
});

const fmt = (v: number | null, digits = 1) => (v === null ? "—" : v.toLocaleString("fr-FR", { maximumFractionDigits: digits }));
const date = (ts: number) =>
  new Date(ts).toLocaleString("fr-FR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

async function loadResults() {
  results.value = await api.benchResults();
}

async function start() {
  error.value = "";
  try {
    await api.benchStart({ profiles: selected.value, ...form.value });
  } catch (e) {
    error.value = String(e);
  }
}

async function remove(id: number | null) {
  if (id === null && !confirm("Effacer tous les résultats du benchmark ?")) return;
  await api.benchDelete(id);
  await loadResults();
}

onMounted(async () => {
  unlisten = await listen<BenchProgress>("bench-progress", (e) => {
    const wasRunning = progress.value?.running;
    progress.value = e.payload;
    // a profile finished (or the whole run): refresh the table
    if (!e.payload.running || (wasRunning && e.payload.phase === "loading")) loadResults();
  });
  const [list, p] = await Promise.all([api.listProfiles(), api.benchProgress()]);
  profiles.value = list.profiles;
  selected.value = [list.active];
  progress.value = p;
  await loadResults();
});
onUnmounted(() => unlisten?.());
</script>

<template>
  <section class="card">
    <header>
      <h2>Benchmark</h2>
      <span class="muted small">compare les profils sur le modèle sélectionné, avec une charge identique</span>
    </header>

    <div class="form">
      <fieldset class="profiles" :disabled="running">
        <legend>Profils à comparer</legend>
        <label v-for="p in profiles" :key="p.id" class="check">
          <input v-model="selected" type="checkbox" :value="p.id" />
          <span>{{ p.name }}</span>
        </label>
      </fieldset>
      <div class="params">
        <label class="field">
          <span>Passes</span>
          <input v-model.number="form.runs" type="number" min="1" max="10" :disabled="running" />
        </label>
        <label class="field">
          <span>Tokens de prompt</span>
          <input v-model.number="form.prompt_tokens" type="number" min="16" max="32768" step="128" :disabled="running" />
        </label>
        <label class="field">
          <span>Tokens générés</span>
          <input v-model.number="form.gen_tokens" type="number" min="8" max="4096" step="32" :disabled="running" />
        </label>
      </div>
      <div class="actions">
        <button v-if="!running" class="primary" :disabled="!selected.length" @click="start">Lancer le benchmark</button>
        <button v-else @click="api.benchCancel()">Annuler</button>
      </div>
    </div>

    <p class="muted small note">
      Chaque profil recharge le modèle : l'API ne répond pas pendant le chargement, et des requêtes reçues pendant la
      mesure la fausseraient. Le modèle actif est relancé à la fin.
    </p>

    <p v-if="running" class="progress"><span class="spinner" aria-hidden="true"></span>{{ progressText }}</p>
    <p v-else-if="progress?.message" :class="progress.phase === 'error' ? 'error' : 'muted'">{{ progress.message }}</p>
    <p v-if="error" class="error">{{ error }}</p>

    <div v-if="results.length" class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>Date</th>
            <th>Profil</th>
            <th>Modèle</th>
            <th class="num" title="Vitesse de génération, médiane (min – max)">Génération tok/s</th>
            <th class="num" title="Vitesse de traitement du prompt, médiane">Prompt tok/s</th>
            <th class="num" title="Temps avant le premier token (traitement du prompt)">1er token</th>
            <th class="num">Chargement</th>
            <th class="num">RAM max</th>
            <th class="num">VRAM max</th>
            <th></th>
          </tr>
        </thead>
        <tbody>
          <template v-for="r in results" :key="r.id">
            <tr :class="{ failed: r.error }">
              <td class="nowrap">{{ date(r.ts) }}</td>
              <td>
                <button class="link" :title="'Voir les options'" @click="showArgs = showArgs === r.id ? null : r.id">
                  {{ r.profile_name }}
                </button>
              </td>
              <td class="model" :title="r.model">{{ r.model }}</td>
              <template v-if="r.error">
                <td colspan="6" class="error small">{{ r.error }}</td>
              </template>
              <template v-else>
                <td class="num" :class="{ best: r.gen_tps === best.gen }">
                  <strong>{{ fmt(r.gen_tps) }}</strong>
                  <span class="muted small"> ({{ fmt(r.gen_tps_min) }} – {{ fmt(r.gen_tps_max) }})</span>
                </td>
                <td class="num" :class="{ best: r.prompt_tps === best.prompt }">{{ fmt(r.prompt_tps, 0) }}</td>
                <td class="num" :class="{ best: r.ttft_ms === best.ttft }">
                  {{ r.ttft_ms === null ? "—" : fmt(r.ttft_ms / 1000, 2) + " s" }}
                </td>
                <td class="num" :class="{ best: r.load_s === best.load }">{{ fmt(r.load_s) }} s</td>
                <td class="num">{{ r.ram_peak_mb === null ? "—" : gb(r.ram_peak_mb) }}</td>
                <td class="num">{{ r.vram_peak_mb === null ? "—" : gb(r.vram_peak_mb) }}</td>
              </template>
              <td><button class="icon" title="Supprimer ce résultat" @click="remove(r.id)">✕</button></td>
            </tr>
            <tr v-if="showArgs === r.id" class="args">
              <td colspan="10">
                <code>{{ r.args }}</code>
                <span class="muted small">
                  · {{ r.runs }} passe(s), prompt {{ r.prompt_tokens ?? "—" }} tokens, {{ r.gen_tokens ?? "—" }} générés
                </span>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
      <button class="clear" :disabled="running" @click="remove(null)">Effacer les résultats</button>
    </div>
    <p v-else class="muted small">Aucun résultat pour l'instant.</p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; align-items: baseline; gap: 12px; flex-wrap: wrap; }
h2 { margin: 0; font-size: 1.1rem; }
.form { display: flex; gap: 16px 24px; flex-wrap: wrap; align-items: flex-end; margin-top: 12px; }
.profiles { border: 1px solid var(--border); border-radius: 8px; padding: 6px 12px 10px; display: flex; flex-wrap: wrap; gap: 6px 16px; margin: 0; }
.profiles legend { font-size: 0.85rem; color: var(--muted); padding: 0 4px; }
.check { display: flex; gap: 6px; align-items: center; font-size: 0.9rem; cursor: pointer; }
.params { display: flex; gap: 12px; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 0.85rem; }
.field input { width: 110px; font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.note { margin: 10px 0 0; }
.progress { display: flex; align-items: center; gap: 8px; }
.spinner { width: 12px; height: 12px; border: 2px solid var(--border); border-top-color: var(--accent); border-radius: 50%; animation: spin 0.8s linear infinite; }
@keyframes spin { to { transform: rotate(360deg); } }
.table-wrap { overflow-x: auto; margin-top: 12px; }
table { width: 100%; border-collapse: collapse; font-size: 0.88rem; }
th, td { padding: 6px 8px; border-bottom: 1px solid var(--border); text-align: left; }
th { font-weight: 600; color: var(--muted); font-size: 0.8rem; }
.num { text-align: right; white-space: nowrap; }
.nowrap { white-space: nowrap; }
.model { max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.best { color: var(--ok); }
.failed td { opacity: 0.85; }
.args td { background: var(--code); }
.args code { word-break: break-all; font-size: 0.8rem; }
.link { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; font: inherit; text-align: left; }
.icon { background: none; border: none; color: var(--muted); cursor: pointer; padding: 2px 6px; }
.clear { margin-top: 10px; }
.small { font-size: 0.82rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
</style>
