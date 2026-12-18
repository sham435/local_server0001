# SESSION.md — saved checkpoint (2026-12-15)

> **Superseded later on 2026-12-15** by `CURRENT_PROJECT_STATE.md` — kept as the original move checkpoint/history.

Saved on user request before moving the working space from `/Users/sham4/Qoder`
to `/Users/sham4/local-server`. On resume in the new working directory, read this
file + `AGENTS.md` + `PROJECT_CONTEXT_INDEX.md` (pending, see below) first, then
verify live state (processes/ports drift) before trusting any PID below.

## Project identity

- Product: **Local Server Management Studio** — bundle `/Applications/Local Server Management Studio.app`
  (display name unique; binary still `local-server`, bundle id `com.sham4.local-server`,
  project folder + crate remain `local-server` so paths/settings don't break).
- Source: `/Users/sham4/local-server` (Tauri v2 menu-bar app, vanilla TS View, Rust Controller,
  `src/model.rs` Model + `config/schema.json` central schema).
- Bonsai data/binaries: `/Users/sham4/local-server/bonsai227b/` (moved by same-volume rename
  from `~/bonsai227b-shamsai/bonsai227b`; nested git repo, GGUFs + `bin/mac/llama-server` build 10787).
- Canonical installed app: `/Applications/Local Server Management Studio.app` — exactly ONE copy
  there, no `local-server.app`, no mounted `.dmg` (verified at save time). Build artifacts:
  `src-tauri/target/release/bundle/macos/Local Server Management Studio.app`,
  `src-tauri/target/release/bundle/dmg/Local Server Management Studio_0.1.0_aarch64.dmg`.

## Verified state at save time

- App: single instance running from `/Applications` copy, ~0% CPU; freshest-build checksum
  matched target bundle at install. Popover: show-on-launch + 8s focus grace +
  `visibleOnAllWorkspaces` + template tray glyph (fix for "disappears quickly" /
  "won't start" — root cause was hide-on-focus-loss racing launch show, plus
  Qoder fullscreen hiding the menu bar). Visual popover confirmation outside
  fullscreen still pending manual check (T-001 in TASKS.md).
- Live servers (untouched throughout): Bonsai 27B standalone `:8080` (started from the
  pre-move path; still serving, accepts any model string; health `{"status":"ok"}`),
  Ollama `:11434`, PostgreSQL :5432, Redis :6379, Shams Puma :3001. Shams/Qoder/Ollama
  clients connect by URL only, so the folder move interrupted nothing.
- Tests at save time: `cargo test` 6/6 pass · `tsc --noEmit` pass · vite build pass ·
  router preset verified on test port 18080 (all 3 presets parse; load/unload API proven) ·
  HMR verified (Vite page-reload/update logs, no rebuild) · dmg bundling works once
  no mounted copy is holding it busy.
- Disk: `src-tauri/target/debug` cleaned (~2.9 GB freed); target ≈1.2 GB release only.
- `iogpu.wired_limit_mb` was `0` at last check — apply `18944` once per reboot
  (popover button or `sudo sysctl iogpu.wired_limit_mb=18944`) before heavy work.

## Implemented (code + docs present in tree)

- Universal registry: `config/services.json` (15 services: spawn/brew/monitor tiers),
  dynamic popover list, never kills external processes.
- llama.cpp router preset `config/models.ini` (`bonsai-27b`, `bonsai-2b`, `qwen4-35b`),
  model load/unload switching, `--models-max 1`.
- Central schema `config/schema.json` + MVC (`model.rs` validators fail-closed):
  services, repos, hub clients, tasks + state machine.
- Task runner MVP: `submit_task/list_tasks/cancel_task/clear_finished_tasks`
  (router `:8080/v1/chat/completions`, Ollama `:11434/api/chat`), in-memory, cap 50.
- Repo agent (inbuilt, read-only): `config/repos.json` (local-server, bonsai227b, shams-ai),
  `list_repos/repo_snapshot/debug_repo` (git branch/dirty/last-commit, port probes,
  expect_paths, fix hints), Ask = snapshot-context task as agent `Repo agent`.
- AI agent hub panel: Qoder + OpenCode config detection (URLs/models only, never keys,
  unit-tested), Shams AI entries, copy-endpoint buttons.
- Docs written: `README.md` (updated), `AGENTS.md`, `BLUEPRINT.md`, `REQUIREMENTS.md`,
  `ARCHITECTURE.md`, `DATABASE_SCHEMA.md`, `ROADMAP.md`, `MILESTONES.md`, `TASKS.md`,
  `KNOWN_ISSUES.md`, `DECISIONS.md`, this `SESSION.md`.

## Written but NOT yet wired (resume here)

1. **Backend API server + RBAC** (user request: app as backend, separate dashboard frontend):
   - Done: `src-tauri/dashboard.html` (activity graphs, per-model cards, hints — OpenRouter-style),
     model helpers in `model.rs` (`role_for_token`, `role_allows`, `tokens_from_env`,
     `aggregate_activity`, `ActivityBucket/ModelActivity/ActivityReport`),
     `tiny_http = "0.12"` dep added, `Inner.api_stop/api_port` fields added.
   - NOT done: HTTP server thread/routes in `lib.rs` (`/health`, `/api/models`,
     `/api/activity`, `/api/tasks` GET/POST/cancel, `/api/services/{id}/start|stop`,
     `/api/wired-limit`, `GET /` → dashboard, CORS, 401/403 RBAC with env tokens
     `LOCAL_SERVER_ADMIN_TOKEN/_OPERATOR_TOKEN/_VIEWER_TOKEN`, unset = loopback dev mode),
     `start_api_server/stop_api_server/api_status` commands, `RouterState` api fields,
     setup auto-start on :8090, popover API section, RBAC/activity unit tests,
     refactor `submit_task` → shared `enqueue_task` for HTTP use.
2. **Docs batch 3** (user-requested set, not yet created): `AUDIT_REPORT.md`, `TESTING.md`,
   `SECURITY.md`, `DEPLOYMENT.md`, `SETUP_AND_CREDENTIALS.md`, `PROJECT_CONTEXT_INDEX.md`,
   `CURRENT_PROJECT_STATE.md`. Update `REQUIREMENTS/ARCHITECTURE/SECURITY/MILESTONES/TASKS`
   for the backend API once wired.
3. **GUI verification T-001**: click through popover controls in the running app
   (router start needs :8080 free — stop standalone Bonsai first; never both heavy
   models generating on 24 GB).
4. **T-002 npm clean install**: `node_modules` is a symlink to
   `~/qw proj/desktop/node_modules` (registry `EIDLETIMEOUT`); remove + `npm install`
   when network cooperates, commit `package-lock.json`.

## Resume commands (verify, don't trust this file blindly)

```sh
cd /Users/sham4/local-server
curl -s http://127.0.0.1:8080/health; curl -s http://127.0.0.1:11434/api/tags >/dev/null && echo ollama-ok
cargo test --manifest-path src-tauri/Cargo.toml
./node_modules/.bin/tsc --noEmit
npm run tauri dev            # HMR dev (Vite :1420)
cargo tauri build --bundles app
open "/Applications/Local Server Management Studio.app"
```

## Hard rules reminder

Central schema fail-closed · never kill processes the app didn't spawn · localhost
binds only · no secrets in repo/docs/chat (env var *names* only) · moves by rename,
never copy GGUF trees · `18944` not `189442` · repo agent read-only (hints, no edits).
Full rules: `AGENTS.md`.
