<script setup lang="ts">
import { onMounted, ref } from "vue";
import KeysPanel from "../components/KeysPanel.vue";
import UsagePanel from "../components/UsagePanel.vue";
import { call, httpKeysApi, setOnUnauthorized, type AdminStatus, type Session } from "./http";

const session = ref<Session | null>(null);
const status = ref<AdminStatus | null>(null);
const password = ref("");
const error = ref("");
const busy = ref(false);

const usage = ref<InstanceType<typeof UsagePanel> | null>(null);
const keys = ref<InstanceType<typeof KeysPanel> | null>(null);

// password change
const showPw = ref(false);
const pw = ref({ current: "", next: "", confirm: "" });
const pwMsg = ref("");

const MODEL_LABEL = { ready: "prêt", loading: "en chargement", stopped: "arrêté" } as const;

async function refresh() {
  error.value = "";
  try {
    session.value = await call<Session>("GET", "session");
    if (session.value.authenticated) status.value = await call<AdminStatus>("GET", "status");
  } catch (e) {
    error.value = String((e as Error).message ?? e);
  }
}

async function login() {
  busy.value = true;
  error.value = "";
  try {
    await call("POST", "login", { password: password.value });
    password.value = "";
    await refresh();
  } catch (e) {
    error.value = (e as Error).message;
  } finally {
    busy.value = false;
  }
}

async function logout() {
  await call("POST", "logout").catch(() => {});
  await refresh();
}

async function changePassword() {
  pwMsg.value = "";
  if (pw.value.next !== pw.value.confirm) {
    pwMsg.value = "Les deux nouveaux mots de passe diffèrent.";
    return;
  }
  busy.value = true;
  try {
    await call("POST", "password", { current: pw.value.current, new: pw.value.next });
    pw.value = { current: "", next: "", confirm: "" };
    showPw.value = false;
    // all sessions were closed: log in again
    await refresh();
    error.value = "Mot de passe modifié : reconnectez-vous.";
  } catch (e) {
    pwMsg.value = (e as Error).message;
  } finally {
    busy.value = false;
  }
}

setOnUnauthorized(() => {
  if (session.value) session.value.authenticated = false;
});
onMounted(refresh);
</script>

<template>
  <main>
    <header class="top">
      <h1>LLMix · Administration</h1>
      <div v-if="session?.authenticated" class="row">
        <span v-if="status" class="muted small">
          Modèle {{ MODEL_LABEL[status.model_state] }}<template v-if="status.model"> : {{ status.model }}</template>
          · v{{ status.version }}
        </span>
        <button @click="showPw = !showPw">Mot de passe</button>
        <button @click="logout">Se déconnecter</button>
      </div>
    </header>

    <p v-if="!session && !error" class="muted">Chargement…</p>

    <section v-else-if="session && !session.configured" class="card narrow">
      <h2>Administration non configurée</h2>
      <p>
        Aucun mot de passe n'est encore défini. Ouvrez la fenêtre LLMix sur l'ordinateur qui l'exécute et créez-le dans
        le panneau « Administration web ».
      </p>
      <button @click="refresh">Réessayer</button>
    </section>

    <form v-else-if="session && !session.authenticated" class="card narrow" @submit.prevent="login">
      <h2>Connexion</h2>
      <label class="field">
        <span>Mot de passe</span>
        <input v-model="password" type="password" autocomplete="current-password" required autofocus />
      </label>
      <button class="primary" type="submit" :disabled="busy || !password">Se connecter</button>
    </form>

    <template v-else-if="session?.authenticated">
      <form v-if="showPw" class="card narrow" @submit.prevent="changePassword">
        <h2>Changer le mot de passe</h2>
        <label class="field">
          <span>Mot de passe actuel</span>
          <input v-model="pw.current" type="password" autocomplete="current-password" required />
        </label>
        <label class="field">
          <span>Nouveau mot de passe (10 caractères min.)</span>
          <input v-model="pw.next" type="password" autocomplete="new-password" minlength="10" required />
        </label>
        <label class="field">
          <span>Confirmation</span>
          <input v-model="pw.confirm" type="password" autocomplete="new-password" required />
        </label>
        <p v-if="pwMsg" class="error">{{ pwMsg }}</p>
        <div class="row">
          <button class="primary" type="submit" :disabled="busy">Enregistrer</button>
          <button type="button" @click="showPw = false">Annuler</button>
        </div>
      </form>
      <KeysPanel ref="keys" :api="httpKeysApi" @changed="usage?.load()" />
      <UsagePanel ref="usage" :api="httpKeysApi" @refreshed="keys?.load()" />
    </template>

    <p v-if="error" class="error">{{ error }}</p>
  </main>
</template>

<style scoped>
main { max-width: 960px; margin: 0 auto; padding: 20px; display: flex; flex-direction: column; gap: 16px; }
.top { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; margin-bottom: 8px; }
.top h1 { margin: 0; }
.row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
.narrow { max-width: 420px; display: flex; flex-direction: column; gap: 12px; }
.narrow button, .narrow .row { align-self: flex-start; }
h2 { margin: 0; font-size: 1.1rem; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 0.9rem; }
input { font: inherit; padding: 6px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; align-self: flex-start; }
.small { font-size: 0.85rem; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
</style>
