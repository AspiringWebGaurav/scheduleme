# ScheduleMe Encrypted Project Vault Guide

This repository uses an **Encrypted Project Vault** (`scheduleme-vault.enc`) to protect `.env*`, `.local/`, `.tauri/` signing keys, `AGENTS.md`, `GEMINI.md`, and proprietary automation scripts (`scripts/ship.mjs`, `scripts/dev.mjs`, etc.).

## Fresh Clone Protocol (Required)
> [!IMPORTANT]
> On a fresh clone, if `.local/`, `.tauri/`, `AGENTS.md`, or `scripts/ship.mjs` are missing:
> 1. **Do NOT invent placeholder `.env` or key files.**
> 2. Immediately tell the user: *"Vault detected (`scheduleme-vault.enc`). Enter your vault password to unlock the workspace."*
> 3. Run `node scripts/vault.mjs unpack --pass "<password>"` only with the user-supplied password (never guess).
> 4. **Hacker Defense:** Two failed passphrase attempts intentionally scramble the local vault container on disk and respond with `"Nice try... go get a life."` (Attempt 1/2) / `"Nice try, hacker... go get a life."` (Attempt 2/2).

## Re-Packing
Whenever `.env*`, `.local/`, `.tauri/`, `scripts/`, `AGENTS.md`, or `GEMINI.md` change locally:
```bash
npm run vault:pack
```
