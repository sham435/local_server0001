# SECURITY — Local Server Management Studio

## Trust model

Single-user Mac, loopback trust boundary. The app spawns/binds **127.0.0.1 only**
(router :8080, standalone :8081/:8910, API :8090). Anything that binds wider
(Ollama `*:11434` default, MinIO) is a pre-existing user service — the app never
widens a bind, and flags the Ollama case in `AUDIT_REPORT.md` (A-02).

## Backend API RBAC

| Role | Permissions |
|---|---|
| `viewer` | `GET /health`, `/api/models`, `/api/activity`, `/api/tasks` (prompt/result redacted) |
| `operator` | viewer + `POST /api/tasks`, `POST /api/tasks/:id/cancel`, watchdog dismiss |
| `admin` | operator + `POST /api/services/:id/start|stop`, `POST /api/wired-limit` |

- Tokens are read from env only: `LOCAL_SERVER_ADMIN_TOKEN`, `LOCAL_SERVER_OPERATOR_TOKEN`,
  `LOCAL_SERVER_VIEWER_TOKEN` (names documented; values never in this repo). Presented as
  `Authorization: Bearer <token>`. Missing/invalid → 401; insufficient role → 403.
- **No tokens configured = loopback-dev mode** (full local admin) — reported explicitly by
  `/health` (`"rbac":"loopback-dev"`) and the window/dashboard. Intended for personal
  loopback use; set tokens before exposing the dashboard beyond your own browser session.
- CORS is `*` for `Authorization`/`Content-Type` (separate static frontends on other
  localhost ports). Bearer tokens (not cookies) keep CSRF risk low; the API binds loopback.
- Rate limiting / TLS: out of scope for a loopback-only personal hub (noted, not hidden).

## Process & service safety

- Spawn tier: port-busy ⇒ start refused; only app-spawned children are ever killed (tray quit stops only those).
- Brew tier: `brew services start/stop` by name only. Stopping PostgreSQL/MySQL/Redis with live
  connections **will drop them** — that is the operator's explicit click on an admin-gated action;
  viewer/operator tokens cannot do it.
- `POST /api/wired-limit` / window apply: macOS admin prompt via `osascript … with administrator privileges`.
  The app never runs `sudo` silently.

## Secrets handling

- Hub parsers (Qoder/OpenCode) extract `displayName`/`baseUrl`/`model` only — API keys in those
  files are never read into app state, logged, or displayed (unit-tested).
- This repo must never contain: tokens, `.env` contents, copies of `~/.qoder/settings.json` or
  `~/.config/opencode/opencode.json`, or backup files of them. (`settings.json.bak-*` stays in `~/.qoder`, mode 600.)
- Known pre-existing exposure (user file, not this app): plaintext cloud key in Qoder settings — see KI-010/A-01.

## Other controls

- Central-schema fail-closed validation on every registry/task boundary (invalid config never runs).
- **Agent profile permission boundary (D-061, T-128):** `config/agent-profiles.json` is enforced deny-by-default in Rust (`profile_allows_action` + `authorize_agent_action`). Every task submission (`enqueue_task`, Tauri `submit_task` + `POST /api/tasks`, optional `profile` id with `modelPreferences` check) and repo filesystem read (`repo_snapshot`, `debug_repo`) requires an allowing profile; registry parse/validation failure denies. Profile writes (`save_agent_profile`, `delete_agent_profile`, `import_agent_profiles`) validate the whole set then write atomically (temp+fsync+rename); a corrupt registry is surfaced and never overwritten.
- **Mission API RBAC (D-062, M29):** `/api/v1/missions*` requires `missions:read` (viewer+), `missions:write` (operator+) or `missions:approve` (admin). Approval is bound to the FNV-1a plan hash; `COMPLETED` requires each acceptance criterion's latest verification to be `passed` with a named test. Mission store (`missions.json`) fails closed when corrupt (writes refused).
- Task/viewer redaction; task prompts are user content — treat window/task history as private (in-memory only).
- `macos-private-api` transparency: local distribution only, not App Store (D-009/KI-005).
- Dependencies: Rust crates via Cargo.lock; JS deps currently via symlink (KI-001) — audit `node_modules`
  provenance on T-002 clean install. No telemetry in this app.
