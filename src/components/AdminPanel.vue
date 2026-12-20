<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { openUrl } from "@tauri-apps/plugin-opener";
import { api, type GatewayStatus } from "../lib/api";

const info = ref<{ configured: boolean; min_length: number } | null>(null);
const gateway = ref<GatewayStatus | null>(null);
const pw = ref("");
const pw2 = ref("");
const editing = ref(false);
const busy = ref(false);
const error = ref("");
const done = ref("");

const urls = computed(() => (gateway.value?.urls ?? []).map((u) => u.replace(/\/v1$/, "/admin/")));
const local = computed(() => urls.value[0] ?? null);
const remoteUrls = computed(() => (gateway.value?.config.admin_remote ? urls.value.slice(1) : []));

async function load() {
  [info.value, gateway.value] = await Promise.all([api.adminInfo(), api.gatewayStatus()]);
}

async function save() {
  error.value = "";
  done.value = "";
  if (pw.value !== pw2.value) {
    error.value = "Les deux mots de passe diffèrent.";
    return;
  }
  busy.value = true;
  try {
    const wasConfigured = info.value?.configured;
    info.value = await api.adminSetPassword(pw.value);
    pw.value = pw2.value = "";
    editing.value = false;
    done.value = wasConfigured
      ? "Mot de passe modifié. Les sessions web ouvertes ont été fermées."
      : "Mot de passe défini : l'administration web est accessible.";
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

onMounted(load);
</script>

<template>
  <section v-if="info" class="card" :class="{ setup: !info.configured }">
    <header>
      <h2>Administration web</h2>
      <div v-if="info.configured && local" class="row">
        <button @click="openUrl(local)">Ouvrir dans le navigateur</button>
        <button v-if="!editing" @click="editing = true">Changer le mot de passe</button>
      </div>
    </header>

    <p v-if="!info.configured" class="intro">
      <strong>Premier lancement :</strong> choisissez le mot de passe de l'administration web (gestion des clés API et
      journal d'usage depuis un navigateur). Il est stocké haché (Argon2id).
    </p>
    <p v-else class="muted small">
      <template v-if="local">
        <code>{{ local }}</code>
        <template v-for="u in remoteUrls" :key="u"> · <code>{{ u }}</code></template>
        <span v-if="!gateway?.config.admin_remote"> — depuis cette machine uniquement</span>
      </template>
      <template v-else>Passerelle arrêtée : l'administration web n'est pas joignable.</template>
    </p>

    <form v-if="!info.configured || editing" class="form" @submit.prevent="save">
      <label class="field">
        <span>Mot de passe ({{ info.min_length }} caractères min.)</span>
        <input v-model="pw" type="password" autocomplete="new-password" :minlength="info.min_length" required />
      </label>
      <label class="field">
        <span>Confirmation</span>
        <input v-model="pw2" type="password" autocomplete="new-password" required />
      </label>
      <button class="primary" type="submit" :disabled="busy || pw.length < info.min_length">
        {{ info.configured ? "Enregistrer" : "Définir le mot de passe" }}
      </button>
      <button v-if="editing" type="button" @click="editing = false">Annuler</button>
    </form>
    <p v-if="error" class="error">{{ error }}</p>
    <p v-if="done" class="ok small">{{ done }}</p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-bottom: 16px; }
.card.setup { border-color: var(--warn); }
header { display: flex; justify-content: space-between; align-items: center; gap: 12px; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; }
.intro { margin: 10px 0 0; }
.form { display: flex; flex-wrap: wrap; gap: 12px 16px; align-items: flex-end; margin-top: 12px; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 0.85rem; }
input { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); width: 220px; }
code { background: var(--code); padding: 2px 6px; border-radius: 4px; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.small { font-size: 0.85rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
.ok { color: var(--ok); }
</style>
