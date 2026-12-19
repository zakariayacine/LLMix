<script setup lang="ts">
/** Optional number field: empty = null (llama-server default). */
const props = defineProps<{
  modelValue: number | null;
  label: string;
  flag: string;
  hint?: string;
  min?: number;
  max?: number;
  step?: number;
  placeholder?: string;
}>();
const emit = defineEmits<{ "update:modelValue": [number | null] }>();

function onInput(e: Event) {
  const raw = (e.target as HTMLInputElement).value.trim().replace(",", ".");
  const n = Number(raw);
  emit("update:modelValue", raw === "" || Number.isNaN(n) ? null : n);
}
</script>

<template>
  <label class="field" :title="props.hint">
    <span class="lbl">{{ props.label }} <code>{{ props.flag }}</code></span>
    <input
      type="number"
      :value="props.modelValue ?? ''"
      :min="props.min"
      :max="props.max"
      :step="props.step ?? 1"
      :placeholder="props.placeholder ?? 'défaut'"
      @input="onInput"
    />
  </label>
</template>
