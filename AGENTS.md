# AGENTS.md — operating instructions for local-server

Read first: `PROJECT_CONTEXT_INDEX.md`, then `README.md`, `BLUEPRINT.md`, `CURRENT_PROJECT_STATE.md`. This file is the agent layer; the index defines which doc is authoritative for what.

## What this project is

`local-server` (repo root `/Users/sham4/local-server`) is a Tauri v2 macOS menu-bar app that is the **universal hub for all local AI servers and AI agents** on this 24 GiB M4 Pro: llama.cpp router (Bonsai 27B / Bonsai 2B / Qwen4-35B), standalone llama-servers, Ollama, Homebrew services (PostgreSQL, Redis, MinIO, MySQL, Tor) and monitor-only locals. Agents (Qoder custom models, OpenCode, Shams AI, Ollama clients) connect by URL — primarily `http://127.0.0.1:8080/v1` (router) and `http://localhost:11434/v1` (Ollama).

## Hard rules (never violate)

1. **Central schema controls everything.** `config/schema.json` is the contract; `src-tauri/src/model.rs` enforces it. A config that fails validation must fail closed (empty registry + logged error), never partially run.
2. **Never kill a process this app did not spawn.** Start is refused when a port is held externally. Brew services are controlled only via `brew services start/stop <name>`, never by signalling PIDs.
3. **Localhost only for hub-spawned servers** (`127.0.0.1` bind). Never expose a server beyond loopback from this app.
4. **No secrets in this repo, ever.** Hub parsers read only `displayName`/`baseUrl`/`model` fields from agent configs — never `apiKey` values. Do not copy `~/.qoder/settings.json`, `~/.config/opencode/opencode.json`, or any `.env` content into docs, code, commits or chat output.
5. **No space burning.** Move model trees by same-volume rename (never copy 11 GB of GGUFs). Reuse the installed Rust/Node caches; `node_modules` may be a symlink (see `KNOWN_ISSUES.md` KI-001).
6. **One GPU-heavy model at a time on 24 GB.** Router runs `--models-max 1`. Never instruct running Bonsai 27B + Qwen4 inference simultaneously.
7. **Repo agent is read-only.** Snapshot/debug gather git status, paths, ports; fix output is *hints*. The inbuilt agent never edits, commits, or rewrites files in `bonsai227b/` or the Shams AI repo.
8. **Wired-memory limit value is `18944`** (MB). `189442` seen in old notes is a typo (185 GiB). Apply via the window header (admin prompt) or `sudo sysctl iogpu.wired_limit_mb=18944`, once per reboot.
9. **Preserve working sessions.** The live Bonsai server on :8080 and Shams AI stack must not be interrupted: move by rename, health-check before/after, keep URLs/ports/model ids stable (old-path `--alias` in standalone services).
10. **Copyable by default.** All status/error/log/task text in the window and dashboard must be selectable and/or have Copy buttons — users diagnose by copying messages out (see KI-015/KI-017).

## Layout map

- Model: `src-tauri/src/model.rs` · `config/schema.json` · `config/services.json` · `config/repos.json` · `config/models.ini` (llama.cpp router presets; Bonsai data lives in `bonsai227b/` — nested git repo with models + `bin/mac/llama-server`)
- Controller: `src-tauri/src/lib.rs` (Tauri commands, tray, spawn/probe/brew/task/repo logic)
- View: `index.html` · `src/main.ts` · `src/styles.css` (maximized window; Vite HMR in dev) + `src-tauri/dashboard.html` (browser dashboard served by the :8090 API)
- External (read-only from this app): `~/bonsai227b-shamsai/shamsai/shams` (Shams AI Rails repo, own doc set), `~/.qoder/settings.json`, `~/.config/opencode/opencode.json`

## Change workflow

1. Add/change services or repos in `config/services.json` / `config/repos.json` only — never hardcode a new server in Rust/TS. Extend `config/schema.json` + `model.rs` validators in the same change.
2. Tasks must go through `validate_task_submission` + `can_transition`; statuses only `queued|running|completed|failed|cancelled`.
3. Verify before claiming done: `cargo test` (in `src-tauri/`), `./node_modules/.bin/tsc --noEmit`, `./node_modules/.bin/vite build`, and for UI changes `npm run tauri dev` (HMR) or the built `.app`.
4. Update the affected doc in this set (`TASKS.md`, `CURRENT_PROJECT_STATE.md`, `KNOWN_ISSUES.md`, `DECISIONS.md`) in the same change. Evidence classes: VERIFIED / DOCUMENTED / INFERRED / UNKNOWN / BLOCKED — never invent results.

## Ports (canonical)

8080 Bonsai 27B standalone · 8083 llama.cpp router (D-037; :8082 taken by a node dev server) · 8081 Qwen4 standalone · 8084 TwIL 8B Q4_K_M (fresh llama.cpp build — bundled 10787 lacks its arch) · 8910 Bonsai 2B standalone · 8090 gateway/management (this app) · 11434 Ollama · 1420 Vite dev (HMR only) · 5432 PostgreSQL · 6379 Redis · 9000 MinIO · 27017 MongoDB (monitor) · 3001 Shams Rails/Puma · 9050 Tor · 3306 MySQL. Ports 18080+ are test-only. Ownership is verified runtime state (D-038), never inferred from `control` in services.json.
