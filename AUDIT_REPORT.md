# AUDIT_REPORT — local-server (2026-12-15)

Scope: this repo (`/Users/sham4/local-server`), its installed bundle, and the
local config surfaces it reads (Qoder/OpenCode settings). Secrets are never
reproduced here — findings reference field names only. Evidence classes per
`AGENTS.md`: VERIFIED (executed) · DOCUMENTED · UNKNOWN.

## Method

Source read of `src-tauri/src/{lib,model}.rs`, frontend, and `config/*`;
`cargo test` (8 tests); `tsc --noEmit`; `vite build`; `cargo tauri build`;
live probes of every registered port; API/RBAC curl tests against a
token-configured test instance; config parsers exercised on real Qoder/
OpenCode files (values of URL/model fields only).

## Findings

| # | Severity | Finding | Evidence | Disposition |
|---|---|---|---|---|
| A-01 | Medium | `~/.qoder/settings.json` contains a plaintext cloud-provider API key (pre-existing user file, `600` perms VERIFIED earlier) | VERIFIED (structure) | Not this repo's file; app never reads it. User: rotate if ever shared; keep out of git/cloud backups. See `SECURITY.md`. |
| A-02 | Medium | Ollama binds `*:11434` (all interfaces) by default — reachable from the LAN unless `OLLAMA_HOST=127.0.0.1:11434` is set for its launchd service | VERIFIED (`lsof` `*:11434`) | Outside this app's control (it never changes binds). Recommended user action; app itself binds loopback only (:8090 API, spawned servers). |
| A-03 | Low | API RBAC is opt-in via env tokens; unset = loopback-dev full admin. Loopback-only bind is the compensating control | VERIFIED (live: `/health` reports mode; 401/403/400/200 matrix passed) | Accepted, documented in `SECURITY.md`; dashboard warns via mode badge. |
| A-04 | Low | Qoder Bonsai providers claim `contextWindow 200000`; server reports `n_ctx 65536` | VERIFIED (live `/v1/models`) | KI-003, left untouched to preserve working sessions. |
| A-05 | Info | `postgresql@14` brew service in error state while `@18` serves :5432 | VERIFIED (`brew services list`) | KI-004; hub controls `@18` only. |
| A-06 | Info | `iogpu.wired_limit_mb = 0` (default cap) until applied per reboot | VERIFIED (`sysctl -n`) | KI-002; popover button applies 18944 with admin prompt on user click only. |
| A-07 | Info | `macos-private-api` enabled (transparent popover) — not App Store-suitable | VERIFIED (config) | D-009, accepted for local use. |
| A-08 | Low | GUI click-paths (popover spawn/stop, task submit, repo ask) not yet exercised in the running app | DOCUMENTED | T-001 open; all logic below them is unit/API-verified. |
| A-09 | Info | `node_modules` is a symlink to a sibling project's deps (npm registry timeout) | VERIFIED | KI-001/T-002; lockfile pending. |

## Positive controls verified

- Hub parsers extract only `displayName`/`baseUrl`/`model` — unit test asserts a planted fake key never appears in output. VERIFIED.
- Spawn-tier start refuses externally-held ports; only app-spawned children are ever signalled (all session, live servers untouched). VERIFIED.
- Central-schema fail-closed loading for services + repos. VERIFIED (validators + tests).
- Loopback binds for hub-spawned servers and the :8090 API (`127.0.0.1`). VERIFIED (`lsof`/bind code).
- RBAC matrix live: no-token 401 · viewer read-only (403 on submit) · operator schema-400 on invalid task · admin toggle 200. VERIFIED.
- Viewer task listing redacts prompt/result. VERIFIED (code; role path exercised via 403/200 tests).
- Bonsai folder move caused zero client interruption (health + model id identical). VERIFIED.

## Residual unknowns

- Whether Qoder/Shams clients send `reasoning_effort` etc. — not audited (their configs).
- Why `postgresql@14` is in error state (KI-004 root cause UNKNOWN).
- Long-run CPU/memory of the polling loop under all service probes (spot checks: 0% CPU).

## Addendum (later 2026-12-15)

- App converted from tray popover to a maximized standard window (D-010); backend API gained startup bind retries + watchdog self-heal after a bind race left :8090 serving a stale instance (found via dashboard checks; fixed by killing the survivor and relaunching the fresh build).
- Ollama context cap deployed via user LaunchAgent (`OLLAMA_CONTEXT_LENGTH=8192`, env verified in serve process; capped-load runtime check pending next natural request) — see KI-016.
- Watchdog alerts auto-expire (10 min) + dismiss API/UI; task submissions deduped (identical queued/running within 60s returns existing); router log source-id bug fixed (`router` → `llama-router`) with copy everywhere (KI-015/KI-017).
- OpenClaw gateway stopped and deregistered (KI-014); OpenCode Ollama model list aligned to installed models (KI-013 in TESTING/KNOWN_ISSUES history).
