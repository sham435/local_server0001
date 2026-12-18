# Local Server Management Studio

> Product name: **Local Server Management Studio** (`Local Server Management Studio.app`);
> project folder and crate remain `local-server` (`/Users/sham4/local-server`, bundle id
> `com.sham4.local-server`) so existing paths/settings keep working.

Standard macOS Tauri v2 app — a **maximized native window** (Dock icon, traffic-light
controls, stays open across app switches) plus a tray launcher icon — that manages a
local `llama-server` **router** and Ollama on a 24 GB M4 Pro. The window fills the
desktop (100vw×100vh responsive card grid); click the tray icon to toggle it.
No credentials are needed to start the app.

- Maximized main window (Backend API, Router models, AI agent hub, Repo agent, Tasks,
  All local servers as cards) + browser dashboard on `:8090`.
- Router on `127.0.0.1:8080` with `--models-max 1`: exactly one model is
  resident in unified memory at a time. Load/unload per model via the router
  HTTP API (`GET /models`, `POST /models/load`, `POST /models/unload`).
- Ollama on `:11434`: start/stop when local-server spawned it (see safety note).
- Shows `iogpu.wired_limit_mb` and can apply the 18944 MB limit (admin prompt).

This is **not** a network/virtual router: no Wi-Fi/IP/DHCP involvement. It is
llama-server's built-in HTTP router + process manager on localhost.

## Project layout

```
local-server/
├── index.html                    # main window View (?view=big via tauri.conf url)
├── package.json                  # vite + typescript + @tauri-apps/cli ^2
├── vite.config.ts                # dev server on 127.0.0.1:1420 (HMR)
├── tsconfig.json
├── src/
│   ├── main.ts                   # window UI; polls fetch_status every 2 s
│   ├── styles.css                # design tokens + responsive card grid
│   └── vite-env.d.ts
├── config/
│   ├── schema.json               # central schema (contract for all registries/tasks)
│   ├── services.json             # universal server registry (spawn/brew/monitor)
│   ├── repos.json                # repo-agent registry
│   └── models.ini                # router presets (edit models/flags here)
├── design-system/                # ui-ux-pro-max generated design system (adapted)
└── src-tauri/
    ├── Cargo.toml                # tauri v2 (tray-icon, macos-private-api), reqwest, tiny_http
    ├── tauri.conf.json           # maximized standard main window (decorations, Dock icon)
    ├── dashboard.html            # separate browser dashboard frontend (served on :8090)
    ├── capabilities/default.json
    ├── icons/
    └── src/
        ├── model.rs              # Model: central-schema types, validators, parsers, rules
        ├── lib.rs                # Controller: window/tray, servers, tasks, watchdog, API, repo agent
        └── main.rs
```

Full doc set (AGENTS, BLUEPRINT, REQUIREMENTS, ARCHITECTURE, DATABASE_SCHEMA, ROADMAP,
MILESTONES, TASKS, KNOWN_ISSUES, DECISIONS, AUDIT_REPORT, TESTING, SECURITY, DEPLOYMENT,
SETUP_AND_CREDENTIALS) is indexed in `PROJECT_CONTEXT_INDEX.md`.

## Run / build

```sh
cd /Users/sham4/local-server
npm install
npm run tauri dev                 # dev run (Vite on :1420)
npm run tauri build               # release .app under src-tauri/target/release/bundle/macos/
```

Tray menu mirrors the window actions: open, start/stop router, start/stop
Ollama, apply Metal limit, quit. Quitting Local Server Management Studio also stops
the router / Ollama processes **it** started.

## AI agent hub (the universal endpoint)

`local-server` is the single control point every local AI agent connects
through; agents are never repointed at model files, only at URLs this app
keeps serving:

| Agent / client | Endpoint it uses | Model id | Status source |
|---|---|---|---|
| Qoder custom model (27B) | `http://127.0.0.1:8080/v1` | GGUF path under `~/local-server/bonsai227b/…` (standalone) or `bonsai-27b` (router) | `~/.qoder/settings.json` providers |
| Qoder custom model (2B) | `http://127.0.0.1:8910/v1` | GGUF path (standalone) or `bonsai-2b` (router) | `~/.qoder/settings.json` providers |
| Shams AI (Rails, `BONSAI2_BASE_URL`) | `http://127.0.0.1:8080/v1` | server-side | Rails `.env` (URL only) |
| Shams AI (Docker) | `http://host.docker.internal:8080/v1`, `OLLAMA_HOST=http://localhost:11434` | server-side | container env (URL only) |
| OpenCode (ollama provider) | `http://localhost:11434/v1` | whatever Ollama loads | `~/.config/opencode/opencode.json` |
| OpenCode (zen / openrouter-free) | cloud HTTPS | cloud models | config (shown as `cloud` in the hub) |

The window's **AI agent hub** section lists each detected client with its
endpoint, model, live reachability (`online`/`offline`/`cloud`, probed
locally) and a Copy-endpoint button. Detection reads only
`displayName`/`baseUrl`/`model` fields from agent configs — API keys are
never read or displayed (covered by unit tests).

### File-move continuity (Bonsai → `~/local-server/bonsai227b`)

Bonsai was moved with a single same-volume rename while the :8080 server
kept running (health verified before/after; its mmap follows the inode).
Because every client above connects by URL, nothing noticed. For the next
launch from the new location: Qoder's provider model ids were updated to
the new GGUF paths (the running server accepts any model string), and the
standalone services in `config/services.json` also carry the *old* path as
`--alias`, so a client still sending the old id keeps working.

### Central schema + MVC (how the hub is controlled)

One contract controls everything: **`config/schema.json`** (JSON Schema
2020-12) defines the service registry, hub clients, and task types —
including status enums and the allowed task state machine
(`queued → running → completed|failed|cancelled`, terminal states final).
The code follows MVC around that schema, with no extra space burned
(pure rename/registry — the Bonsai move was a same-volume rename, deps
are shared, no model copies):

| Layer | Where | Role |
|---|---|---|
| **Model** | `src-tauri/src/model.rs` + `config/schema.json` + `config/services.json` + `config/models.ini` | Data definitions, pure parsers, and schema validation (`validate_service_def`, `validate_task_submission`, `can_transition`, `build_task_request`). An invalid registry **fails closed** (empty list + logged error) instead of running half-valid config. |
| **View** | `index.html`, `src/main.ts`, `src/styles.css` | Maximized window (tray-toggleable): status, router models, AI agent hub, tasks, all servers, logs. Polls the Controller every 2 s; frontend edits hot-reload via Vite HMR in `npm run tauri dev`. |
| **Controller** | `src-tauri/src/lib.rs` (Tauri commands + tray) | The connector: every command validates against the central schema before touching a server — `toggle_service`, `switch_model`, `get_hub_clients`, `submit_task`/`list_tasks`/`cancel_task`. It only ever signals processes it spawned, or brew services by name. |

Flow: **Agent** (Qoder / OpenCode / Shams AI / Ollama client / UI)
→ Controller validates the request against the central schema →
Model record (service def / task) → **local server** (llama.cpp router,
standalone llama-server, Ollama, brew daemons) → result back through the
Controller → View.

### Task-based communication (Qoder-style background tasks)

Servers communicate through the hub as **tasks**, like Qoder's background
task model: a client submits a schema-valid task
(`{agent, service, model, prompt}`), the Controller queues it, runs it in
the background against the target server, and the client polls status
until `completed`/`failed`/`cancelled`, reading the result inline.

Implemented now: submit/list/cancel/clear in the window's **Tasks**
section (Router models via `:8080/v1/chat/completions`, Ollama via
`:11434/api/chat`), 50-task in-memory history, 300 s per-task timeout,
cancellation honoured at completion time via the schema state machine.

### Hub roadmap (future plan)

- **Persistent task queue** under the same schema (`tasks.json` on disk,
  survives restart) with priorities + per-agent quotas; the router's
  `--models-max 1` scheduling serialises GPU tasks (one model resident,
  queued tasks swap models automatically).
- **Streaming tasks**: token streaming (SSE) into the task record so the
  window shows live output, like Qoder's streaming subagents.
- **Agent-to-agent delegation**: an agent submits a task naming another
  agent+model (e.g. Qoder → `qwen4-35b` for a code diff, Shams AI →
  `bonsai-2b` for a cheap classify), hub routes and reports back.
- One-click “Register in Qoder/OpenCode” writers that add/update a provider
  pointing at `:8080/v1` with the router model ids (with backup + JSON/schema
  validation, as done manually for the Bonsai move).
- Per-agent usage/latency (tokens/sec from each server's `/slots`/timings)
  and a shared `reasoning_effort: low` default profile for coding agents.
- Auto-start the right backend when an agent first connects (router
  `--models-autoload` already covers llama.cpp models; extend to Ollama).

## Backend API + dashboard (RBAC)

The app also runs a loopback **backend API** on `http://127.0.0.1:8090` (auto-started;
toggle in the window’s Backend API section) so a *separate frontend* can display
per-model dashboards — activity graphs (range presets like Past 30D), model cards,
user hints, and recent tasks — at `http://127.0.0.1:8090/`.

- Roles: `viewer` (read; task prompt/result redacted) < `operator` (+submit/cancel tasks)
  < `admin` (+service toggles, wired-limit). Tokens via env
  `LOCAL_SERVER_ADMIN_TOKEN` / `LOCAL_SERVER_OPERATOR_TOKEN` / `LOCAL_SERVER_VIEWER_TOKEN`
  (Bearer). Unset ⇒ explicit **loopback-dev** mode (local admin, badge shown everywhere).
- Dynamic resource usage per model/service (CPU % + memory MB per process subtree,
  system RAM + wired limit) in the window rows, dashboard cards/table (5 s refresh),
  and `GET /api/resources` — e.g. Docker/Ollama/PostgreSQL rows populate from live
  `ps`/`lsof` snapshots; router usage is attributed to its loaded model.
- Routes: `GET /health` · `GET /api/models` · `GET /api/resources` · `GET /api/activity?from=&to=` ·
  `GET|POST /api/tasks`, `POST /api/tasks/:id/cancel`, `POST /api/free-memory`, `POST /api/server-optimise`, `GET /api/agent-servers`, `POST /api/agent-servers/:id/stop|restart|adopt` (admin; managed/adoptable servers only) ·
  `GET /v1/models`, `POST /v1/chat/completions|embeddings` (permanent gateway `http://127.0.0.1:8090/v1`), `GET /api/v1/overview|servers|models|resources|events`, `POST /api/v1/servers/:id/actions`, `POST /api/v1/models/:id/actions` ·
  `POST /api/services/:id/start|stop` · `POST /api/wired-limit` · `GET /` dashboard.
  CORS is open for separately-hosted localhost frontends. Details: `SECURITY.md`, `TESTING.md`.

## Router preset (`config/models.ini`)

Section name = model id sent to the API. `[*]` holds shared flags
(`ngl=99`, `flash-attn=on`, q8_0 KV cache, `jinja=true`).

| id | source | notes |
|---|---|---|
| `bonsai-27b` | local GGUF + mmproj (6.7G + 600M) | ctx 65536, q4_0 KV, min-p 0.05 (matches the currently running standalone server) |
| `bonsai-2b` | local GGUF + mmproj (493M + 348M) | ctx 65536, q4_0 KV, min-p 0.05 |
| `qwen4-35b` | `unsloth/Qwen4-35B-A3B-GGUF:UD-IQ2_XS` (HF) | `--no-mmproj`, Engram table on SSD via `load-mode=mmap` + `override-tensor`, ctx 65536 q8_0, MTP `spec-draft-n-max=2`, sampling from the Qwen4 coding profile |

`lazy-mode = on` for Qwen4 is intentionally commented out: the
`llama-server` build on this machine (Bonsai-bundled, build 10787) does not
list `--lazy-mode` in `--help`; uncomment it only with a newer llama.cpp.

Verified against that binary on a spare port (`--no-models-autoload`):
the preset parses into the expected per-model args, `GET /models` reports
`status.value` (`unloaded`/`loading`/`loaded`), and
`POST /models/load|unload {"model": "<id>"}` returns `{"success":true}`.

### Using it from Qoder / other OpenAI-compatible clients

With the router running, point a custom provider at
`http://127.0.0.1:8080/v1` and use the section name as the model id
(`bonsai-27b`, `bonsai-2b`, `qwen4-35b`; context window 65536). Loading is
automatic on first request (`--models-autoload` default), and with
`--models-max 1` the previous model is unloaded first — so you do **not**
run Bonsai 27B and Qwen4 at the same time on this 24 GB machine.

## Memory limit (once per reboot)

```sh
sudo sysctl iogpu.wired_limit_mb=18944    # or the window's "Apply 18944 MB"
```

18944 MB = 18.5 GiB wired, leaving ~5.5 GiB for macOS + IDE/agent.
(`189442` on some notes is a typo — that's 185 GiB.)

## Binary resolution (this Mac has no `llama-server` on PATH)

In order: `$LLAMA_BIN`, then
`~/local-server/bonsai227b/bin/mac/llama-server`,
`/opt/homebrew/bin/llama-server`, `~/.docker/bin/inference/llama-server`,
finally `llama-server` on PATH. Ollama: `$OLLAMA_BIN`,
`/usr/local/bin/ollama`, `/opt/homebrew/bin/ollama`, PATH.
Preset: `$MODELS_INI`, then `~/local-server/config/models.ini`, then
`config/models.ini` relative to cwd/executable ancestors.

## Safety behaviour

local-server only ever stops processes **it** spawned. If port 8080 or 11434 is
already held by an external server (e.g. the standalone Bonsai 27B on 8080,
or Ollama.app), the window shows it as external/busy and Start is disabled —
stop that server yourself first, then start the router. Nothing is killed by
port lookup.

## Notes / limitations

- `macos-private-api` (window vibrancy) is for local use; it is
  not App Store-submittable. The CSS blur background is the fallback if
  `window-vibrancy` is unavailable at runtime (logged, non-fatal).
- First Qwen4 load downloads the GGUF from Hugging Face to
  `~/.cache/huggingface` (free disk was ~56 GiB at setup).
- Tray icon uses template rendering (`icon_as_template`) so it adapts to
  light/dark menu bar automatically.
