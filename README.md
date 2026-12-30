# LLMix

Application Windows qui lance et gère un LLM local ([llama.cpp](https://github.com/ggml-org/llama.cpp),
build CUDA) et l'expose en **API compatible OpenAI**, protégée par des clés — comme l'API OpenAI, mais chez soi.

- **Moteur** : `llama-server.exe` téléchargé et mis à jour depuis les Releases officielles de llama.cpp
  (variante CUDA adaptée au pilote, empreinte SHA-256 vérifiée, retour à la version précédente).
- **Catalogue Hugging Face** : recherche des dépôts GGUF publics, analyse du modèle à distance, note de
  chaque quantification pour *ce* PC et recommandation ; téléchargement reprenable, vérifié (SHA-256).
- **Modèles** : choix du lecteur et du dossier, détection des GGUF en plusieurs parties, lecture des
  métadonnées (architecture, couches, MoE, couches MTP, quantification).
- **Mode normal** : tous les réglages de `llama-server` calculés automatiquement d'après le matériel et le
  modèle. **Mode expert** : profils (8 Go, 4 Go, perso) dont chaque paramètre est modifiable, benchmark, logs.
- **Démarrage rapide** : *toujours prêt*, *à la demande* (la première requête démarre le modèle) ou manuel ;
  préchargement du modèle dans le cache mémoire de Windows.
- **Chat** : une page pour discuter avec le modèle et le tester sur place, sans clé API.
- **Serveur** : démarrer / arrêter / redémarrer, logs en direct, tokens/s, RAM et VRAM utilisées.
- **Passerelle** : `/v1/chat/completions`, `/v1/completions`, `/v1/models`, streaming SSE ; une requête modèle
  à la fois, file d'attente bornée ; `llama-server` n'écoute que sur `127.0.0.1`.
- **Clés API** : création, expiration, révocation, limite de requêtes par minute et quota de tokens par
  clé, journal d'usage. Clés stockées hachées, affichées une seule fois.
- **Administration web** (`/admin`) protégée par mot de passe, **benchmark** comparatif des profils,
  icône dans la zone de notification, démarrage avec Windows.

## Installation

1. Télécharger `LLMix_x.y.z_x64-setup.exe` depuis les
   [Releases](https://github.com/zakariayacine/LLMix/releases) et le lancer.
   L'installation se fait pour l'utilisateur courant, **sans droits administrateur**.
2. Prérequis :
   - Windows 10/11 64 bits, WebView2 (inclus dans Windows 11, installé automatiquement sinon) ;
   - GPU NVIDIA avec un pilote récent (CUDA 12 ou 13) pour l'accélération ; sans GPU, llama.cpp tourne
     sur le processeur.

Données de l'application :

| Quoi | Où |
|---|---|
| Réglages (profils, passerelle, préférences) | `%APPDATA%\com.llmix.app\settings.json` |
| Moteur llama.cpp | `%LOCALAPPDATA%\com.llmix.app\engine\` |
| Clés, journal d'usage, benchmark | `%LOCALAPPDATA%\com.llmix.app\llmix.db` (SQLite) |

## Premier lancement

L'*Accueil* affiche un guide **Premiers pas** qui coche chaque étape au fur et à mesure :

1. **Installer le moteur llama.cpp** : un clic (≈ 650 Mo : serveur + runtime CUDA adapté au pilote).
2. **Choisir le dossier des modèles** (page *Modèles*) : de préférence sur un SSD, avec 30 à 40 Go libres
   par gros modèle.
3. **Télécharger un modèle** : dans *Télécharger depuis Hugging Face*, rechercher (ex. `Qwen4`) et ouvrir un
   dépôt. LLMix lit l'en-tête du modèle à distance, note chaque version (*Très rapide* : tout en VRAM,
   *Rapide* : MoE avec experts en RAM, *Lent*, *Trop gros*) et en recommande une. Le téléchargement
   reprend où il s'était arrêté s'il est interrompu ; le modèle est sélectionné à la fin.
   Un modèle déjà présent sur le disque se choisit dans la liste au-dessus.
4. **Créer une clé API** (page *Clés API*) : la copier, elle n'est plus affichée ensuite.
5. *Facultatif* : **mot de passe de l'administration web** (page *Paramètres*, 10 caractères minimum). Il
   ne peut être défini que depuis la fenêtre de l'application.
6. **Démarrer**. Le modèle est prêt quand l'état passe à *Prêt*.

### Mode normal et mode expert

Le sélecteur en bas à gauche choisit le mode :

- **Normal** (par défaut) : LLMix calcule tous les réglages d'après le matériel et le modèle — threads sur
  les cœurs performance, contexte jusqu'à 131 072 tokens selon la VRAM libre (besoin
  mesuré par `llama-fit-params`, fourni avec le moteur), `--cpu-moe` et cache GPU des experts dimensionné sur
  la VRAM restante pour un MoE, cache KV `q8_0`, chargement `mmap` si le modèle tient en RAM,
  `--spec-type draft-mtp` si le modèle a des couches MTP. Les options inconnues du moteur installé sont
  retirées ; si le modèle ne se charge pas, des variantes plus prudentes sont essayées automatiquement.
  *Accueil → Réglages calculés pour ce PC* montre la commande et la raison de chaque choix.
- **Expert** : le profil actif est utilisé tel quel. Pages supplémentaires *Profils* (chaque paramètre),
  *Benchmark* et *Serveur & logs*.

### Démarrage rapide

*Paramètres → Démarrage du modèle* :

| Mode | Comportement |
|---|---|
| **Toujours prêt** | le modèle se charge au lancement de LLMix (avec *Lancer LLMix avec Windows* : prêt dès l'ouverture de session) |
| **À la demande** | la première requête API démarre le modèle et attend qu'il soit prêt ; déchargé après N minutes sans requête |
| **Manuel** | bouton *Démarrer* uniquement |

**Préchargement** (activé par défaut) : quand le modèle est arrêté et tient en RAM, LLMix lit ses fichiers
une fois en arrière-plan, en priorité basse, pour que Windows les garde en cache. Avec le chargement `mmap`,
le démarrage suivant ne relit pas le disque. Une requête envoyée pendant un chargement attend (jusqu'à
10 minutes) au lieu d'échouer.

Commande de référence (profil expert *8 Go VRAM*, RTX 3070 Ti 8 Go, Qwen4-35B-A3B UD-Q4_K_M) :

```
llama-server.exe -m Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf --cpu-moe --moe-cache-mib 1000
  --moe-cache-cpu-share 0.9 -lm none -c 16384 -ub 256 -np 1 -fit off -ctk q8_0 -ctv q8_0 -t 8
  --spec-type draft-mtp --spec-draft-n-max 2
```

LLMix ajoute lui-même `--host 127.0.0.1 --port <port interne> --alias <nom du modèle>` : seule la
passerelle est joignable de l'extérieur.

## Utiliser l'API

Adresse par défaut : `http://127.0.0.1:8080/v1` (port et écoute réseau local réglables dans le panneau
*Passerelle*). Chaque requête porte l'en-tête `Authorization: Bearer llx-…`.

Le champ `model` peut contenir n'importe quel nom : la passerelle répond avec le modèle chargé
(son nom exact est donné par `/v1/models`, avec la taille du contexte dans `context_length`).

### Contexte du modèle

L'*Accueil* montre la part du contexte occupée par la dernière requête, et le journal d'usage celle de chaque
requête. L'API ne garde rien en mémoire : c'est au logiciel client de résumer ou couper ses conversations.

Filet de sécurité, désactivé par défaut (*Passerelle → Raccourcir les requêtes trop longues*) : quand
une requête dépasse le contexte, LLMix raccourcit les plus anciens résultats d'outils et réessaie, au lieu de
renvoyer une erreur. Les instructions, les messages de l'utilisateur et du modèle et les 6 derniers messages ne sont
jamais modifiés. La réponse porte alors l'en-tête `x-llmix-trimmed`.

### Moteur figé

Si le moteur ne fait plus aucun progrès pendant 5 minutes sur une requête (pilote graphique bloqué, par
exemple), LLMix le redémarre et renvoie une erreur 503 au client, ou un dernier événement `error` si la réponse
avait commencé. Une longue lecture qui avance n'est jamais coupée. Au-delà de 3 redémarrages en une heure, LLMix
s'arrête et l'indique sur l'*Accueil*. Le journal du moteur figé est gardé dans
`%LOCALAPPDATA%\com.llmix.app\last-freeze.log`.

### curl

```bash
curl http://127.0.0.1:8080/v1/models -H "Authorization: Bearer llx-VOTRE_CLE"

curl http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer llx-VOTRE_CLE" \
  -H "Content-Type: application/json" \
  -d '{"model": "local", "messages": [{"role": "user", "content": "Bonjour !"}]}'

# streaming (SSE)
curl -N http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer llx-VOTRE_CLE" \
  -H "Content-Type: application/json" \
  -d '{"model": "local", "stream": true, "messages": [{"role": "user", "content": "Raconte une histoire courte."}]}'
```

Dans PowerShell, utiliser `curl.exe` (et non l'alias `curl`) avec ces mêmes arguments.

### SDK OpenAI — Python

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8080/v1", api_key="llx-VOTRE_CLE")

reply = client.chat.completions.create(
    model="local",
    messages=[{"role": "user", "content": "Explique le MoE en deux phrases."}],
)
print(reply.choices[0].message.content)

stream = client.chat.completions.create(
    model="local",
    messages=[{"role": "user", "content": "Compte jusqu'à 10."}],
    stream=True,
)
for chunk in stream:
    print(chunk.choices[0].delta.content or "", end="", flush=True)
```

### SDK OpenAI — JavaScript / TypeScript

```js
import OpenAI from "openai";

const client = new OpenAI({ baseURL: "http://127.0.0.1:8080/v1", apiKey: "llx-VOTRE_CLE" });

const reply = await client.chat.completions.create({
  model: "local",
  messages: [{ role: "user", content: "Bonjour !" }],
});
console.log(reply.choices[0].message.content);

const stream = await client.chat.completions.create({
  model: "local",
  messages: [{ role: "user", content: "Compte jusqu'à 10." }],
  stream: true,
});
for await (const chunk of stream) process.stdout.write(chunk.choices[0]?.delta?.content ?? "");
```

### Codes de réponse

| Code | Signification |
|---|---|
| `401` | clé absente, invalide, révoquée ou expirée |
| `429` | file d'attente pleine, limite de requêtes par minute ou quota de tokens de la clé atteint (en-tête `Retry-After`) |
| `503` | aucun modèle démarré (hors mode *à la demande*), ou chargement plus long que 10 minutes |

Une seule génération tourne à la fois ; les autres requêtes attendent leur tour (8 en attente par défaut).

## Accès depuis le réseau local

Dans *Passerelle*, cocher **Écouter sur le réseau local** : l'API devient joignable sur `http://<ip-du-pc>:8080/v1`
(Windows demande d'autoriser LLMix dans le pare-feu). Une clé API reste obligatoire pour tout appel.
L'administration web reste réservée à la machine elle-même, sauf si *Administration web depuis le réseau*
est cochée. La passerelle parle HTTP : à n'ouvrir que sur un réseau de confiance.

## Administration web

`http://127.0.0.1:8080/admin/` (bouton *Ouvrir dans le navigateur* dans l'application) : gestion des clés
et journal d'usage depuis un navigateur. Session de 12 h maximum (2 h d'inactivité), blocage progressif
après 5 mots de passe erronés.

## Benchmark

Page *Benchmark* (mode expert) : cocher les profils à comparer et lancer. Pour chaque profil, LLMix recharge le
modèle puis mesure le temps de chargement, la vitesse du prompt, le temps avant le premier token, la
vitesse de génération (médiane, min, max sur N passes) et les pics de RAM / VRAM. L'API ne répond pas
pendant les chargements ; le modèle actif est relancé à la fin.

## Développement

Prérequis : Node 22+, Rust stable, WebView2.

```powershell
npm install
npm run tauri dev
```

Tests et vérifications (comme la CI) :

```powershell
npm run build
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --lib
```

`npm run build` doit précéder `cargo` : la page d'administration web (`dist/`) est intégrée au binaire.
Les tests marqués `#[ignore]` téléchargent le moteur ou lancent un vrai `llama-server`
(`cargo test -- --ignored`, voir les variables `LLMIX_*` dans les tests).

### Publier une version

1. Mettre à jour `version` dans `src-tauri/tauri.conf.json` (et `package.json`).
2. `git tag v0.2.0 && git push origin v0.2.0`

Le workflow *Release* compile l'installateur NSIS et le publie dans une Release GitHub.

Architecture : Tauri 2 (Rust) + Vue 3 / TypeScript. Conception détaillée :
[docs/superpowers/specs/2026-12-20-llmix-design.md](docs/superpowers/specs/2026-12-20-llmix-design.md).
