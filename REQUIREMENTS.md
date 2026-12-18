# REQUIREMENTS — local-server

Status tags: VERIFIED = proven by executed tests/builds in this session; DOCUMENTED = implemented, GUI click-path not yet exercised; UNKNOWN = not yet established.

## Functional requirements

| ID | Requirement | Status | Evidence |
|---|---|---|---|
| FR-01 | Maximized standard macOS window (decorations, Dock icon, tray toggle launcher, no hide-on-blur, vibrancy) | VERIFIED (build+launch+screenshot) | `.app` built; maximized window visually verified over other apps |
| FR-02 | Start/stop llama.cpp router on :8080 from `--models-preset config/models.ini --models-max 1` | DOCUMENTED | Preset/API verified on test port 18080; GUI button not clicked |
| FR-03 | Switch models via router HTTP API (`GET /models`, `POST /models/load|unload`) | VERIFIED (API) | bonsai-2b load/unload `{"success":true}` on test port |
| FR-04 | Universal registry `config/services.json`: spawn (AI servers), brew (PG/Redis/MinIO/MySQL/Tor), monitor-only tiers; dynamic View list | VERIFIED (parse/validate tests) | `cargo test` services_registry_parses |
| FR-05 | Never kill processes the app did not spawn; port-busy start is refused with explanation | VERIFIED (code + design) | By construction in Controller; external :8080/:11434 untouched all session |
| FR-06 | AI agent hub panel: detect Qoder/OpenCode/Shams/Ollama clients from their configs, show endpoint+model+reachability, copy endpoint; never read/display API keys | VERIFIED (parser tests) / GUI DOCUMENTED | `hub_parsers_extract_endpoints_without_secrets` |
| FR-07 | Task-based communication: submit/list/cancel/clear schema-validated tasks (queued→running→completed/failed/cancelled) against router or Ollama | VERIFIED (unit) / GUI DOCUMENTED | `central_schema_and_task_rules`; request-builder routing tested |
| FR-08 | Repo-aware agent: list known repos, read-only snapshot (git branch/dirty/last commit, port probes), debug checks with fix hints, ask-with-context as `Repo agent` task | VERIFIED (unit) / GUI DOCUMENTED | `repos_registry_parses_and_validates`; git probes verified on all 3 repos |
| FR-09 | Show `iogpu.wired_limit_mb`, apply 18944 via admin prompt | VERIFIED (read path) | sysctl read in `fetch_status`; apply unverified (needs user sudo prompt) |
| FR-10 | Per-service logs for spawned children | DOCUMENTED | Ring buffers in Controller; captured stdout/stderr threads |
| FR-11 | Bonsai moved into `~/local-server/bonsai227b` with zero client interruption | VERIFIED | Health + model-id identical before/after; clients use URLs only |
| FR-12 | Backend API server (loopback :8090, auto-started): `/health`, `/api/models`, `/api/activity`, `/api/tasks` (+cancel), `/api/services/:id/start\|stop`, `/api/wired-limit`, CORS for separate frontends | VERIFIED (live curl matrix) | Token-mode + dev-mode both exercised 2026-12-15 |
| FR-13 | Separate dashboard frontend: activity graphs (range presets), per-model cards + breakdown, user hints, tasks table; served at `GET /` | VERIFIED (served + data endpoints) | Dashboard HTML/title checked live; chart rendering is client-side (no browser automation yet) |
| FR-14 | RBAC: viewer/operator/admin via `LOCAL_SERVER_*_TOKEN` env; 401 unauthenticated, 403 insufficient role, viewer task redaction; unset = explicit loopback-dev mode | VERIFIED | Live matrix in `TESTING.md` |
| FR-15 | Dynamic resource usage per service/model: CPU% + RSS MB per process subtree (ps+lsof snapshots), system RAM totals + wired limit; shown in window rows, dashboard cards/table (5 s refresh) and `GET /api/resources`; router usage attributed to the loaded model | VERIFIED | Live data checked 2026-12-15 (system 16634/24576 MB used; per-service rows populated) |
| FR-16 | Memory-optimised operation: pressure-aware guard (available-RAM + unload credit vs per-model estimate) on model load/task submit; one-click Free Memory (managed children + router unload only); Qwen4 KV q4_0; wired cap stays 18944 (above macOS default ~16 GiB crash zone) with ≥5.5 GiB reserve | VERIFIED | Guard unit tests; free-memory live run freed 0 while leaving standalone Bonsai untouched/healthy |
| FR-17 | Watchdog (15 s loop): alerts on low available RAM, ≥2 parallel heavy (>6 GB) services, single >16 GB service, swap-in thrash — deduped 5 min/code, shown in window banner + dashboard, best-effort macOS notification; **Server optimise** button (window + API) applies the pure plan (unload router / stop managed duplicates; external heavies become advice only) | VERIFIED (rules unit-tested; live no-false-positive + optimise no-op verified) | `watchdog_and_optimise_rules`; live `POST /api/server-optimise` → “already optimal” under healthy pressure |
| FR-18 | Repo Agent immediate handling: debug includes live memory diagnosis (available RAM, 3s swap sample, top consumer + specific fix hint, :8090, wired limit); watchdog banner **Repo fix** jumps to it; **Apply fix** runs Server optimise; `GET /api/repos` + `GET /api/repos/:id/debug` | IN PROGRESS (helpers written+tested; wiring pending user solutions) | `swap_rate_status`/`consumer_fix_hint` in `model.rs`; secrets-safe, read-only |
| FR-19 | Managed agent-server cards + lifecycle contract: `GET /api/agent-servers` (status/health/base_url/managed/pid/last_error, identity-verified via cmdline markers — port occupancy alone insufficient), `POST /api/agent-servers/:id/stop|restart` (admin; stop→wait→start→health-gate; unmanaged-running → 409 with controls disabled in UI; Ollama controlled via its LaunchAgent, never `ollama stop`) | VERIFIED (live) | Bonsai external stop → 409 untouched; bonsai-2b restart→healthy→stop cycle; Ollama agent restart healthy with 8192 env in serve process |
| FR-20 | Universal Agent Gateway: permanent OpenAI-compatible `http://127.0.0.1:8090/v1` (`GET /v1/models`, `GET /v1/models/:id`, `POST /v1/chat/completions`, `POST /v1/embeddings`) with stable logical model IDs routed internally to llama.cpp router (:8080) or Ollama (:11434); unsupported capabilities return accurate errors, unknown models 404 in OpenAI shape | VERIFIED (live) | Chat via gateway → `OK`; embeddings 768 dims; unknown → 404; wrong-capability → 400 |
| FR-21 | Versioned management API `/api/v1/*`: overview, servers (+actions start/stop/restart), resources, models catalogue+actions (router load/unload, guard-enforced), events snapshot — same RBAC as legacy routes, legacy routes retained | VERIFIED (live) | Overview/catalogue/actions exercised; external stop → 409; Ollama model-action → 409 (on-demand) |
| FR-22 | Explicit ownership + capabilities + adoption: every agent server reports `ownership` (app_spawn/homebrew/launchagent/external/monitor), per-capability rights (start/stop/restart/health/resource), and adoption state; external servers get a **Manage Server** workflow (App-managed Spawn or LaunchAgent options) that never kills the running process — adoption pends until the user stops it manually, then app-managed Start takes over | VERIFIED (live) | Bonsai external adopt → 409 pending (untouched, healthy after); bonsai-2b stopped adopt → started managed; Ollama wrong-mode adopt → 400 |
| FR-23 | Truthful resource memory: agent-server memory uses macOS `footprint` phys footprint for the service root (Metal/malloc invisible to ps RSS) + descendant RSS (Ollama runner), cached 10s; non-agent services keep RSS subtrees | VERIFIED (live) | Bonsai 27B reports 9206 MB (was 5–161 MB via RSS) |

## Non-functional requirements

| ID | Requirement | Status |
|---|---|---|
| NFR-01 | 24 GiB budget: at most one heavy model generating; router `--models-max 1`; 18944 MB wired limit leaves ~5.5 GiB for macOS/IDE | VERIFIED (design + preset) |
| NFR-02 | Localhost-only binds for hub-spawned servers | VERIFIED (code) |
| NFR-03 | Central schema fail-closed: invalid services/repos/tasks rejected, nothing partially runs | VERIFIED (validators + tests) |
| NFR-04 | No secrets stored or displayed by this app | VERIFIED (parsers pick URL/model fields only; tests assert no leak) |
| NFR-05 | Lightweight: vanilla TS frontend, no framework; Vite HMR for UI iteration | VERIFIED (HMR log: page reloads, no rebuild) |
| NFR-06 | No space burning: model moves are same-volume renames; no duplicated GGUF/deps copies | VERIFIED (rename; `node_modules` symlink — see KI-001) |
| NFR-07 | Build: `cargo tauri build` yields `.app` + `.dmg` on Apple Silicon | VERIFIED |

## Constraints / out of scope

- Not a network/virtual router (no Wi-Fi/IP/DHCP). Not an App Store app (`macos-private-api`).
- Repo agent never edits/commits code (read-only + fix hints + model tasks only).
- No embedded database in MVP (in-memory tasks; persistence is roadmap R-01).
- Cloud providers (OpenCode zen/OpenRouter, Qoder NVIDIA) are *detected* in the hub list but not controlled.
