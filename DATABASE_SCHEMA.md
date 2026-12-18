# DATABASE_SCHEMA — local-server data stores

**There is no embedded database in this app (VERIFIED).** State lives in (1) the central schema + JSON/INI config files in `config/`, (2) in-memory runtime records, and (3) external systems this app monitors but does not own. The contract for (1) and (2) is `config/schema.json` — this doc explains it, the schema file governs.

## 1. Central schema (`config/schema.json`, JSON Schema 2020-12)

`$defs`: `service`, `servicesFile`, `repo`, `reposFile`, `hubClient`, `taskStatus`, `task`, `taskSubmission`, `taskTransitions`. Enforced in Rust by `model.rs` validators (hand-rolled, no extra dependency — D-003). Top-level `properties` re-export the main shapes for external tooling.

## 2. Service registry (`config/services.json` → `service`)

| Field | Type / rule | Notes |
|---|---|---|
| `id` | slug `^[a-z0-9][a-z0-9@._-]*$`, ≤64 | e.g. `llama-router`, `postgresql@18` |
| `name` | 1–80 chars | display name |
| `port` | 1–65535 | canonical ports in `AGENTS.md` |
| `probe` | `tcp` or `http:/<path>` | health check kind |
| `control` | `spawn` \| `brew` \| `monitor` | spawn ⇒ `program` required; brew ⇒ `brew_name` required |
| `program`, `args` | strings ≤512, ≤64 args | placeholders `{llama_bin} {ollama_bin} {preset} {home}` |
| `brew_name`, `description` | strings | brew tier / UI tooltip |

Integrity: invalid file ⇒ whole registry rejected at load (fail closed), logged, UI shows empty list.

## 3. Repo registry (`config/repos.json` → `repo`)

`id` slug, `name`, `path` (`~/…` or `/…`, ≤512), `description`, `related_ports[]` (≤16), `expect_paths[]` (≤32, relative). Same fail-closed rule. Expansion: `~/` → `$HOME` at runtime only; the file stays portable.

## 4. Router presets (`config/models.ini`, llama.cpp INI — not JSON)

`[*]` shared keys (`ngl`, `flash-attn`, `cache-type-k/v`, `jinja`) overridden per section. Sections = model ids: `bonsai-27b`, `bonsai-2b`, `qwen4-35b` with `model`/`mmproj` absolute GGUF paths, `hf`, `override-tensor`, `load-mode`, `ctx-size`, sampling keys. Every referenced file verified present after the Bonsai move (see `TESTING.md`).

## 5. Tasks (in-memory `TaskRecord`, schema `task`)

Fields: `id` (`t-<millis>`), `agent` (enum incl. `Repo agent`), `service` (`llama-router|ollama`), `model`, `prompt` (≤8000), `status`, `result` (≤20000), `error` (≤500), `created_at`, `started_at`, `finished_at` (epoch secs). Transitions per `taskTransitions`. **Ephemeral**: capped at 50 records, lost on app quit — persistence is roadmap R-01 (`tasks.json` conforming to this same `task` def).

## 6. External stores (read-only / monitored, not owned)

| Store | Access from this app | Fields used |
|---|---|---|
| `~/.qoder/settings.json` | read-only parse | per provider: `displayName`, `baseUrl`, `model` only — `apiKey` never read into app state |
| `~/.config/opencode/opencode.json` | read-only parse | per provider: `options.baseURL`, model id keys only |
| Shams AI `.env` / container env | not read by the app (URLs verified manually during setup) | `BONSAI2_BASE_URL`, `OLLAMA_HOST` → hub client entries |
| PostgreSQL 18 (`shams_development`) :5432, MongoDB :27017, MinIO :9000, Redis :6379 | TCP/HTTP probe only | online/offline; Shams' own `DATABASE_SCHEMA.md` (in its repo) governs its DB |
| `bonsai227b/` git repo | read-only git inspection | branch, porcelain status, last commit |
| Ollama serve (user LaunchAgent `com.sham4.ollama-serve`) | env-capped context (`OLLAMA_CONTEXT_LENGTH=8192`) | serve process env (`ps eww`) + `/api/ps` runner state |

## Relationships (logical)

`services.json` 1—n `models.ini` presets (router service references the preset file; other spawn services carry inline args). `repos.json` n—n ports (related services). `tasks` n—1 service (endpoint+model) and n—1 agent (origin label). No foreign keys — integrity is schema validation at load/submit time, plus file-existence checks in repo debug.
