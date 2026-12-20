<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { api, type Prefs } from "../lib/api";

const prefs = ref<Prefs | null>(null);
const error = ref("");
const busy = ref(false);

type StartMode = "manual" | "ready" | "demand";
const startMode = computed<StartMode>({
  get: () => (prefs.value?.on_demand ? "demand" : prefs.value?.autostart_model ? "ready" : "manual"),
  set: (m) => {
    if (!prefs.value) return;
    prefs.value.autostart_model = m === "ready";
    prefs.value.on_demand = m === "demand";
    save();
  },
});

const MODES: { id: StartMode; label: string; hint: string }[] = [
  {
    id: "ready",
    label: "Toujours prêt",
    hint: "Le modèle se charge dès que LLMix démarre : les requêtes répondent tout de suite. Utilise la RAM et la VRAM en permanence.",
  },
  {
    id: "demand",
    label: "À la demande",
    hint: "La première requête API démarre le modèle et attend qu'il soit prêt. Il est déchargé après une période sans requêtes.",
  },
  { id: "manual", label: "Manuel", hint: "Le modèle ne démarre que depuis le bouton Démarrer." },
];

async function save() {
  if (!prefs.value) return;
  busy.value = true;
  error.value = "";
  try {
    prefs.value = await api.prefsSet(prefs.value);
  } catch (e) {
    error.value = String(e);
    prefs.value = await api.prefsGet();
  } finally {
    busy.value = false;
  }
}

onMounted(async () => (prefs.value = await api.prefsGet()));
</script>

<template>
  <section v-if="prefs" class="card">
    <h2>Démarrage du modèle</h2>
    <div class="modes" role="radiogroup" aria-label="Démarrage du modèle">
      <label v-for="m in MODES" :key="m.id" class="mode" :class="{ on: startMode === m.id }">
        <input v-model="startMode" type="radio" name="start-mode" :value="m.id" :disabled="busy" />
        <span>
          <strong>{{ m.label }}</strong>
          <small>{{ m.hint }}</small>
        </span>
      </label>
    </div>
    <label v-if="prefs.on_demand" class="inline">
      Décharger le modèle après
      <input v-model.number="prefs.idle_unload_min" type="number" min="0" max="1440" :disabled="busy" @change="save" />
      min sans requête <small>(0 = jamais)</small>
    </label>
    <label class="check">
      <input v-model="prefs.preload" type="checkbox" :disabled="busy" @change="save" />
      <span>
        Précharger le modèle en mémoire
        <small>
          quand le modèle est arrêté, LLMix lit ses fichiers en arrière-plan (priorité basse) pour que Windows les garde
          en cache : le démarrage suivant évite le disque. Seulement si le modèle tient dans la RAM.
        </small>
      </span>
    </label>
  </section>

  <section v-if="prefs" class="card">
    <h2>Windows et barre des tâches</h2>
    <label class="check">
      <input v-model="prefs.launch_at_login" type="checkbox" :disabled="busy" @change="save" />
      <span>
        Lancer LLMix avec Windows
        <small>discrètement, dans la zone de notification</small>
      </span>
    </label>
    <label class="check">
      <input v-model="prefs.close_to_tray" type="checkbox" :disabled="busy" @change="save" />
      <span>
        Fermer la fenêtre garde LLMix actif
        <small>
          l'API continue de répondre ; rouvrez la fenêtre depuis l'icône près de l'horloge, « Quitter » dans son menu
          arrête tout
        </small>
      </span>
    </label>
    <p v-if="error" class="error">{{ error }}</p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; display: flex; flex-direction: column; gap: 10px; }
h2 { margin: 0 0 4px; font-size: 1.1rem; }
.modes { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; }
.mode { display: flex; gap: 8px; align-items: flex-start; border: 1px solid var(--border); border-radius: 8px; padding: 10px 12px; cursor: pointer; }
.mode.on { border-color: var(--accent); background: var(--accent-soft); }
.mode input { margin-top: 3px; }
.inline { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.inline input { width: 70px; }
.check { display: flex; gap: 10px; align-items: flex-start; cursor: pointer; }
.check input { margin-top: 3px; }
small { display: block; color: var(--muted); font-size: 0.8rem; }
.inline small { display: inline; }
.error { color: var(--danger); }
@media (max-width: 900px) { .modes { grid-template-columns: 1fr; } }
</style>
