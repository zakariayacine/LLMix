<script setup lang="ts">
import { ref } from "vue";
import KeysPanel from "./KeysPanel.vue";
import UsagePanel from "./UsagePanel.vue";
import { desktopKeysApi } from "../lib/keys-api-desktop";
import { refreshGateway } from "../lib/server";

const usage = ref<InstanceType<typeof UsagePanel> | null>(null);
const keys = ref<InstanceType<typeof KeysPanel> | null>(null);

function changed() {
  usage.value?.load();
  refreshGateway(); // active key count on the home page
}
</script>

<template>
  <KeysPanel ref="keys" :api="desktopKeysApi" @changed="changed" />
  <UsagePanel ref="usage" :api="desktopKeysApi" @refreshed="keys?.load()" />
</template>
