# TESTING — Local Server Management Studio

Exact commands + what was actually executed. GUI click-paths are the one open gap (T-001).

## Automated (run every change)

```sh
cd /Users/sham4/local-server/src-tauri && cargo test          # unit tests (12)
cd /Users/sham4/local-server && ./node_modules/.bin/tsc --noEmit
./node_modules/.bin/vite build                                # frontend bundle
cargo tauri build --bundles app                               # .app (add dmg only when nothing is mounted)
```

Unit tests (`src-tauri/src/lib.rs`): `services_registry_parses`, `repos_registry_parses_and_validates`,
`placeholders_substituted`, `lazy_mode_filtered_only_when_unsupported`,
`hub_parsers_extract_endpoints_without_secrets`, `central_schema_and_task_rules`,
`rbac_matrix_and_tokens`, `activity_aggregation_buckets`, `ps_and_lsof_parsing_with_subtree`,
`memory_guard_estimates_and_pressure`, `watchdog_and_optimise_rules`, `watchdog_alerts_expire_after_ten_minutes`. Last run 2026-12-15: **12/12 pass**.

## Router preset smoke (spare port, never while :8080 busy-guarded)

```sh
BIN=/Users/sham4/local-server/bonsai227b/bin/mac/llama-server
$BIN --models-preset config/models.ini --models-max 1 --no-models-autoload --host 127.0.0.1 --port 18080 &
curl -s http://127.0.0.1:18080/models   # ids + status.value per preset
curl -X POST http://127.0.0.1:18080/models/load -d '{"model":"bonsai-2b"}'   # {"success":true}
kill %1
```
Last run: all 3 presets parsed from the moved paths; load/unload proven. VERIFIED.

## Backend API + RBAC live tests (executed 2026-12-15)

Launch the built binary with throwaway env tokens, then:

| Request | Expected | Got |
|---|---|---|
| `GET /health` (no token) | 200 `{rbac:"enabled"}` | ✅ |
| `GET /api/models` (no token) | 401 | ✅ |
| `GET /api/models` (viewer) | 200, 14 services + router models | ✅ |
| `POST /api/tasks` (viewer, valid body) | 403 | ✅ |
| `POST /api/tasks` (operator, empty prompt) | 400 schema error | ✅ |
| `POST /api/services/redis/start` (admin) | 200 (brew idempotent) | ✅ |
| `GET /api/activity?from=&to=` (viewer) | 200 buckets (span-sized) | ✅ |
| `GET /` | dashboard HTML, studio title | ✅ |

Dev-mode (no env tokens): `/health` reports `loopback-dev`; `/api/*` open to loopback. VERIFIED after clean install.

## HMR check

`npm run tauri dev` (or `npm run dev` for the View alone): edit `src/main.ts`/`src/styles.css` —
Vite logs `hmr update`/`page reload` and the window updates without rebuilding Rust.
Rust changes rebuild+relaunch via Tauri dev watcher (expected, not HMR). VERIFIED 2026-12-15.

## Manual GUI checklist (T-001 — NOT YET DONE)

In the running app from `/Applications` (exit fullscreen first so the menu bar is visible):
- [ ] Tray + Dock icons visible; tray click toggles the maximized window, it stays open across app switches (no blur-hide)
- [ ] Router: stop standalone Bonsai :8080, Start router, Load/Unload qwen4-35b ↔ bonsai-27b
- [ ] All servers: Start/Stop a spawn service on a free port (e.g. bonsai-2b :8910), brew toggle (redis stop/start)
- [ ] Hub: copy-endpoint buttons paste correctly
- [ ] Tasks: submit via llama-router (bonsai-2b) and via Ollama; cancel a running task; clear finished
- [ ] Repo agent: Snapshot + Debug for all 3 repos; Ask returns coherent context-grounded answer
- [ ] Backend API: toggle start/stop; open dashboard URL; token field with viewer token restricts tasks

## Test data & environments

Inline JSON fixtures in tests only; no external fixtures or secrets. The RBAC live test used
throwaway tokens (`viewer-test-local` etc.) via env — never commit real tokens (see `SETUP_AND_CREDENTIALS.md`).
Coverage expectation: every schema validator, parser, routing/aggregation pure fn has a test;
GUI/API integration is covered by the live curl matrix above plus T-001.
