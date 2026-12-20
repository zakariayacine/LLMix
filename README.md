# LLMix

Application Windows qui lance et gère un LLM local ([llama.cpp](https://github.com/ggml-org/llama.cpp),
build CUDA) et l'expose en **API compatible OpenAI**, protégée par des clés — comme l'API OpenAI, mais chez soi.

- **Moteur** : `llama-server.exe` téléchargé et mis à jour depuis les Releases officielles de llama.cpp
  (variante CUDA adaptée au pilote, empreinte SHA-256 vérifiée, retour à la version précédente).
- **Modèles** : choix du lecteur et du dossier, détection des GGUF en plusieurs parties, lecture des
  métadonnées (architecture, couches, MoE, quantification).
- **Profils** de réglages (8 Go, 4 Go, perso) entièrement modifiables, avec suggestions `-t` / `-ngl` / `-c`
  calculées d'après le matériel détecté (GPU, VRAM libre, RAM, cœurs performance).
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

1. **Administration web** (cadre en haut de la fenêtre) : choisir le mot de passe de l'admin web
   (10 caractères minimum). Il ne peut être défini que depuis la fenêtre de l'application.
2. **Moteur llama.cpp** : cliquer sur *Vérifier* puis *Installer* (≈ 650 Mo : serveur + runtime CUDA).
3. **Modèles** : choisir le lecteur puis le dossier contenant les `.gguf`, et sélectionner le modèle.
   Pour un modèle en plusieurs parties, LLMix affiche un seul modèle et passe la première partie au moteur.
4. **Profils** : garder *8 Go VRAM* (commande de référence ci-dessous) ou l'ajuster ;
   *Appliquer la suggestion matérielle* remplit `-t`, `-ngl` et `-c` d'après la machine.
5. **Serveur** : *Démarrer*. Le modèle est prêt quand l'état passe à *Prêt*.
6. **Clés API** : *Nouvelle clé*, la copier — elle n'est plus affichée ensuite.

Profil *8 Go VRAM* (RTX 3070 Ti 8 Go, Qwen4-35B-A3B UD-Q4_K_M) :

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
(son nom exact est donné par `/v1/models`).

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
| `503` | aucun modèle chargé, ou modèle en cours de chargement |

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

Panneau *Benchmark* : cocher les profils à comparer et lancer. Pour chaque profil, LLMix recharge le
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
