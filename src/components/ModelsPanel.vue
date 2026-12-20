<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { api, gbBytes, type DriveInfo, type ModelEntry } from "../lib/api";
import { store } from "../lib/store";

const drives = ref<DriveInfo[]>([]);
const drive = ref("");
const dir = ref("");
const models = ref<ModelEntry[]>([]);
const scanned = ref(false);
const busy = ref(false);
const error = ref("");

const mainModels = computed(() => models.value.filter((m) => !m.is_mmproj));
const projectors = computed(() => models.value.filter((m) => m.is_mmproj));
const selectedDrive = computed(() => drives.value.find((d) => d.mount === drive.value));

function driveOf(path: string) {
  return drives.value.find((d) => path.toUpperCase().startsWith(d.mount.toUpperCase()))?.mount ?? "";
}

async function scan() {
  if (!dir.value) return;
  busy.value = true;
  error.value = "";
  try {
    models.value = await api.scanModels(dir.value);
    scanned.value = true;
    store.modelsDir = dir.value;
    drive.value = driveOf(dir.value);
    if (store.selectedModel && !models.value.some((m) => m.path === store.selectedModel?.path)) {
      store.selectedModel = null;
    }
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

async function browse() {
  const picked = await open({
    directory: true,
    title: "Dossier des modèles GGUF",
    defaultPath: dir.value || drive.value || undefined,
  });
  if (typeof picked === "string") {
    dir.value = picked;
    await scan();
  }
}

async function onDriveChange() {
  // Changing drive opens the folder picker on that drive.
  dir.value = "";
  models.value = [];
  scanned.value = false;
  await browse();
}

async function select(m: ModelEntry) {
  if (!m.complete) return;
  try {
    await api.selectModel(m.path);
    store.selectedModel = m;
  } catch (e) {
    error.value = String(e);
  }
}

function moeLabel(m: ModelEntry) {
  const i = m.info;
  if (!i?.expert_count || i.expert_count < 2) return m.hint.is_moe ? "MoE" : "Dense";
  return `MoE ${i.expert_used_count ?? "?"}/${i.expert_count}`;
}

const ctxLabel = (n: number | null | undefined) =>
  !n ? "—" : n >= 1024 * 1024 ? `${Math.round(n / 1048576)}M` : `${Math.round(n / 1024)}k`;

async function reload() {
  const settings = await api.getSettings();
  if (settings.models_dir) {
    dir.value = settings.models_dir;
    await scan();
    store.selectedModel = models.value.find((m) => m.path === settings.model_path && m.complete) ?? null;
  }
}

let unlisten: UnlistenFn | undefined;
onMounted(async () => {
  drives.value = await api.listDrives();
  await reload();
  // A model downloaded from the catalogue is selected by the backend: show it.
  unlisten = await listen("model-selected", reload);
});
onUnmounted(() => unlisten?.());
</script>

<template>
  <section class="card">
    <header>
      <h2>Modèles</h2>
    </header>

    <div class="row picker">
      <select v-model="drive" :disabled="busy" @change="onDriveChange" title="Lecteur des modèles">
        <option value="" disabled>Lecteur…</option>
        <option v-for="d in drives" :key="d.mount" :value="d.mount">
          {{ d.mount }} {{ d.label }} — {{ gbBytes(d.free_bytes) }} libres / {{ gbBytes(d.total_bytes) }}
          · {{ d.kind }}
        </option>
      </select>
      <input v-model="dir" placeholder="Dossier des modèles (ex. E:\models)" @keyup.enter="scan" />
      <button :disabled="busy" @click="browse">Parcourir…</button>
      <button :disabled="busy || !dir" @click="scan">{{ busy ? "Analyse…" : "Analyser" }}</button>
    </div>
    <p v-if="selectedDrive && selectedDrive.kind === 'HDD'" class="warn">
      Lecteur HDD : le chargement du modèle sera lent, un SSD NVMe est recommandé.
    </p>

    <p v-if="error" class="error">{{ error }}</p>

    <p v-if="scanned && !mainModels.length" class="muted">
      Aucun fichier .gguf trouvé dans ce dossier (sous-dossiers explorés sur 4 niveaux).
    </p>

    <table v-if="mainModels.length">
      <thead>
        <tr>
          <th></th>
          <th>Modèle</th>
          <th>Quant.</th>
          <th>Taille</th>
          <th>Fichiers</th>
          <th>Architecture</th>
          <th>Type</th>
          <th title="Contexte d'entraînement maximal">Ctx max</th>
        </tr>
      </thead>
      <tbody>
        <tr
          v-for="m in mainModels"
          :key="m.path"
          :class="{ selected: store.selectedModel?.path === m.path, disabled: !m.complete }"
          @click="select(m)"
        >
          <td>
            <input
              type="radio"
              name="model"
              :aria-label="`Choisir ${m.name}`"
              :checked="store.selectedModel?.path === m.path"
              :disabled="!m.complete"
              @click.stop
              @change="select(m)"
            />
          </td>
          <td>
            <div>{{ m.name }}</div>
            <div v-if="m.folder" class="muted small">{{ m.folder }}</div>
            <div v-if="!m.complete" class="error small">
              <template v-if="m.missing_parts.length">Parties manquantes : {{ m.missing_parts.join(", ") }}</template>
              <template v-else>{{ m.info_error }}</template>
            </div>
          </td>
          <td>{{ m.quant ?? m.info?.file_type ?? "—" }}</td>
          <td>{{ gbBytes(m.size_bytes) }}</td>
          <td>{{ m.parts_found }}/{{ m.parts_total }}</td>
          <td>
            {{ m.info?.architecture ?? "—" }}
            <span v-if="m.info?.block_count" class="muted">· {{ m.info.block_count }} couches</span>
          </td>
          <td>{{ moeLabel(m) }}</td>
          <td>{{ ctxLabel(m.info?.context_length) }}</td>
        </tr>
      </tbody>
    </table>

    <details v-if="projectors.length">
      <summary>{{ projectors.length }} projecteur(s) vision (mmproj)</summary>
      <ul>
        <li v-for="p in projectors" :key="p.path">{{ p.name }} <span class="muted">· {{ gbBytes(p.size_bytes) }}</span></li>
      </ul>
    </details>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; align-items: center; }
.picker { margin-top: 12px; }
.picker input { flex: 1; min-width: 0; }
input, select { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
select { max-width: 340px; }
table { width: 100%; border-collapse: collapse; margin-top: 14px; font-size: 0.92rem; }
th { text-align: left; color: var(--muted); font-weight: 500; padding: 6px 8px; border-bottom: 1px solid var(--border); }
td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
tbody tr { cursor: pointer; }
tbody tr:hover { background: var(--code); }
tr.selected { background: var(--code); }
tr.disabled { cursor: default; opacity: 0.7; }
.muted { color: var(--muted); }
.small { font-size: 0.8rem; }
.error { color: var(--danger); }
.warn { color: var(--warn); font-size: 0.9rem; }
details { margin-top: 12px; }
</style>
