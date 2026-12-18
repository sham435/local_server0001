# BLUEPRINT — local-server universal AI hub

Consolidated blueprint. Detail lives in the linked docs (see `PROJECT_CONTEXT_INDEX.md`); this file is the map, not a second source of truth.

## Vision

One menu-bar app controls every local AI server and mediates every AI agent on this Mac, so no agent ever needs to know model file paths — only hub URLs. Servers communicate as schema-controlled background **tasks** (Qoder-style): submit → queued → running → result, with one model resident in 24 GB at a time.

## System context

```mermaid
flowchart LR
    subgraph Agents
      Q[Qoder custom models]
      OC[OpenCode]
      SA[Shams AI Rails/Docker]
      UI[local-server window]
      RA[Repo agent - inbuilt]
    end
    subgraph Hub["local-server (Tauri v2, MVC + central schema)"]
      C[Controller: Tauri commands + tray]
      M[Model: schema.json, services/repos registry, task records]
      V[View: window WebView]
    end
    subgraph Servers
      R[llama.cpp router :8080 models-max 1]
      Q4[Qwen4 standalone :8081]
      B27[Bonsai 27B standalone :8080]
      B2[Bonsai 2B standalone :8910]
      OL[Ollama :11434]
      BR[brew: PG/Redis/MinIO/MySQL/Tor]
      MO[monitor: Mongo/Docker/proxy/OpenClaw/Puma]
    end
    Q -->|http://127.0.0.1:8080/v1| C
    OC -->|localhost:11434/v1 + cloud| C
    SA -->|BONSAI2_BASE_URL :8080/v1, OLLAMA_HOST| C
    UI --> C
    RA -->|repo-aware tasks| C
    C --> M
    V --> C
    C --> R & Q4 & B27 & B2 & OL & BR
    C -.probe only.-> MO
```

## Modules

| Module | Responsibility | Doc |
|---|---|---|
| Model (`src/model.rs`, `config/schema.json`) | Central-schema types + validation, service/repo registries, hub parsers, task records/requests/transitions | `ARCHITECTURE.md`, `DATABASE_SCHEMA.md` |
| Controller (`src/lib.rs`) | Tray/window, spawn/brew control, router model switching, hub detection, task runner, repo snapshot/debug — all schema-gated | `ARCHITECTURE.md` |
| View (`index.html`, `src/main.ts`) | Window UI, 2 s polling, HMR in dev | `ARCHITECTURE.md` |
| Data (`bonsai227b/`) | GGUF models + bundled `llama-server` + tools/tests (nested repo, moved by rename) | `DEPLOYMENT.md` |

## Key flows

1. **Model switch (router):** window → `switch_model` → `POST :8080/models/load|unload` → router unloads previous model (`--models-max 1`), loads requested. Verified against the real binary on a test port.
2. **Task:** agent/UI → `submit_task` (schema-validated) → queued → running → `POST` target server chat endpoint → completed/failed/cancelled → View polls `list_tasks`.
3. **Repo agent:** select repo → snapshot (git branch/dirty/last commit, related-port probes) → debug (checks + fix hints) → ask (snapshot context + question submitted as a `Repo agent` task).
4. **Hub detection:** Controller reads Qoder/OpenCode configs (URLs/models only), probes loopback ports, View lists clients with copy-endpoint actions.

## Milestones (summary; evidence in `MILESTONES.md`)

M1 menu-bar scaffold ✅ (later superseded by maximized window, D-010) · M2 router preset ✅ · M3 universal registry ✅ · M4 Bonsai move with zero interruption ✅ · M5 central schema + MVC ✅ · M6 task runner MVP ✅ (GUI click-path unverified) · M7 repo agent ✅ (same caveat) · M8 agent hub panel ✅ (same caveat) · M9 doc set ✅ · M10 backend API + RBAC + dashboard ✅ · M11 dynamic resources ✅ · M12 memory-optimised operation ✅ · M13 watchdog + Server optimise ✅ (repo immediate-handling wiring in progress, T-014).

## Acceptance criteria (final)

- [x] One app starts/stops/probes every registered local server; external processes never killed.
- [x] Qoder, Shams AI and Ollama clients keep working at unchanged URLs after the Bonsai move.
- [x] Invalid config fails closed against `config/schema.json`.
- [ ] GUI click-paths (spawn/stop/task/repo-ask) exercised end-to-end in the running app — manual checklist in `TESTING.md`, still open.
- [ ] Persistent task queue + streaming (roadmap, `ROADMAP.md`).
