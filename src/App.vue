<script setup lang="ts">
import EnginePanel from "./components/EnginePanel.vue";
import HardwarePanel from "./components/HardwarePanel.vue";
import ModelsPanel from "./components/ModelsPanel.vue";
import ProfilesPanel from "./components/ProfilesPanel.vue";
import ServerPanel from "./components/ServerPanel.vue";
import { ref } from "vue";
import GatewayPanel from "./components/GatewayPanel.vue";
import KeysPanel from "./components/KeysPanel.vue";
import UsagePanel from "./components/UsagePanel.vue";
import { desktopKeysApi } from "./lib/keys-api";

const usage = ref<InstanceType<typeof UsagePanel> | null>(null);
const keys = ref<InstanceType<typeof KeysPanel> | null>(null);
</script>

<template>
  <main>
    <h1>LLMix</h1>
    <ServerPanel />
    <GatewayPanel />
    <KeysPanel ref="keys" :api="desktopKeysApi" @changed="usage?.load()" />
    <UsagePanel ref="usage" :api="desktopKeysApi" @refreshed="keys?.load()" />
    <HardwarePanel />
    <ModelsPanel />
    <ProfilesPanel />
    <EnginePanel />
  </main>
</template>

<style>
:root {
  --bg: #f6f7f9;
  --panel: #ffffff;
  --border: #e2e5ea;
  --text: #1c1f24;
  --muted: #6b7280;
  --danger: #c0392b;
  --ok: #1e8e4e;
  --warn: #b26a00;
  --accent: #3b6fe0;
  --code: #eef0f3;
  font-family: "Segoe UI", system-ui, sans-serif;
  font-size: 14px;
  color: var(--text);
  background: var(--bg);
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #15171b;
    --panel: #1d2026;
    --border: #2c3038;
    --text: #e6e8eb;
    --muted: #9aa1ab;
    --danger: #ff6b5e;
    --ok: #4cc38a;
    --warn: #f0b44c;
    --accent: #6c95f5;
    --code: #262a31;
  }
}
body { margin: 0; }
main { max-width: 960px; margin: 0 auto; padding: 20px; }
h1 { font-size: 1.4rem; margin: 0 0 16px; }
button {
  font: inherit; padding: 5px 12px; border-radius: 6px; cursor: pointer;
  border: 1px solid var(--border); background: var(--panel); color: var(--text);
}
button:disabled { opacity: 0.6; cursor: default; }
</style>
