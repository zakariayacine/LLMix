<script setup lang="ts">
import { onMounted, ref } from "vue";
import { api, type Prefs } from "../lib/api";

const prefs = ref<Prefs | null>(null);
const error = ref("");
const busy = ref(false);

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
    <h2>Démarrage et barre des tâches</h2>
    <label class="check">
      <input v-model="prefs.launch_at_login" type="checkbox" :disabled="busy" @change="save" />
      <span>
        Lancer LLMix avec Windows
        <small>discrètement, dans la zone de notification</small>
      </span>
    </label>
    <label class="check">
      <input v-model="prefs.autostart_model" type="checkbox" :disabled="busy" @change="save" />
      <span>
        Démarrer le modèle au lancement de LLMix
        <small>avec le modèle et le profil actifs</small>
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
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; display: flex; flex-direction: column; gap: 10px; }
h2 { margin: 0 0 4px; font-size: 1.1rem; }
.check { display: flex; gap: 10px; align-items: flex-start; cursor: pointer; }
.check input { margin-top: 3px; }
small { display: block; color: var(--muted); font-size: 0.8rem; }
.error { color: var(--danger); }
</style>
