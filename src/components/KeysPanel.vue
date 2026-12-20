<script setup lang="ts">
import { onMounted, ref } from "vue";
import { fmtDate, fmtInt, keyState, type KeyInfo, type KeyParams, type KeysApi } from "../lib/keys-api";

const props = defineProps<{ api: KeysApi }>();
const emit = defineEmits<{ changed: [] }>();

const DAY = 24 * 3600 * 1000;
const EXPIRY = [
  { label: "Jamais", days: 0 },
  { label: "7 jours", days: 7 },
  { label: "30 jours", days: 30 },
  { label: "90 jours", days: 90 },
  { label: "1 an", days: 365 },
  { label: "Date précise…", days: -1 },
];

const keys = ref<KeyInfo[]>([]);
const error = ref("");
const busy = ref(false);
const secret = ref<{ name: string; value: string } | null>(null);
const copied = ref(false);

// create / edit form
const editing = ref<number | null>(null); // null: create
const showForm = ref(false);
const form = ref({ name: "", expiry: 0, date: "", rpm: 60 as number | null, daily: null as number | null });

function resetForm() {
  editing.value = null;
  form.value = { name: "", expiry: 0, date: "", rpm: 60, daily: null };
}

function openCreate() {
  resetForm();
  showForm.value = true;
}

function openEdit(k: KeyInfo) {
  editing.value = k.id;
  form.value = {
    name: k.name,
    expiry: k.expires_at ? -1 : 0,
    date: k.expires_at ? new Date(k.expires_at - new Date().getTimezoneOffset() * 60000).toISOString().slice(0, 10) : "",
    rpm: k.rpm,
    daily: k.daily_tokens,
  };
  showForm.value = true;
}

function params(): KeyParams {
  const f = form.value;
  let expires_at: number | null = null;
  if (f.expiry > 0) expires_at = Date.now() + f.expiry * DAY;
  else if (f.expiry < 0 && f.date) expires_at = new Date(`${f.date}T23:59:59`).getTime();
  const num = (v: number | null) => (v === null || (v as unknown) === "" || Number.isNaN(v) ? null : Number(v));
  return { name: f.name, expires_at, rpm: num(f.rpm), daily_tokens: num(f.daily) };
}

async function run(fn: () => Promise<unknown>) {
  busy.value = true;
  error.value = "";
  try {
    await fn();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

const load = () => run(async () => (keys.value = await props.api.list()));

const submit = () =>
  run(async () => {
    if (editing.value === null) {
      const c = await props.api.create(params());
      secret.value = { name: c.key.name, value: c.secret };
      copied.value = false;
    } else {
      await props.api.update(editing.value, params());
    }
    showForm.value = false;
    keys.value = await props.api.list();
    emit("changed");
  });

const revoke = (k: KeyInfo) =>
  run(async () => {
    if (!confirm(`Révoquer la clé « ${k.name} » ? Les applications qui l'utilisent seront refusées immédiatement.`)) return;
    await props.api.revoke(k.id);
    keys.value = await props.api.list();
    emit("changed");
  });

const remove = (k: KeyInfo) =>
  run(async () => {
    if (!confirm(`Supprimer définitivement « ${k.name} » ? Son historique d'usage est conservé.`)) return;
    await props.api.remove(k.id);
    keys.value = await props.api.list();
    emit("changed");
  });

async function copySecret() {
  if (!secret.value) return;
  await navigator.clipboard.writeText(secret.value.value);
  copied.value = true;
}

const STATE_LABEL = { active: "active", revoked: "révoquée", expired: "expirée" } as const;

onMounted(load);
defineExpose({ load });
</script>

<template>
  <section class="card">
    <header>
      <h2>Clés API</h2>
      <button class="primary" :disabled="busy" @click="openCreate">Nouvelle clé</button>
    </header>

    <div v-if="secret" class="secret" role="alert">
      <div>
        <strong>Clé « {{ secret.name }} » créée.</strong>
        Copiez-la maintenant : elle ne sera plus jamais affichée (seule son empreinte est conservée).
      </div>
      <div class="row">
        <code class="value">{{ secret.value }}</code>
        <button @click="copySecret">{{ copied ? "Copiée" : "Copier" }}</button>
        <button @click="secret = null">J'ai copié la clé</button>
      </div>
    </div>

    <form v-if="showForm" class="form" @submit.prevent="submit">
      <label class="field">
        <span>Nom</span>
        <input v-model="form.name" required maxlength="100" placeholder="ex. portable, n8n, script…" />
      </label>
      <label class="field">
        <span>Expiration</span>
        <select v-model.number="form.expiry">
          <option v-for="o in EXPIRY" :key="o.days" :value="o.days">{{ o.label }}</option>
        </select>
      </label>
      <label v-if="form.expiry < 0" class="field">
        <span>Expire le</span>
        <input v-model="form.date" type="date" required />
      </label>
      <label class="field">
        <span>Requêtes / minute</span>
        <input v-model.number="form.rpm" type="number" min="1" placeholder="illimité" />
      </label>
      <label class="field">
        <span>Tokens / 24 h</span>
        <input v-model.number="form.daily" type="number" min="1" step="1000" placeholder="illimité" />
      </label>
      <div class="row">
        <button class="primary" type="submit" :disabled="busy">{{ editing === null ? "Créer" : "Enregistrer" }}</button>
        <button type="button" @click="showForm = false">Annuler</button>
      </div>
      <p v-if="editing !== null && form.expiry > 0" class="muted small">
        La nouvelle durée part d'aujourd'hui.
      </p>
    </form>

    <p v-if="error" class="error">{{ error }}</p>

    <table v-if="keys.length">
      <thead>
        <tr>
          <th>Nom</th>
          <th>Clé</th>
          <th>État</th>
          <th>Limites</th>
          <th class="num">24 h</th>
          <th>Dernier usage</th>
          <th>Expire</th>
          <th></th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="k in keys" :key="k.id" :class="keyState(k)">
          <td>{{ k.name }}</td>
          <td><code>{{ k.prefix }}</code></td>
          <td><span class="badge" :class="keyState(k)">{{ STATE_LABEL[keyState(k)] }}</span></td>
          <td class="small">
            {{ k.rpm ? `${k.rpm} req/min` : "∞ req/min" }}<br />
            {{ k.daily_tokens ? `${fmtInt(k.daily_tokens)} tok/24 h` : "∞ tokens" }}
          </td>
          <td class="num small">
            {{ fmtInt(k.requests_24h) }} req<br />{{ fmtInt(k.tokens_24h) }} tok
          </td>
          <td class="small">{{ fmtDate(k.last_used_at) }}</td>
          <td class="small">{{ k.expires_at ? fmtDate(k.expires_at) : "jamais" }}</td>
          <td class="actions">
            <template v-if="keyState(k) === 'active'">
              <button class="small-btn" :disabled="busy" @click="openEdit(k)">Modifier</button>
              <button class="small-btn danger" :disabled="busy" @click="revoke(k)">Révoquer</button>
            </template>
            <button v-else class="small-btn danger" :disabled="busy" @click="remove(k)">Supprimer</button>
          </td>
        </tr>
      </tbody>
    </table>
    <p v-else-if="!busy" class="muted">
      Aucune clé. Créez-en une pour que des applications puissent appeler l'API.
    </p>
  </section>
</template>

<style scoped>
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px 20px; margin-top: 16px; }
header { display: flex; justify-content: space-between; align-items: center; }
h2 { margin: 0; font-size: 1.1rem; }
.row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
.secret { margin-top: 12px; padding: 12px; border: 1px solid var(--ok); border-radius: 8px; display: flex; flex-direction: column; gap: 8px; }
.secret .value { background: var(--code); padding: 6px 10px; border-radius: 6px; font-size: 0.9rem; user-select: all; word-break: break-all; }
.form { display: flex; flex-wrap: wrap; gap: 12px 16px; align-items: flex-end; margin-top: 12px; padding: 12px; border: 1px solid var(--border); border-radius: 8px; }
.field { display: flex; flex-direction: column; gap: 4px; font-size: 0.85rem; }
input, select { font: inherit; padding: 4px 8px; border-radius: 6px; border: 1px solid var(--border); background: var(--panel); color: var(--text); }
input[type="number"] { width: 130px; }
table { width: 100%; border-collapse: collapse; margin-top: 12px; font-size: 0.9rem; }
th { text-align: left; color: var(--muted); font-weight: 500; font-size: 0.8rem; padding: 4px 6px; border-bottom: 1px solid var(--border); }
td { padding: 6px; border-bottom: 1px solid var(--border); vertical-align: middle; }
tr.revoked td, tr.expired td { opacity: 0.6; }
.num { text-align: right; }
.small { font-size: 0.8rem; }
.badge { font-size: 0.75rem; padding: 2px 8px; border-radius: 10px; background: var(--code); }
.badge.active { background: var(--ok); color: #fff; }
.badge.revoked { background: var(--danger); color: #fff; }
.actions { white-space: nowrap; text-align: right; }
.small-btn { font-size: 0.8rem; padding: 2px 8px; margin-left: 4px; }
.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
.danger { color: var(--danger); }
.error { color: var(--danger); }
.muted { color: var(--muted); }
</style>
