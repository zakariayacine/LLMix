<script setup lang="ts">
/** Optional choice: "défaut" = null (flag not passed). */
const props = defineProps<{
  modelValue: string | null;
  label: string;
  flag: string;
  options: string[];
  hint?: string;
}>();
const emit = defineEmits<{ "update:modelValue": [string | null] }>();
</script>

<template>
  <label class="field" :title="props.hint">
    <span class="lbl">{{ props.label }} <code>{{ props.flag }}</code></span>
    <select
      :value="props.modelValue ?? ''"
      @change="emit('update:modelValue', ($event.target as HTMLSelectElement).value || null)"
    >
      <option value="">défaut</option>
      <option v-for="o in props.options" :key="o" :value="o">{{ o }}</option>
    </select>
  </label>
</template>
