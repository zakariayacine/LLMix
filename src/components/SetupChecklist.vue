<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api, type EngineProgress, type EngineStatus, type GatewayStatus, type Settings } from "../lib/api";
import { serverState } from "../lib/server";
import { go, type Page } from "../lib/ui";

const emit = defineEmits<{ changed: [] }>();

const HIDE_KEY = "llmix.setup.hidden";
const hidden = ref(localStorage.getItem(HIDE_KEY) === "1");
const settings = ref<Settings | null>(null);
const engine = ref<EngineStatus | null>(null);
const gateway = ref<GatewayStatus | null>(null);
const adminSet = ref(false);
const loaded = ref(false);
const installing = ref(false);
const progress = ref<EngineProgress | null>(null);
const error = ref("");
let unlisten: UnlistenFn | undefined;

interface Step {
  id: string;
  title: string;
  hint: string;
  done: boolean;
  optional?: boolean;
  action?: { label: string; run: () => void };
}

const to = (page: Page) => () => go(page);

const steps = computed<Step[]>(() => [
  {
    id: "engine",
    title: "Installer le moteur llama.cpp",
    hint: "Version CUDA officielle, choisie selon votre pilote NVIDIA (≈ 650 Mo).",
    done: !!engine.value?.current,
    action: { label: installing.value ? "Installation…" : "Installer", run: install },
  },
  {
    id: "folder",
    title: "Choisir le dossier des modèles",
    hint: "De préférence sur un SSD rapide, avec assez de place (30 à 40 Go par gros modèle).",
    done: !!settings.value?.models_dir,
    action: { label: "Choisir", run: to("models") },
  },
  {
    id: "model",
    title: "Télécharger ou choisir un modèle",
    hint: "Le catalogue Hugging Face recommande la version adaptée à ce PC.",
    done: !!settings.value?.model_path,
    action: { label: "Ouvrir le catalogue", run: to("models") },
  },
  {
    id: "key",
    title: "Créer une clé API",
    hint: "Les applications s'authentifient avec « Authorization: Bearer llx-… ».",
    done: (gateway.value?.active_keys ?? 0) > 0,
    action: { label: "Créer", run: to("keys") },
  },
  {
    id: "admin",
    title: "Définir le mot de passe d'administration web",
    hint: "Pour gérer les clés depuis un navigateur. Facultatif.",
    done: adminSet.value,
    optional: true,
    action: { label: "Définir", run: to("settings") },
  },
  {
    id: "start",
    title: "Démarrer le modèle",
    hint: "Les réglages sont calculés automatiquement pour ce PC.",
    done: serverState.value === "running",
  },
]);

const required = computed(() => steps.value.filter((s) => !s.optional));
const doneCount = computed(() => required.value.filter((s) => s.done).length);
const complete = computed(() => doneCount.value === required.value.length);
const nextId = computed(() => steps.value.find((s) => !s.done && !s.optional)?.id);
const pct = computed(() => (progress.value?.total ? Math.floor((progress.value.done / progress.value.total) * 100) : 0));

async function load() {
  try {
    const [s, e, g, a] = await Promise.all([api.getSettings(), api.engineStatus(), api.gatewayStatus(), api.adminInfo()]);
    settings.value = s;
    engine.value = e;
    gateway.value = g;
    adminSet.value = a.configured;
  } finally {
    loaded.value = true;
  }
}

async function install() {
  if (installing.value) return;
  installing.value = true;
  error.value = "";
  progress.value = null;
  try {
    await api.engineInstall("stable");
    engine.value = await api.engineStatus();
    emit("changed");
  } catch (e) {
    error.value = String(e);
  } finally {
    installing.value = false;
    progress.value = null;
  }
}

function hide() {
  hidden.value = true;
  localStorage.setItem(HIDE_KEY, "1");
}

onMounted(async () => {
  unlisten = await listen<EngineProgress>("engine-progress", (e) => (progress.value = e.payload));
  await load();
});
onUnmounted(() => unlisten?.());
</script>

<template>
  <section v-if="loaded && !hidden" class="card setup">
    <header>
      <div>
        <h2>{{ complete ? "LLMix est prêt" : "Premiers pas" }}</h2>
        <span class="muted small">{{ doneCount }} / {{ required.length }} étapes</span>
      </div>
      <button class="link" @click="hide">{{ complete ? "Masquer" : "Masquer ce guide" }}</button>
    </header>
    <ol>
      <li v-for="s in steps" :key="s.id" :class="{ done: s.done, next: s.id === nextId }">
        <span class="mark" aria-hidden="true">{{ s.done ? "✓" : "" }}</span>
        <div class="text">
          <strong>{{ s.title }}</strong>
          <span v-if="s.optional" class="muted small"> (facultatif)</span>
          <div v-if="!s.done" class="muted small">{{ s.hint }}</div>
          <div v-if="s.id === 'engine' && installing && progress" class="small">
            <progress :value="pct" max="100" />
            {{ progress.stage }} {{ progress.file ?? "" }}
          </div>
        </div>
        <button
          v-if="!s.done && s.action"
          :class="{ primary: s.id === nextId }"
          :disabled="s.id === 'engine' && installing"
          @click="s.action.run"
        >
          {{ s.action.label }}
        </button>
      </li>
    </ol>
    <p v-if="error" class="error">{{ error }}</p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--accent); border-radius: 12px; padding: 16px 22px; }
header { display: flex; justify-content: space-between; align-items: flex-start; }
h2 { margin: 0; font-size: 1.05rem; }
ol { list-style: none; padding: 0; margin: 12px 0 0; display: flex; flex-direction: column; gap: 6px; }
li { display: grid; grid-template-columns: 26px 1fr auto; gap: 10px; align-items: center; padding: 8px 10px; border-radius: 8px; }
li.next { background: var(--accent-soft); }
li.done .text strong { color: var(--muted); font-weight: 500; text-decoration: line-through; }
.mark { width: 20px; height: 20px; border-radius: 50%; border: 2px solid var(--border); display: grid; place-items: center; font-size: 0.75rem; color: #fff; }
li.done .mark { background: var(--ok); border-color: var(--ok); }
li.next .mark { border-color: var(--accent); }
progress { width: 220px; height: 6px; vertical-align: middle; margin-right: 6px; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.link { background: none; border: none; padding: 0; color: var(--muted); cursor: pointer; font-size: 0.85rem; }
.small { font-size: 0.82rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); margin: 8px 0 0; }
</style>
