<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { open } from "@tauri-apps/plugin-dialog";
import { api, KV_TYPES, SPEC_TYPES, type Profile, type ProfileCheck } from "../lib/api";
import { store } from "../lib/store";
import OptNumber from "./form/OptNumber.vue";
import OptSelect from "./form/OptSelect.vue";

const profiles = ref<Profile[]>([]);
const active = ref("");
const selectedId = ref("");
const draft = ref<Profile | null>(null);
const check = ref<ProfileCheck | null>(null);
const busy = ref(false);
const error = ref("");
const info = ref("");

const saved = computed(() => profiles.value.find((p) => p.id === selectedId.value) ?? null);
const dirty = computed(() => !!draft.value && JSON.stringify(draft.value) !== JSON.stringify(saved.value));
const autoThreads = computed({
  get: () => draft.value?.params.threads == null,
  set: (v: boolean) => {
    if (draft.value) draft.value.params.threads = v ? null : 8;
  },
});

/** Deep copy; structuredClone() rejects Vue reactive proxies. */
const clone = <T,>(x: T): T => JSON.parse(JSON.stringify(x));

function edit(id: string) {
  selectedId.value = id;
  const p = profiles.value.find((x) => x.id === id);
  draft.value = p ? clone(p) : null;
}

async function load(selectId?: string) {
  const list = await api.listProfiles();
  profiles.value = list.profiles;
  active.value = list.active;
  edit(selectId ?? (selectedId.value || list.active));
}

async function act(fn: () => Promise<unknown>, done?: string) {
  busy.value = true;
  error.value = "";
  info.value = "";
  try {
    await fn();
    if (done) info.value = done;
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

const save = () =>
  act(async () => {
    const p = await api.saveProfile(draft.value!);
    await load(p.id);
  }, "Profil enregistré.");

const activate = () =>
  act(async () => {
    if (dirty.value) await api.saveProfile(draft.value!);
    await api.setActiveProfile(selectedId.value);
    await load(selectedId.value);
  }, "Profil actif pour le prochain démarrage.");

const duplicate = () =>
  act(async () => {
    const copy = clone(draft.value!);
    copy.id = "";
    copy.builtin = null;
    copy.name = `${copy.name} (copie)`;
    const p = await api.saveProfile(copy);
    await load(p.id);
  }, "Profil dupliqué.");

const reset = () =>
  act(async () => {
    await api.resetProfile(selectedId.value);
    await load(selectedId.value);
  }, "Valeurs d'origine restaurées.");

const remove = () =>
  act(async () => {
    await api.deleteProfile(selectedId.value);
    selectedId.value = "";
    await load();
  }, "Profil supprimé.");

const applySuggestion = () =>
  act(async () => {
    const s = await api.suggestParams(store.selectedModel?.hint);
    const p = draft.value!.params;
    p.threads = s.threads;
    p.ctx = s.ctx;
    p.cpu_moe = s.cpu_moe;
    p.ngl = s.cpu_moe && s.ngl === 999 ? null : s.ngl;
  }, "Suggestion appliquée (non enregistrée).");

async function browseDraft() {
  const f = await open({ title: "Modèle de brouillon", filters: [{ name: "GGUF", extensions: ["gguf"] }] });
  if (typeof f === "string" && draft.value) draft.value.params.draft_model = f;
}

// Live preview + checks, debounced.
let timer: number | undefined;
watch(
  [draft, () => store.selectedModel?.path],
  () => {
    clearTimeout(timer);
    timer = window.setTimeout(async () => {
      if (!draft.value) return;
      try {
        check.value = await api.checkProfile(draft.value);
      } catch (e) {
        check.value = null;
        error.value = String(e);
      }
    }, 250);
  },
  { deep: true },
);

onMounted(() => act(() => load()));
</script>

<template>
  <section class="card">
    <header>
      <h2>Profils de réglages</h2>
      <div class="row">
        <select :value="selectedId" :disabled="busy" aria-label="Profil" @change="edit(($event.target as HTMLSelectElement).value)">
          <option v-for="p in profiles" :key="p.id" :value="p.id">
            {{ p.name }}{{ p.id === active ? " — actif" : "" }}
          </option>
        </select>
        <button :disabled="busy || !draft || selectedId === active" @click="activate">Utiliser</button>
      </div>
    </header>

    <p v-if="error" class="error">{{ error }}</p>

    <template v-if="draft">
      <div class="row meta">
        <input v-model="draft.name" class="name" aria-label="Nom du profil" />
        <span v-if="draft.id === active" class="badge">actif</span>
        <span v-if="draft.builtin" class="badge muted-badge">intégré</span>
      </div>
      <p v-if="draft.description" class="muted desc">{{ draft.description }}</p>

      <fieldset>
        <legend>Général</legend>
        <OptNumber v-model="draft.params.ctx" label="Contexte" flag="-c" :min="256" :step="1024" />
        <label class="field">
          <span class="lbl">Threads <code>-t</code></span>
          <span class="row">
            <label class="check"><input v-model="autoThreads" type="checkbox" /> auto</label>
            <input
              v-if="!autoThreads"
              v-model.number="draft.params.threads"
              type="number"
              min="1"
              aria-label="Threads"
            />
          </span>
        </label>
        <OptNumber v-model="draft.params.ngl" label="Couches GPU" flag="-ngl" :min="0" hint="999 = toutes" />
        <label class="field" title="La passerelle n'envoie qu'une requête à la fois : 1 recommandé.">
          <span class="lbl">Slots <code>-np</code></span>
          <input v-model.number="draft.params.parallel" type="number" min="1" />
        </label>
        <OptNumber v-model="draft.params.batch" label="Batch" flag="-b" :min="1" :step="128" />
        <OptNumber v-model="draft.params.ubatch" label="Micro-batch" flag="-ub" :min="1" :step="64" />
      </fieldset>

      <fieldset>
        <legend>Mémoire et cache KV</legend>
        <OptSelect v-model="draft.params.cache_type_k" label="Cache K" flag="-ctk" :options="KV_TYPES" />
        <OptSelect v-model="draft.params.cache_type_v" label="Cache V" flag="-ctv" :options="KV_TYPES" />
        <OptSelect v-model="draft.params.flash_attn" label="Flash attention" flag="-fa" :options="['auto', 'on', 'off']" />
        <OptSelect
          v-model="draft.params.load_mode"
          label="Chargement"
          flag="-lm"
          :options="['auto', 'none', 'mmap', 'mlock', 'mmap+mlock', 'dio']"
          hint="none : pas de mmap, le modèle est lu en RAM au démarrage"
        />
        <OptSelect
          v-model="draft.params.fit"
          label="Ajustement auto"
          flag="-fit"
          :options="['on', 'off']"
          hint="off : llama.cpp n'ajuste pas vos réglages à la mémoire disponible"
        />
        <label class="field check-field">
          <span class="lbl">Verrouiller en RAM <code>--mlock</code></span>
          <input v-model="draft.params.mlock" type="checkbox" />
        </label>
      </fieldset>

      <fieldset>
        <legend>Mixture of Experts</legend>
        <label class="field check-field" title="Tous les experts MoE restent en RAM, le reste sur GPU">
          <span class="lbl">Experts en RAM <code>--cpu-moe</code></span>
          <input v-model="draft.params.cpu_moe" type="checkbox" />
        </label>
        <OptNumber v-model="draft.params.n_cpu_moe" label="Experts en RAM (N premières couches)" flag="--n-cpu-moe" :min="0" />
        <OptNumber v-model="draft.params.moe_cache_mib" label="Cache GPU des experts (Mio)" flag="--moe-cache-mib" :min="0" :step="128" />
        <OptNumber
          v-model="draft.params.moe_cache_cpu_share"
          label="Part CPU des défauts de cache"
          flag="--moe-cache-cpu-share"
          :min="0"
          :max="1"
          :step="0.05"
        />
      </fieldset>

      <fieldset>
        <legend>Décodage spéculatif</legend>
        <OptSelect
          v-model="draft.params.spec_type"
          label="Type"
          flag="--spec-type"
          :options="SPEC_TYPES"
          hint="draft-mtp : utilise les couches MTP du modèle, sans fichier supplémentaire"
        />
        <OptNumber v-model="draft.params.spec_draft_n_max" label="Tokens anticipés max" flag="--spec-draft-n-max" :min="1" />
        <label class="field wide">
          <span class="lbl">Modèle de brouillon <code>-md</code></span>
          <span class="row">
            <input v-model="draft.params.draft_model" placeholder="aucun" @change="draft.params.draft_model ||= null" />
            <button @click="browseDraft">…</button>
            <button v-if="draft.params.draft_model" @click="draft.params.draft_model = null">×</button>
          </span>
        </label>
      </fieldset>

      <label class="field wide extra">
        <span class="lbl">Arguments supplémentaires</span>
        <textarea v-model="draft.params.extra_args" rows="2" placeholder="--no-warmup --alias &quot;mon modèle&quot;" />
      </label>

      <div v-if="check" class="preview">
        <div class="lbl">Commande générée</div>
        <pre>{{ check.command_line }}</pre>
        <ul v-if="check.errors.length" class="error">
          <li v-for="e in check.errors" :key="e">{{ e }}</li>
        </ul>
        <ul v-if="check.warnings.length" class="warn">
          <li v-for="w in check.warnings" :key="w">{{ w }}</li>
        </ul>
        <p v-if="check.unknown_flags && !check.errors.length" class="ok small">
          Toutes les options sont reconnues par le moteur installé.
        </p>
      </div>

      <p v-if="info" class="ok small">{{ info }}</p>

      <div class="row actions">
        <button class="primary" :disabled="busy || !dirty" @click="save">Enregistrer</button>
        <button :disabled="busy || !dirty" @click="edit(selectedId)">Annuler</button>
        <button :disabled="busy" @click="applySuggestion">Appliquer la suggestion matérielle</button>
        <button :disabled="busy" @click="duplicate">Dupliquer</button>
        <button v-if="draft.builtin" :disabled="busy" @click="reset">Réinitialiser</button>
        <button v-else :disabled="busy || draft.id === active" class="danger" @click="remove">Supprimer</button>
      </div>
    </template>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; justify-content: space-between; align-items: center; gap: 12px; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; align-items: center; }
.meta { margin-top: 12px; }
.name { font-weight: 600; min-width: 220px; }
.desc { margin: 6px 0 0; font-size: 0.9rem; }
.badge { font-size: 0.75rem; padding: 2px 8px; border-radius: 10px; background: var(--accent); color: #fff; }
.muted-badge { background: var(--code); color: var(--muted); }
fieldset { border: 1px solid var(--border); border-radius: 8px; margin: 14px 0 0; padding: 10px 14px 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 10px 16px; }
legend { color: var(--muted); padding: 0 6px; font-size: 0.85rem; }
:deep(.field) { display: flex; flex-direction: column; gap: 4px; }
:deep(.field .lbl), .lbl { font-size: 0.85rem; }
:deep(code) { color: var(--muted); font-size: 0.8rem; }
.check-field { flex-direction: row !important; align-items: center; justify-content: space-between; }
.check { display: flex; gap: 4px; align-items: center; font-size: 0.9rem; }
.wide { grid-column: 1 / -1; }
.wide .row input { flex: 1; }
.extra { margin-top: 14px; }
:deep(input), :deep(select), textarea { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
input[type="checkbox"] { width: 16px; height: 16px; }
textarea { width: 100%; box-sizing: border-box; resize: vertical; font-family: Consolas, monospace; font-size: 0.85rem; }
.preview { margin-top: 14px; }
pre { background: var(--code); padding: 8px 10px; border-radius: 6px; font-size: 0.8rem; white-space: pre-wrap; word-break: break-all; margin: 6px 0; }
ul { margin: 4px 0; padding-left: 18px; font-size: 0.88rem; }
.error { color: var(--danger); }
.warn { color: var(--warn); }
.ok { color: var(--ok); }
.small { font-size: 0.85rem; margin: 6px 0; }
.muted { color: var(--muted); }
.actions { margin-top: 14px; flex-wrap: wrap; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.danger { color: var(--danger); }
</style>
