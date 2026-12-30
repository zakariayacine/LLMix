<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from "vue";
import { chat, reset, retry, send, stop, type Turn } from "../lib/chat";
import { server, serverState, tps } from "../lib/server";

const list = ref<HTMLElement | null>(null);
const input = ref<HTMLTextAreaElement | null>(null);
const copied = ref(-1);
let follow = true;

const last = computed(() => chat.turns[chat.turns.length - 1]);
// The model answers one request at a time: was it already taken when we sent ours?
const behind = ref(false);
watch(() => chat.busy, (busy) => (behind.value = busy && !!server.gateway?.active));
const waiting = computed(() => {
  if (!chat.busy || last.value?.content || last.value?.reasoning) return "";
  if (serverState.value !== "running") return "Chargement du modèle…";
  if (behind.value && server.gateway?.queued) return "En attente : une autre application utilise le modèle…";
  return "Lecture du message…";
});

/** Text and ``` code blocks, in order. Rendered as plain text, never as HTML. */
function parts(text: string) {
  return text.split("```").map((t, i) => {
    if (i % 2 === 0) return { code: false, text: t.trim() };
    const nl = t.indexOf("\n");
    return { code: true, text: (nl >= 0 ? t.slice(nl + 1) : t).trimEnd() };
  }).filter((p) => p.text);
}

function statsLine(t: Turn) {
  const s = t.stats;
  return [
    t.stopped && "Arrêté",
    t.truncated && "Coupé : longueur maximale atteinte",
    s?.tokens != null && `${s.tokens} tokens`,
    s?.tps != null && `${tps(s.tps)} tokens/s`,
    s?.ttft != null && `premier token en ${s.ttft.toFixed(1)} s`,
  ].filter(Boolean).join(" · ");
}

async function copy(i: number) {
  await navigator.clipboard.writeText(chat.turns[i].content);
  copied.value = i;
  setTimeout(() => (copied.value = -1), 1500);
}

function onKey(e: KeyboardEvent) {
  if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
  e.preventDefault();
  submit();
}
function submit() {
  follow = true;
  send();
}
function restart() {
  reset();
  input.value?.focus();
}

// Follow the answer, unless the user scrolled up to read.
function onScroll() {
  const el = list.value;
  if (el) follow = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
}
async function toBottom() {
  await nextTick();
  if (follow && list.value) list.value.scrollTop = list.value.scrollHeight;
}
watch(() => [chat.turns.length, last.value?.content.length, last.value?.reasoning.length, chat.error], toBottom);
onMounted(() => {
  toBottom();
  input.value?.focus();
});
</script>

<template>
  <section class="chat">
    <div class="bar">
      <details class="options">
        <summary>Options</summary>
        <div class="grid">
          <label class="wide">
            Consigne système
            <textarea v-model="chat.system" rows="2" placeholder="Ex. : Réponds en français, en deux phrases."></textarea>
          </label>
          <label>Température <input v-model.number="chat.temperature" type="number" min="0" max="2" step="0.1" placeholder="auto" /></label>
          <label>Tokens max. <input v-model.number="chat.maxTokens" type="number" min="1" step="128" placeholder="illimité" /></label>
          <label class="check"><input v-model="chat.thinking" type="checkbox" /> Laisser le modèle réfléchir avant de répondre</label>
        </div>
      </details>
      <button :disabled="!chat.turns.length" @click="restart">Nouvelle conversation</button>
    </div>

    <div ref="list" class="list" @scroll="onScroll">
      <p v-if="!chat.turns.length" class="empty">
        Écrivez un message pour tester le modèle.
        <template v-if="serverState === 'stopped' || serverState === 'crashed'"> Il démarrera à l'envoi.</template>
      </p>
      <article v-for="(t, i) in chat.turns" :key="i" class="turn" :class="t.role">
        <span class="sr">{{ t.role === "user" ? "Vous" : "Modèle" }}</span>
        <details v-if="t.reasoning" class="think" :open="chat.busy && t === last && !t.content">
          <summary>{{ chat.busy && t === last && !t.content ? "Réflexion en cours…" : "Réflexion" }}</summary>
          <div class="text">{{ t.reasoning.trim() }}</div>
        </details>
        <template v-for="(p, j) in parts(t.content)" :key="j">
          <pre v-if="p.code"><code>{{ p.text }}</code></pre>
          <div v-else class="text">{{ p.text }}</div>
        </template>
        <div v-if="waiting && t === last" class="wait" role="status">{{ waiting }}</div>
        <div v-if="t.role === 'assistant' && !(chat.busy && t === last)" class="foot">
          <span>{{ statsLine(t) }}</span>
          <button v-if="t.content" class="link" @click="copy(i)">{{ copied === i ? "Copié ✓" : "Copier" }}</button>
          <button v-if="t === last" class="link" @click="retry">Régénérer</button>
        </div>
      </article>
      <p v-if="chat.error" class="error" role="alert">
        {{ chat.error }} <button class="link" @click="retry">Réessayer</button>
      </p>
    </div>

    <form class="compose" @submit.prevent="submit">
      <textarea
        ref="input"
        v-model="chat.draft"
        rows="3"
        aria-label="Message"
        placeholder="Votre message (Entrée pour envoyer, Maj+Entrée pour une nouvelle ligne)"
        @keydown="onKey"
      ></textarea>
      <button v-if="chat.busy" type="button" class="action" @click="stop">Arrêter</button>
      <button v-else type="submit" class="action primary" :disabled="!chat.draft.trim()">Envoyer</button>
    </form>
  </section>
</template>

<style scoped>
.chat { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 12px; }
.bar { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; }
.options { flex: 1; }
summary { cursor: pointer; color: var(--muted); font-size: 0.88rem; }
.grid { display: flex; flex-wrap: wrap; gap: 10px 18px; margin-top: 10px; font-size: 0.88rem; }
.grid label { display: flex; align-items: center; gap: 8px; }
.grid .wide { flex: 1 0 100%; flex-direction: column; align-items: stretch; gap: 4px; }
.grid input[type="number"] { width: 90px; }
textarea, input[type="number"] {
  font: inherit; color: var(--text); background: var(--panel); border: 1px solid var(--border); border-radius: 8px; padding: 7px 10px;
}
textarea { resize: none; box-sizing: border-box; }
textarea:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.list {
  flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 16px;
  background: var(--panel); border: 1px solid var(--border); border-radius: 12px; padding: 18px 20px;
}
.empty { margin: auto; color: var(--muted); }
.turn { display: flex; flex-direction: column; gap: 8px; line-height: 1.55; min-width: 0; }
.turn.user { align-self: flex-end; max-width: 80%; background: var(--accent-soft); border-radius: 12px; padding: 8px 14px; }
.text { white-space: pre-wrap; overflow-wrap: anywhere; }
pre { margin: 0; background: var(--code); border-radius: 8px; padding: 10px 12px; overflow-x: auto; font-size: 0.85rem; }
.think .text { color: var(--muted); font-size: 0.88rem; margin-top: 6px; }
.wait { color: var(--muted); animation: pulse 1.4s ease-in-out infinite; }
.foot { display: flex; flex-wrap: wrap; gap: 12px; font-size: 0.8rem; color: var(--muted); }
.link { background: none; border: none; padding: 0; color: var(--accent); font-size: inherit; }
.error { margin: 0; color: var(--danger); }
.compose { display: flex; gap: 10px; align-items: stretch; }
.compose textarea { flex: 1; }
.action { min-width: 96px; font-weight: 600; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
@media (prefers-reduced-motion: reduce) { .wait { animation: none; } }
</style>
