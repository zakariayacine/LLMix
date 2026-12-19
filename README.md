# LLMix

Application Windows qui lance et gère un LLM local (llama.cpp, CUDA) et l'expose en API
compatible OpenAI, protégée par des clés.

> En cours de développement. Conception : [docs/superpowers/specs/2026-12-20-llmix-design.md](docs/superpowers/specs/2026-12-20-llmix-design.md)

## Développement

Prérequis : Node 20+, Rust stable, WebView2 (inclus dans Windows 11).

```powershell
npm install
npm run tauri dev
```
