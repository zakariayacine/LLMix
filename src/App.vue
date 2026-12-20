<script setup lang="ts">
import EnginePanel from "./components/EnginePanel.vue";
import HardwarePanel from "./components/HardwarePanel.vue";
import ModelsPanel from "./components/ModelsPanel.vue";
import PrefsPanel from "./components/PrefsPanel.vue";
import ProfilesPanel from "./components/ProfilesPanel.vue";
import ServerPanel from "./components/ServerPanel.vue";
import { ref } from "vue";
import AdminPanel from "./components/AdminPanel.vue";
import BenchPanel from "./components/BenchPanel.vue";
import GatewayPanel from "./components/GatewayPanel.vue";
import KeysPanel from "./components/KeysPanel.vue";
import UsagePanel from "./components/UsagePanel.vue";
import { desktopKeysApi } from "./lib/keys-api-desktop";

const usage = ref<InstanceType<typeof UsagePanel> | null>(null);
const keys = ref<InstanceType<typeof KeysPanel> | null>(null);
</script>

<template>
  <main>
    <h1>LLMix</h1>
    <AdminPanel />
    <ServerPanel />
    <GatewayPanel />
    <KeysPanel ref="keys" :api="desktopKeysApi" @changed="usage?.load()" />
    <UsagePanel ref="usage" :api="desktopKeysApi" @refreshed="keys?.load()" />
    <HardwarePanel />
    <ModelsPanel />
    <ProfilesPanel />
    <BenchPanel />
    <EnginePanel />
    <PrefsPanel />
  </main>
</template>
