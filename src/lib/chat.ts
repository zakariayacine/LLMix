// Chat page state. Kept outside the component: changing page does not lose the
// conversation nor interrupt the answer.
import { reactive } from "vue";
import { api, type ChatMessage } from "./api";
import { server, serverLive } from "./server";

export interface Turn {
  role: "user" | "assistant";
  content: string;
  reasoning: string;
  /** Statistics line under a finished answer. */
  stats: { ttft: number | null; tokens: number | null; tps: number | null } | null;
  stopped: boolean;
  /** Cut by the length limit or the context size. */
  truncated: boolean;
}

export const chat = reactive({
  turns: [] as Turn[],
  draft: "",
  busy: false,
  error: "",
  system: "",
  temperature: null as number | null,
  maxTokens: null as number | null,
  thinking: true,
});

const turn = (role: Turn["role"], content = ""): Turn => ({
  role, content, reasoning: "", stats: null, stopped: false, truncated: false,
});

// Changes with each new conversation, so that a late answer is not added to the next one.
let session = 0;
// The request reached the backend (before that, it is still starting the model).
let sent = false;

const FRENCH: [RegExp, string][] = [
  [/exceeds the available context size/i, "La conversation dépasse le contexte du modèle. Commencez une nouvelle conversation."],
  [/no model is running/i, "Le modèle s'est arrêté. Consultez l'accueil pour voir l'erreur."],
  [/too many requests waiting/i, "Trop de demandes en attente, réessayez dans un instant."],
];
const explain = (e: unknown) => {
  const s = String(e);
  return FRENCH.find(([re]) => re.test(s))?.[1] ?? s;
};

async function answer() {
  const mine = ++session;
  chat.busy = true;
  chat.error = "";
  sent = false;
  const messages: ChatMessage[] = chat.turns
    .filter((t) => t.content)
    .map((t) => ({ role: t.role, content: t.content }));
  if (chat.system.trim()) messages.unshift({ role: "system", content: chat.system.trim() });
  chat.turns.push(turn("assistant"));
  const reply = chat.turns[chat.turns.length - 1];
  try {
    if (!serverLive.value) server.status = await api.serverStart();
    if (mine !== session) return;
    sent = true;
    const start = performance.now();
    let ttft: number | null = null;
    const complete = await api.chatSend(
      {
        messages,
        ...(typeof chat.temperature === "number" ? { temperature: chat.temperature } : {}),
        ...(typeof chat.maxTokens === "number" ? { max_tokens: chat.maxTokens } : {}),
        // Only sent to turn it off: models without a thinking mode ignore it.
        ...(chat.thinking ? {} : { chat_template_kwargs: { enable_thinking: false } }),
      },
      (c) => {
        const choice = c.choices?.[0];
        const { content, reasoning_content } = choice?.delta ?? {};
        if ((content || reasoning_content) && ttft === null) ttft = (performance.now() - start) / 1000;
        if (reasoning_content) reply.reasoning += reasoning_content;
        if (content) reply.content += content;
        if (choice?.finish_reason === "length") reply.truncated = true;
        if (c.timings) {
          reply.stats = { ttft, tokens: c.timings.predicted_n ?? null, tps: c.timings.predicted_per_second ?? null };
        }
      },
    );
    if (!complete) reply.stopped = true;
  } catch (e) {
    if (mine === session) chat.error = explain(e);
  } finally {
    if (mine === session) {
      chat.busy = false;
      const last = chat.turns[chat.turns.length - 1];
      if (last?.role === "assistant" && !last.content && !last.reasoning) chat.turns.pop();
    }
  }
}

export function send() {
  const text = chat.draft.trim();
  if (!text || chat.busy) return;
  chat.turns.push(turn("user", text));
  chat.draft = "";
  return answer();
}

/** Answer the last question again. */
export function retry() {
  if (chat.busy) return;
  if (chat.turns[chat.turns.length - 1]?.role === "assistant") chat.turns.pop();
  if (chat.turns.length) return answer();
}

export function stop() {
  if (!chat.busy) return;
  if (sent) return api.chatStop();
  // Not asked yet: forget the question's answer, the model keeps loading.
  session++;
  chat.busy = false;
  chat.turns.pop();
}

export function reset() {
  stop();
  session++;
  chat.turns = [];
  chat.error = "";
  chat.busy = false;
}
