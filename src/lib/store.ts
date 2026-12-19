import { reactive } from "vue";
import type { ModelEntry } from "./api";

/** State shared between panels. */
export const store = reactive({
  selectedModel: null as ModelEntry | null,
});
