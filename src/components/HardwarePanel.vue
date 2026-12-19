<script setup lang="ts">
import { onMounted, ref, watch } from "vue";
import { api, gb, type HardwareInfo, type Suggestion } from "../lib/api";
import { store } from "../lib/store";

const hw = ref<HardwareInfo | null>(null);
const sugg = ref<Suggestion | null>(null);
const error = ref("");
const loading = ref(false);

async function refresh() {
  loading.value = true;
  error.value = "";
  try {
    [hw.value, sugg.value] = await Promise.all([
      api.getHardware(),
      api.suggestParams(store.selectedModel?.hint),
    ]);
  } catch (e) {
    error.value = String(e);
  } finally {
    loading.value = false;
  }
}

onMounted(refresh);
// Suggestions depend on the selected model (size, layers, KV geometry).
watch(() => store.selectedModel?.path, refresh);
</script>

<template>
  <section class="card">
    <header>
      <h2>Matériel</h2>
      <button :disabled="loading" @click="refresh">{{ loading ? "…" : "Actualiser" }}</button>
    </header>

    <p v-if="error" class="error">{{ error }}</p>

    <dl v-if="hw" class="grid">
      <dt>CPU</dt>
      <dd>
        {{ hw.cpu_name || "Inconnu" }} —
        {{ hw.cpu_physical_cores }} cœurs physiques
        <template v-if="hw.cpu_performance_cores">({{ hw.cpu_performance_cores }} P-cores)</template>,
        {{ hw.cpu_logical_cores }} threads
      </dd>

      <dt>RAM</dt>
      <dd>{{ gb(hw.ram_total_mb) }} ({{ gb(hw.ram_available_mb) }} libres)</dd>

      <template v-for="g in hw.gpus" :key="g.index">
        <dt>GPU {{ g.index }}</dt>
        <dd>
          {{ g.name }} — {{ gb(g.vram_total_mb) }} VRAM ({{ gb(g.vram_used_mb) }} utilisés)
          <span v-if="g.compute_capability" class="muted">· CC {{ g.compute_capability }}</span>
        </dd>
      </template>
      <template v-if="!hw.gpus.length">
        <dt>GPU</dt>
        <dd class="muted">Aucun GPU NVIDIA ({{ hw.nvml_error ?? "NVML indisponible" }})</dd>
      </template>

      <template v-if="hw.driver_version">
        <dt>Pilote</dt>
        <dd>NVIDIA {{ hw.driver_version }}</dd>
      </template>
    </dl>

    <div v-if="sugg" class="sugg">
      <h3>
        Suggestion de départ
        <span class="muted">— {{ store.selectedModel ? store.selectedModel.name : "aucun modèle choisi" }}</span>
      </h3>
      <code>-t {{ sugg.threads }} -ngl {{ sugg.ngl }} -c {{ sugg.ctx }}<template v-if="sugg.cpu_moe"> --cpu-moe</template></code>
      <ul>
        <li v-for="n in sugg.notes" :key="n">{{ n }}</li>
      </ul>
    </div>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; }
header { display: flex; justify-content: space-between; align-items: center; }
h2 { margin: 0; font-size: 1.1rem; }
h3 { margin: 16px 0 8px; font-size: 0.95rem; }
.grid { display: grid; grid-template-columns: 90px 1fr; gap: 6px 12px; margin: 14px 0 0; }
dt { color: var(--muted); }
dd { margin: 0; }
.muted { color: var(--muted); }
.error { color: var(--danger); }
code { display: inline-block; background: var(--code); padding: 6px 10px; border-radius: 6px; }
ul { margin: 8px 0 0; padding-left: 18px; color: var(--muted); font-size: 0.9rem; }
</style>
