<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { CTX_WARN, ctxShare, fmtInt, pct, type KeyInfo, type KeysApi, type UsageRow } from "../lib/keys-api";

const props = defineProps<{ api: KeysApi }>();
const emit = defineEmits<{ refreshed: [] }>();

const PAGE = 50;
const rows = ref<UsageRow[]>([]);
const keys = ref<KeyInfo[]>([]);
const keyId = ref<number | null>(null);
const busy = ref(false);
const more = ref(true);
const error = ref("");

const dtf = new Intl.DateTimeFormat("fr-FR", { dateStyle: "short", timeStyle: "medium" });
const totals = computed(() =>
  rows.value.reduce(
    (a, r) => ({ p: a.p + (r.prompt_tokens ?? 0), c: a.c + (r.completion_tokens ?? 0) }),
    { p: 0, c: 0 },
  ),
);
const secs = (ms: number) => (ms >= 10000 ? `${(ms / 1000).toFixed(0)} s` : `${(ms / 1000).toFixed(2)} s`);
const share = (r: UsageRow) =>
  ctxShare(r.prompt_tokens == null ? null : r.prompt_tokens + (r.completion_tokens ?? 0), r.ctx);
const keyLabel = (r: UsageRow) => r.key_name ?? "sans clé ou supprimée";

async function load(reset = true) {
  busy.value = true;
  error.value = "";
  try {
    if (reset) keys.value = await props.api.list();
    const before = reset ? null : (rows.value[rows.value.length - 1]?.id ?? null);
    const page = await props.api.usage({ key_id: keyId.value, before, limit: PAGE });
    rows.value = reset ? page : [...rows.value, ...page];
    more.value = page.length === PAGE;
    if (reset) emit("refreshed");
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

onMounted(() => load());
defineExpose({ load });
</script>

<template>
  <section class="card">
    <header>
      <h2>Journal d'usage</h2>
      <div class="row">
        <select v-model="keyId" aria-label="Filtrer par clé" @change="load()">
          <option :value="null">Toutes les clés</option>
          <option v-for="k in keys" :key="k.id" :value="k.id">{{ k.name }}</option>
        </select>
        <button :disabled="busy" @click="load()">Actualiser</button>
      </div>
    </header>

    <p v-if="error" class="error">{{ error }}</p>

    <table v-if="rows.length">
      <thead>
        <tr>
          <th>Date</th>
          <th>Clé</th>
          <th>Endpoint</th>
          <th class="num">Statut</th>
          <th class="num">Entrée</th>
          <th class="num">Sortie</th>
          <th class="num" title="Part du contexte du modèle occupée par la requête et sa réponse">Contexte</th>
          <th class="num">Attente</th>
          <th class="num">Durée</th>
          <th>Client</th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="r in rows" :key="r.id">
          <td class="small">{{ dtf.format(new Date(r.ts)) }}</td>
          <td>{{ keyLabel(r) }}</td>
          <td class="small">
            <code>{{ r.endpoint.replace("/v1/", "") }}</code>
            <span v-if="r.stream" class="muted"> · stream</span>
          </td>
          <td class="num" :class="{ bad: r.status >= 400 }">{{ r.status }}</td>
          <td class="num">{{ fmtInt(r.prompt_tokens) }}</td>
          <td class="num">{{ fmtInt(r.completion_tokens) }}</td>
          <td class="num" :class="{ high: (share(r) ?? 0) >= CTX_WARN }">
            {{ pct(share(r)) }}
            <span v-if="r.trimmed" class="small high" :title="`${r.trimmed} ancien(s) résultat(s) d'outils raccourci(s) par LLMix`"
              >raccourcie</span
            >
          </td>
          <td class="num small">{{ r.wait_ms ? secs(r.wait_ms) : "—" }}</td>
          <td class="num small">{{ secs(r.duration_ms) }}</td>
          <td class="small muted">{{ r.client }}</td>
        </tr>
      </tbody>
      <tfoot>
        <tr>
          <td colspan="4" class="muted small">{{ rows.length }} requêtes affichées</td>
          <td class="num">{{ fmtInt(totals.p) }}</td>
          <td class="num">{{ fmtInt(totals.c) }}</td>
          <td colspan="4"></td>
        </tr>
      </tfoot>
    </table>
    <p v-else-if="!busy" class="muted">Aucune requête enregistrée.</p>
    <button v-if="more && rows.length" class="more" :disabled="busy" @click="load(false)">Plus ancien…</button>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; justify-content: space-between; align-items: center; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; align-items: center; }
select { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
table { width: 100%; border-collapse: collapse; margin-top: 12px; font-size: 0.88rem; font-variant-numeric: tabular-nums; }
th { text-align: left; color: var(--muted); font-weight: 500; font-size: 0.8rem; padding: 4px 6px; border-bottom: 1px solid var(--border); }
td { padding: 5px 6px; border-bottom: 1px solid var(--border); }
tfoot td { border-bottom: none; font-weight: 600; }
.num { text-align: right; }
.small { font-size: 0.8rem; }
.bad { color: var(--danger); }
.high { color: var(--warn); }
.more { margin-top: 10px; }
.error { color: var(--danger); }
.muted { color: var(--muted); }
</style>
