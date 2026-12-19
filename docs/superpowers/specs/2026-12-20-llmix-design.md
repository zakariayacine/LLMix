# LLMix — Design

Date : 2026-12-20 · Statut : validé

## Intention
Application Windows installable qui lance et gère un LLM local (llama.cpp) et l'expose en API
compatible OpenAI, protégée par des clés, sur la machine de l'utilisateur.

Matériel cible : Windows 11, RTX 3070 Ti 8 Go VRAM, 64 Go RAM, NVMe dédié aux modèles.

## Objectifs
- Lancer / arrêter / redémarrer `llama-server.exe` (build CUDA) avec profils de réglages.
- Passerelle OpenAI (`/v1/chat/completions`, `/v1/completions`, `/v1/models`, SSE).
- Gestion de clés API (hachées), limite de requêtes, journal d'usage, admin web protégée.
- Tray, démarrage avec Windows, benchmark comparatif des profils.

## Non-objectifs
- Multi-modèles simultanés, multi-GPU, exposition Internet directe (TLS non géré).
- Entraînement / fine-tuning.

## Anti-objectifs
- Consommation notable au repos, démarrage lent.
- `llama-server` joignable hors 127.0.0.1.
- Clé API complète stockée en clair.

## Contraintes
- Une seule requête modèle à la fois (file côté passerelle, `-np 1`).
- Installation par utilisateur, sans droits admin.

## Approches considérées
| Option | Pour | Contre |
|---|---|---|
| **Tauri 2 + Vue 3 + Rust (retenue)** | exe ~10 Mo, RAM repos faible, passerelle in-process | Rust moins familier pour l'utilisateur |
| Tauri + sidecar C# .NET AOT | stack maîtrisée | 2ᵉ processus, +15 Mo, IPC |
| Electron + Node | tout en JS | ~150 Mo RAM au repos, installateur lourd |

Choix utilisateur : Tauri + Vue + cœur Rust.

## Architecture
```
Clients ──HTTP (127.0.0.1 ou LAN, port configurable, défaut 8080)──► Passerelle axum (LLMix.exe)
   ├ auth Bearer (SHA-256 de la clé) + rate limit par clé
   ├ file d'attente : Semaphore(1), 8 en attente max → 429
   ├ journal d'usage SQLite (date, clé, tokens in/out, durée)
   ├ /admin → UI web Vue embarquée (mot de passe Argon2id, cookie de session)
   └─► llama-server.exe @ 127.0.0.1:<port libre>
UI Tauri + tray ◄─ commandes/événements ─► process, logs, métriques (NVML, sysinfo)
```

### Modules Rust (`src-tauri/src`)
- `hw/` : GPU/VRAM via NVML (`nvml-wrapper`), RAM + cœurs physiques via `sysinfo`, suggestions `-t/-ngl/-c`.
- `engine/` : téléchargement GitHub Releases `ggml-org/llama.cpp` (asset `bin-win-cuda-*-x64` + `cudart`),
  stockage `%LOCALAPPDATA%\com.llmix.app\engine\<tag>-cuda<ver>`, rollback version précédente, parsing `--help`
  pour valider les flags (flags inconnus → avertissement).
  - Canal stable : la release `vX.Y.Z` ne contient que `nightly-tag.txt` → build `bNNNNN` pointé.
    Canal nightly : dernier `bNNNNN` avec assets Windows CUDA.
  - Variante CUDA : plus haute de même majeure que le pilote (compatibilité mineure), sinon majeure inférieure ;
    forçable dans l'UI. Vérifiée après install par `--list-devices`.
  - SHA-256 des assets vérifié ; URL limitées à `github.com/ggml-org/llama.cpp/releases/download/` ;
    extraction protégée contre la traversée de chemin ; `cudart` réutilisé si son digest est identique.
- `models/` : scan dossier, regroupement `*-00001-of-0000N.gguf`.
- `profiles/` : 8 Go (commande de référence), 4 Go, perso ; tous paramètres + arguments libres.
- `process/` : spawn/kill (job object Windows pour tuer l'enfant avec l'appli), logs live, healthcheck `/health`.
- `gateway/` : proxy streaming, auth, queue, rate limit, extraction `usage`/`timings`.
- `db/` : SQLite (`rusqlite`, migrations embarquées).
- `bench/` : prompt fixe, TTFT, prompt t/s, gen t/s, pic VRAM, par profil.

### Profil 8 Go (référence)
`--cpu-moe --moe-cache-mib 1000 --moe-cache-cpu-share 0.9 -lm none -c 16384 -ub 256 -np 1 -fit off
-ctk q8_0 -ctv q8_0 -t 8 --spec-type draft-mtp --spec-draft-n-max 2`
Certains flags non vérifiés côté auteur : validés dynamiquement via `--help`.

### Clés API
Format `llx-` + 32 octets aléatoires base62. Affichée une fois. Stockée : hash SHA-256 + préfixe
(8 car.) pour identification. Champs : nom, créée, expire, révoquée, limite req/min, quota tokens/jour optionnel.

## Livraison
- GitHub Actions : CI (build + tests) ; release sur tag `v*` via `tauri-action`, installateur NSIS.
- README : installation, premier lancement, exemples curl + SDK OpenAI (Python, JS).

## Laissé au builder
Choix exacts des crates, mise en page UI, valeurs par défaut du profil 4 Go (à dériver du 8 Go).
