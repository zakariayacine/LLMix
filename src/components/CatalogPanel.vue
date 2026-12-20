<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, gbBytes, type DlStatus, type Fit, type RepoSummary, type RepoView } from "../lib/api";
import { store } from "../lib/store";
import { go } from "../lib/ui";

const hasModelsDir = computed(() => !!store.modelsDir);

const query = ref("");
const repos = ref<RepoSummary[]>([]);
const searching = ref(false);
const repo = ref<RepoView | null>(null);
const loadingRepo = ref("");
const error = ref("");
const dl = ref<DlStatus | null>(null);
let unlisten: UnlistenFn | undefined;

const FIT: Record<Fit, { label: string; cls: string }> = {
  gpu: { label: "Très rapide", cls: "ok" },
  good: { label: "Rapide", cls: "ok" },
  slow: { label: "Lent", cls: "warn" },
  too_big: { label: "Trop gros", cls: "bad" },
};

const recommended = computed(() => repo.value?.quants.find((q) => q.name === repo.value?.recommended) ?? null);
const pct = computed(() => (dl.value && dl.value.total_bytes ? Math.floor((dl.value.done_bytes / dl.value.total_bytes) * 100) : 0));
const eta = computed(() => {
  const d = dl.value;
  if (!d?.running || !d.bytes_per_s) return "";
  const s = (d.total_bytes - d.done_bytes) / d.bytes_per_s;
  return s > 3600 ? `${(s / 3600).toFixed(1)} h` : s > 60 ? `${Math.round(s / 60)} min` : `${Math.round(s)} s`;
});

function compact(n: number) {
  return n >= 1e6 ? `${(n / 1e6).toFixed(1)} M` : n >= 1e3 ? `${Math.round(n / 1e3)} k` : String(n);
}

async function search() {
  searching.value = true;
  error.value = "";
  try {
    repos.value = await api.hubSearch(query.value);
  } catch (e) {
    error.value = String(e);
  } finally {
    searching.value = false;
  }
}

async function openRepo(id: string) {
  loadingRepo.value = id;
  error.value = "";
  try {
    repo.value = await api.hubRepo(id);
  } catch (e) {
    error.value = String(e);
  } finally {
    loadingRepo.value = "";
  }
}

async function download(quant: string) {
  if (!repo.value) return;
  error.value = "";
  try {
    dl.value = await api.hubDownload(repo.value.repo, quant);
  } catch (e) {
    error.value = String(e);
  }
}

onMounted(async () => {
  unlisten = await listen<DlStatus>("hub-download", (e) => (dl.value = e.payload));
  dl.value = await api.hubStatus();
  if (!dl.value.stage) dl.value = null;
  search();
});
onUnmounted(() => unlisten?.());
</script>

<template>
  <section class="card">
    <header>
      <h2>Télécharger depuis Hugging Face</h2>
      <span class="muted small">dépôts publics GGUF, triés par popularité</span>
    </header>

    <div v-if="dl" class="dl" :class="dl.stage">
      <div class="dl-head">
        <strong>{{ dl.repo }} · {{ dl.quant }}</strong>
        <span v-if="dl.running" class="muted small">
          {{ dl.stage === "verifying" ? "vérification de l'empreinte…" : `fichier ${dl.file_index + 1}/${dl.file_count}` }}
          · {{ gbBytes(dl.done_bytes) }} / {{ gbBytes(dl.total_bytes) }}
          <template v-if="dl.bytes_per_s"> · {{ (dl.bytes_per_s / 1e6).toFixed(0) }} Mo/s · reste {{ eta }}</template>
        </span>
      </div>
      <progress v-if="dl.running" :value="pct" max="100" />
      <div class="dl-actions">
        <button v-if="dl.running" @click="api.hubCancel()">Annuler</button>
        <template v-else-if="dl.stage === 'done'">
          <span class="ok-text">Téléchargé, vérifié et sélectionné.</span>
          <button class="primary" @click="go('home')">Aller à l'accueil pour démarrer</button>
        </template>
        <span v-else-if="dl.stage === 'cancelled'" class="muted">Annulé : relancer le téléchargement reprend où il s'était arrêté.</span>
        <span v-else-if="dl.stage === 'error'" class="error">{{ dl.error }} — relancer reprend où il s'était arrêté.</span>
      </div>
    </div>

    <p v-if="!hasModelsDir" class="warn-text">Choisissez d'abord le dossier des modèles ci-dessus : les téléchargements y seront rangés.</p>

    <div v-if="!repo">
      <form class="row" @submit.prevent="search">
        <input v-model="query" type="search" placeholder="Rechercher un modèle (ex. Qwen4, Mistral, coder…)" aria-label="Rechercher un modèle" />
        <button type="submit" :disabled="searching">{{ searching ? "Recherche…" : "Rechercher" }}</button>
      </form>
      <ul class="repos">
        <li v-for="r in repos" :key="r.id">
          <button class="repo" :disabled="!!loadingRepo" @click="openRepo(r.id)">
            <span class="repo-id">{{ r.id }}</span>
            <span class="muted small">{{ compact(r.downloads) }} téléchargements · {{ compact(r.likes) }} ♥</span>
            <span v-if="loadingRepo === r.id" class="muted small">analyse…</span>
          </button>
        </li>
        <li v-if="!searching && !repos.length" class="muted">Aucun dépôt GGUF trouvé.</li>
      </ul>
    </div>

    <div v-else>
      <button class="link" @click="repo = null">← Retour aux résultats</button>
      <h3>{{ repo.repo }}</h3>
      <p v-if="repo.info" class="muted small">
        <template v-if="repo.is_moe">Modèle MoE : rapide même avec peu de VRAM</template>
        <template v-else>Modèle dense</template>
        <template v-if="repo.has_mtp"> · génération accélérée (MTP)</template>
        <template v-if="repo.info.context_length"> · jusqu'à {{ Math.round(repo.info.context_length / 1024) }}k tokens de contexte</template>
      </p>

      <div v-if="recommended" class="reco">
        <div class="reco-text">
          <div class="reco-label">Recommandé pour ce PC</div>
          <div class="reco-name">{{ recommended.name }}</div>
          <div class="facts">
            <span>Qualité : <strong>{{ recommended.quality }}</strong></span>
            <span>Vitesse : <span class="badge" :class="FIT[recommended.fit].cls">{{ FIT[recommended.fit].label }}</span></span>
            <span>Taille : <strong>{{ gbBytes(recommended.size_bytes) }}</strong></span>
          </div>
          <div class="muted small">Le meilleur équilibre qualité / vitesse pour votre matériel. Les réglages sont calculés automatiquement.</div>
        </div>
        <button class="primary big" :disabled="dl?.running || !hasModelsDir" @click="download(recommended.name)">
          Télécharger
        </button>
      </div>
      <p v-else class="warn-text">Aucune version de ce modèle ne tourne correctement sur ce PC.</p>

      <details :open="!recommended">
        <summary>Choisir une autre version ({{ repo.quants.length }})</summary>
        <p class="muted small explain">
          Toutes les versions sont le même modèle, plus ou moins compressé. Plus gros = réponses un peu meilleures,
          mais plus de mémoire et plus lent.
        </p>
        <table>
          <thead>
            <tr><th>Version</th><th>Qualité</th><th>Taille</th><th>Sur ce PC</th><th></th></tr>
          </thead>
          <tbody>
            <tr v-for="q in repo.quants" :key="q.name" :class="{ rec: q.name === repo.recommended }">
              <td>
                {{ q.name }}
                <span v-if="q.name === repo.recommended" class="tag">recommandé</span>
              </td>
              <td>{{ q.quality }}</td>
              <td>{{ gbBytes(q.size_bytes) }}</td>
              <td>
                <span class="badge" :class="FIT[q.fit].cls" :title="q.note">{{ FIT[q.fit].label }}</span>
              </td>
              <td>
                <button :disabled="dl?.running || q.fit === 'too_big' || !hasModelsDir" @click="download(q.name)">Télécharger</button>
              </td>
            </tr>
          </tbody>
        </table>
        <p class="muted small explain">
          <span class="badge ok">Très rapide</span> tout dans la carte graphique ·
          <span class="badge ok">Rapide</span> MoE, experts en RAM ·
          <span class="badge warn">Lent</span> réparti entre carte graphique et RAM ·
          <span class="badge bad">Trop gros</span> ne tient pas en mémoire
        </p>
      </details>
    </div>
    <p v-if="error" class="error">{{ error }}</p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; display: flex; flex-direction: column; gap: 12px; }
header { display: flex; align-items: baseline; gap: 12px; }
h2 { margin: 0; font-size: 1.1rem; }
h3 { margin: 8px 0 2px; font-size: 1.05rem; }
.row { display: flex; gap: 8px; }
.row input { flex: 1; }
.repos { list-style: none; padding: 0; margin: 10px 0 0; display: grid; grid-template-columns: repeat(auto-fill, minmax(280px, 1fr)); gap: 8px; }
.repo { width: 100%; text-align: left; display: flex; flex-direction: column; gap: 2px; padding: 10px 12px; }
.repo-id { font-weight: 600; word-break: break-all; }
.reco { display: flex; justify-content: space-between; align-items: center; gap: 16px; border: 1px solid var(--accent); background: var(--accent-soft); border-radius: 10px; padding: 16px 18px; margin: 10px 0; }
.reco-text { display: flex; flex-direction: column; gap: 6px; }
.reco-label { font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; color: var(--accent); font-weight: 600; }
.reco-name { font-size: 1.25rem; font-weight: 600; }
.facts { display: flex; gap: 18px; flex-wrap: wrap; font-size: 0.9rem; }
.big { font-size: 1rem; padding: 10px 26px; }
details summary { cursor: pointer; color: var(--muted); }
.explain { margin: 8px 0; }
.tag { font-size: 0.72rem; color: var(--accent); border: 1px solid var(--accent); border-radius: 6px; padding: 0 5px; margin-left: 6px; }
table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
th { text-align: left; color: var(--muted); font-weight: 500; font-size: 0.8rem; padding: 4px 6px; }
td { padding: 6px; border-top: 1px solid var(--border); }
tr.rec td { background: var(--accent-soft); }
.badge { font-size: 0.75rem; padding: 2px 8px; border-radius: 8px; font-weight: 600; color: #fff; }
.badge.ok { background: var(--ok); }
.badge.warn { background: var(--warn); }
.badge.bad { background: var(--danger); }
.dl { border: 1px solid var(--border); border-radius: 8px; padding: 12px 14px; display: flex; flex-direction: column; gap: 8px; }
.dl.done { border-color: var(--ok); }
.dl.error { border-color: var(--danger); }
.dl-head { display: flex; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
.dl-actions { display: flex; gap: 10px; align-items: center; }
progress { width: 100%; height: 8px; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.link { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; align-self: flex-start; }
.small { font-size: 0.82rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
.warn-text { color: var(--warn); margin: 0; }
.ok-text { color: var(--ok); }
</style>
