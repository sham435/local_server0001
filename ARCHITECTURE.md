# ARCHITECTURE — local-server

## Layers (MVC + central schema)

```mermaid
flowchart TB
    subgraph View["View — maximized WebView window (index.html, src/main.ts, styles.css)"]
      V1[poll fetch_status / list_tasks / get_hub_clients every 2 s]
      V2[HMR in tauri dev via Vite :1420]
    end
    subgraph Controller["Controller — src-tauri/src/lib.rs"]
      C1[Tray + maximized main window, Regular policy]
      C2[Commands: toggle_service, switch_model, submit/list/cancel tasks, get_hub_clients, repo_snapshot/debug_repo, apply_wired_limit]
      C3[Child registry: spawn+log threads, port-busy guard, brew runner, probes]
    end
    subgraph Model["Model — src-tauri/src/model.rs + config/schema.json"]
      M1[ServiceDef/RepoDef/TaskRecord/HubClient types]
      M2[Validators: validate_service_def, validate_repo_def, validate_task_submission, can_transition]
      M3[build_task_request, hub parsers, placeholder + lazy-mode transforms]
    end
    View --> Controller
    Controller --> Model
    Model -->|config files| FS[(config/services.json<br/>config/repos.json<br/>config/models.ini)]
    Controller -->|spawn / brew / HTTP| SRV[local servers]
    Model -.read-only.-> AG[agent configs: Qoder, OpenCode]
```

## Backend (Rust, `src-tauri/`)

- **Process control tiers** (per service `control`): `spawn` = app-owned `Child` (killed only by the app; start refused if the port is already held externally); `brew` = `brew services start|stop <name>`; `monitor` = probe only, never signalled.
- **Probing:** HTTP services via `GET <probe path>` on `127.0.0.1` then `[::1]` (covers IPv4-only and IPv6-only listeners); TCP services via connect probe. Any HTTP response counts as online for generic probes; the router panel additionally requires a successful `/models` JSON.
- **Router:** one `llama-server --models-preset config/models.ini --models-max 1 --host 127.0.0.1 --port 8080`. Per-model args come from llama.cpp preset sections; switching is the router REST API, verified live (load is asynchronous: `loading` → `loaded`).
- **Binary/preset resolution:** `{llama_bin}` = `$LLAMA_BIN` → `~/local-server/bonsai227b/bin/mac/llama-server` → legacy bonsai path → Homebrew → Docker bundled → PATH. `{preset}`, `{home}`, `{ollama_bin}` substituted in registry args. `--lazy-mode on` is stripped automatically when the binary's `--help` lacks it (bundled build 10787 VERIFIED).
- **Tasks:** `submit_task` validates (schema) → records `queued` → background Tokio job sets `running`, POSTs the service chat endpoint (300 s timeout), then `completed` (result ≤20k chars) or `failed` (error ≤500). Cancellation sets `cancelled`; a late HTTP completion is discarded because terminal transitions are schema-guarded. History capped at 50, in-memory only (MVP).
- **Repo agent:** `list_repos` / `repo_snapshot` (read-only `git -C … rev-parse/status/log`, port probes) / `debug_repo` (path, git, dirty tree, `expect_paths`, port, schema/registry checks, each with a fix hint). Ask = snapshot-context prompt submitted as a `Repo agent` task. No file mutation anywhere.
- **Tray + window:** tray click toggles the maximized main window (Dock icon present, Regular activation); tray menu mirrors router/Ollama toggles + wired-limit apply + quit (quit stops only app-spawned children; brew/monitor services and external servers keep running). No hide-on-blur: the window stays open across app switches.

## Frontend (View)

Vanilla TypeScript (no framework), global Tauri API invoked per 2 s poll: `fetch_status` (router state + wired limit + all service statuses), `get_hub_clients`, `list_tasks`. Sections: status header → router start/stop + model load/unload → AI agent hub (copy endpoint) → Repo agent → Tasks → All local servers → router log tail. In `tauri dev`, Vite serves :1420 with explicit HMR (`ws 127.0.0.1:1420`); Rust changes rebuild+relaunch via Tauri dev watcher (not HMR).

## Managed agent servers (universal agent interface)

Inference URLs alone can't manage lifecycles, so registry services flagged
`agent_server: true` (llama-router, qwen4/bonsai standalones, ollama) surface as
**managed server cards** in the window hub section and dashboard, backed by
`GET /api/agent-servers` + `POST /api/agent-servers/:id/stop|restart` (admin role).
Status derives from *verified process identity* (listening pid's cmdline must
contain the service marker — e.g. `--models-preset` for the router vs the GGUF
path for standalone Bonsai on the same :8080) plus HTTP health, never port
occupancy alone. `managed=true` only for app-spawned children or the Ollama
LaunchAgent (`com.sham4.ollama-serve`, bootout/bootstrap — never `ollama stop`);
external servers show status with Stop/Restart disabled (API returns 409).
Restart = stop → wait port free → start → health-gate (20s spawn tier, 15s
LaunchAgent), recording `last_error` on failure. Registered IDs only — the API
never accepts arbitrary commands, PIDs, or URLs.

## Three planes (D-011…D-013, D-025)

One listener (`:8090`, tiny_http thread) serves three namespaces with separate
responsibilities; lifecycle stays in the control plane, never in inference:

- **Inference plane** — `GET /v1/models`, `GET /v1/models/:id`, `POST /v1/chat/completions`,
  `POST /v1/embeddings`: permanent OpenAI-compatible gateway. Logical IDs
  (`LOGICAL_MODELS` in `model.rs`) resolve to internal upstreams (llama.cpp router
  :8080 or Ollama :11434); upstream model names are rewritten, `stream` is forced
  false and the complete response relayed (streaming passthrough is Phase-4 work).
  Unknown model → OpenAI-shaped 404; wrong capability → 400; upstream down → 502.
- **Control plane** — management API: legacy `/api/*` plus versioned `/api/v1/*`
  (overview, servers + actions, resources, models + load/unload actions, events
  snapshot). Router model load/unload is memory-guard-checked; Ollama model
  actions return 409 (on-demand by design). All lifecycle goes through the
  registry/manager tiers (spawn children, brew, LaunchAgent) — the gateway
  itself never signals processes.

**Ownership & adoption (D-026):** every agent-server snapshot carries an explicit
`ownership` (app_spawn / homebrew / launchagent / external / monitor), per-action
`capabilities`, and `adoption` (none/pending/adopted), derived from verified
process identity (cmdline markers), manager type, and control state — never from
port occupancy or a discovered PID alone. `POST /api/agent-servers/:id/adopt`
(spawn or launchagent mode) registers intent without signalling anything: if the
service runs externally, adoption pends (409 with instructions) until the user
stops it manually, after which Start spawns our own supervised instance.
Agent-server memory uses `footprint` phys footprint for the service root
(Metal/malloc allocations invisible to `ps` RSS — Bonsai: 9206 MB vs ~161 MB RSS)
plus descendant RSS (Ollama runner), cached 10s.
- **Experience plane** — maximized Tauri window (cards incl. managed agent
  servers) and the browser dashboard: both consume the control plane only.

Legacy direct routes (`:8080/v1`, `:11434/v1`, `/api/*`) remain working —
the gateway is additive, so existing agent configs don't break (D-025).

## Backend API server (Controller, `lib.rs` + `tiny_http`)

The app doubles as the hub **backend**: a loopback HTTP server on `127.0.0.1:8090`
(auto-started with the app, with bind-retry + watchdog self-heal; toggleable from the window **Backend API** section) serving
a separate dashboard frontend at `GET /` (`src-tauri/dashboard.html`, self-contained —
activity graphs, per-model cards/breakdown, derived user hints, recent tasks).
Routes: `GET /health` · `GET /api/models` (registry statuses + router model states, sync probes) ·
`GET /api/activity?from=&to=` (epoch-sec range ≤366d, hourly/daily/weekly buckets, per-model totals) ·
`GET /api/tasks` · `POST /api/tasks` · `POST /api/tasks/:id/cancel` · `POST /api/services/:id/start|stop` ·
`POST /api/wired-limit`. All responses carry permissive CORS headers so a separately-hosted
frontend can call the API. Task submission shares `enqueue_task` with the window command.

**RBAC:** tokens from `LOCAL_SERVER_ADMIN_TOKEN` / `_OPERATOR_TOKEN` / `_VIEWER_TOKEN` env
(role matrix in `model.rs: role_allows`). Unset tokens ⇒ explicit `loopback-dev` admin mode
(reported by `/health` + window + dashboard badge). Viewer task listings redact prompt/result.
The server thread fails soft: bind failure is logged to the `api` log buffer and never blocks the window; startup retries (6×2s) and the watchdog loop restart it if it dies.

## Dynamic resource usage

One `ps -axo pid=,ppid=,%cpu=,rss=` snapshot + one `lsof -nP -iTCP -sTCP:LISTEN`
snapshot per computation (`compute_resources` in the Controller; parsers/aggregation
in `model.rs` — `parse_ps_output`, `parse_lsof_port_pids`, `subtree_usage`, unit-tested).
Each registry service resolves a pid (managed child, else the listener on its port) and
sums CPU/RSS over its process subtree — so Ollama includes its model-runner child, and
Docker includes backend children. System totals from `sysctl hw.memsize` +
`vm_stat` (active+inactive+wired+speculative). Surfaced in: window service rows
(`· NN% CPU · NNN MB`, every 2 s poll), `GET /api/resources`, enriched `/api/models`
(per-service + loaded-router-model attribution; other presets report 0), and dashboard
cards/table with memory bars refreshed every 5 s. Caveats: RSS is the *resident* set —
idle mmap model pages can read low (e.g. Bonsai ~10 MB idle) and rise when inference
faults them in; macOS exposes no public per-process GPU accounting, so GPU is
represented by wired-limit + loaded-model state only.

## Memory-optimised operation (swap avoidance)

Used memory is reported as active+wired+compressor pages; *available* is
free+inactive+speculative+purgeable (reclaimable without swap). The Controller
enforces a guard (`memory_guard_check`, pure helpers in `model.rs`:
`pressure_level`, `estimate_model_mb`, `can_afford_model`) on router model loads
and task submissions: estimated footprint must fit available RAM plus unload
credit for the currently loaded router model (`--models-max 1` frees it on switch).
**Free Memory** (`free_memory` command / `POST /api/free-memory`, admin role)
stops only app-managed spawn children and unloads router-mode loaded models
(entries carrying a router `status`); standalone/external/brew processes are never
touched — verified live (0 freed, standalone Bonsai healthy afterwards).
The wired cap stays at 18944 MB: lowering it toward the macOS default (~16 GiB)
reintroduces the llama-server crash risk, so swap headroom comes from the guard,
router single-residency, mmap (evictable) loading, and q4_0 KV for Qwen4 at 64K.

## Watchdog + Server optimise

A background thread (`watchdog_loop`, 15 s) recomputes resources + `vm_stat` swap-ins
and evaluates pure rules (`evaluate_watchdog` in `model.rs`): available-RAM bands,
≥2 parallel heavy (>6 GB RSS) services, single >16 GB service, swap-in rate.
Alerts are deduped per code (5 min), kept in app state (latest 20), surfaced in the
window banner (dismissible) and dashboard, and best-effort macOS-notified via
`osascript display notification`. **Server optimise** (`server_optimise` command /
`POST /api/server-optimise`, admin) executes `plan_optimise`: when pressure is
high/critical or parallel-heavy, unload the router model (unless the router itself
is managed, in which case stopping it supersedes) and stop managed spawn services
largest-first; external heavies are reported as advice, never touched. When healthy
it is a no-op that reports “already optimal”.

## Design system (ui-ux-pro-max, adapted)

Generated with the ui-ux-pro-max skill (`design-system/local-server-management-studio/MASTER.md`
+ `pages/dashboard.md`; density 8, variance 3, motion 3) and adapted to native macOS:
SF system fonts instead of webfonts, semantic dark tokens mapped from the generated
blue/amber/red palette, 40px button targets in the maximized card-grid window
(primary CTA full-width; secondary actions ghost), ≥4.5:1 secondary text, visible
focus rings, `role=alert` watchdog banners, `role=progressbar` memory bar with
valuenow updates, `prefers-reduced-motion` support, dashboard chart legends/units
with table alternatives. The 1280×860 big window reuses the same View in a
auto-fit card grid (`body.big`, used by the maximized main window via `?view=big`).

## Data flow guarantees

- Agent configs are **read-only inputs**; this app never writes `~/.qoder/settings.json` or OpenCode config (one-click registration is roadmap R-04).
- Every mutation path (spawn, brew, wired-limit, task submit) passes the central schema first; invalid config fails closed and is logged to the app's stderr/log buffers.
- Model files are referenced by path only — moving them (rename) does not disturb a running server (mmap follows the inode) nor URL-based clients.
