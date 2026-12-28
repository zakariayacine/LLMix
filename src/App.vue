<script setup lang="ts">
import { computed, onMounted } from "vue";
import AdminPanel from "./components/AdminPanel.vue";
import BenchPanel from "./components/BenchPanel.vue";
import ChatView from "./components/ChatView.vue";
import EnginePanel from "./components/EnginePanel.vue";
import GatewayPanel from "./components/GatewayPanel.vue";
import HardwarePanel from "./components/HardwarePanel.vue";
import HomeView from "./components/HomeView.vue";
import KeysView from "./components/KeysView.vue";
import ModelsPanel from "./components/ModelsPanel.vue";
import CatalogPanel from "./components/CatalogPanel.vue";
import NavIcon from "./components/NavIcon.vue";
import PrefsPanel from "./components/PrefsPanel.vue";
import ProfilesPanel from "./components/ProfilesPanel.vue";
import ServerPanel from "./components/ServerPanel.vue";
import { initServerStore, serverState, STATE_LABEL } from "./lib/server";
import { go, loadUi, setMode, ui, type Page } from "./lib/ui";

const NAV: { page: Page; label: string; expert?: boolean }[] = [
  { page: "home", label: "Accueil" },
  { page: "chat", label: "Chat" },
  { page: "models", label: "Modèles" },
  { page: "keys", label: "Clés API" },
  { page: "profiles", label: "Profils", expert: true },
  { page: "bench", label: "Benchmark", expert: true },
  { page: "server", label: "Serveur & logs", expert: true },
  { page: "settings", label: "Paramètres" },
];
const nav = computed(() => NAV.filter((n) => !n.expert || ui.mode === "expert"));
const TITLES: Record<Page, string> = {
  home: "Accueil",
  chat: "Chat",
  models: "Modèles",
  keys: "Clés API et usage",
  profiles: "Profils de lancement",
  bench: "Benchmark",
  server: "Serveur et logs",
  settings: "Paramètres",
};

onMounted(async () => {
  await Promise.all([loadUi(), initServerStore()]);
});
</script>

<template>
  <div class="shell">
    <aside class="side">
      <div class="brand">
        <span class="logo" aria-hidden="true">◆</span>
        <span>LLMix</span>
      </div>
      <nav aria-label="Navigation principale">
        <button
          v-for="n in nav"
          :key="n.page"
          class="nav-item"
          :class="{ active: ui.page === n.page }"
          :aria-current="ui.page === n.page ? 'page' : undefined"
          @click="go(n.page)"
        >
          <NavIcon :name="n.page" />
          <span>{{ n.label }}</span>
        </button>
      </nav>

      <div class="side-foot">
        <button class="status-chip" :class="serverState" @click="go('home')">
          <span class="dot" aria-hidden="true"></span>
          Modèle : {{ STATE_LABEL[serverState].toLowerCase() }}
        </button>
        <div class="mode" role="radiogroup" aria-label="Mode de l'interface">
          <button
            role="radio"
            :aria-checked="ui.mode === 'normal'"
            :class="{ on: ui.mode === 'normal' }"
            title="Tout est réglé automatiquement pour votre matériel"
            @click="setMode('normal')"
          >
            Normal
          </button>
          <button
            role="radio"
            :aria-checked="ui.mode === 'expert'"
            :class="{ on: ui.mode === 'expert' }"
            title="Profils, paramètres llama-server, benchmark et logs"
            @click="setMode('expert')"
          >
            Expert
          </button>
        </div>
        <p class="mode-hint">
          {{ ui.mode === "normal" ? "Réglages automatiques, optimisés pour ce PC." : "Tous les paramètres sont modifiables." }}
        </p>
      </div>
    </aside>

    <main class="content" :class="{ 'content-fill': ui.page === 'chat' }">
      <h1>{{ TITLES[ui.page] }}</h1>
      <div class="page">
        <HomeView v-if="ui.page === 'home'" />
        <ChatView v-else-if="ui.page === 'chat'" />
        <template v-else-if="ui.page === 'models'">
          <ModelsPanel />
          <CatalogPanel />
        </template>
        <KeysView v-else-if="ui.page === 'keys'" />
        <ProfilesPanel v-else-if="ui.page === 'profiles'" />
        <BenchPanel v-else-if="ui.page === 'bench'" />
        <ServerPanel v-else-if="ui.page === 'server'" />
        <template v-else-if="ui.page === 'settings'">
          <PrefsPanel />
          <GatewayPanel />
          <AdminPanel />
          <EnginePanel />
          <HardwarePanel v-if="ui.mode === 'expert'" />
        </template>
      </div>
    </main>
  </div>
</template>
