# ROADMAP — local-server

Horizons: **Now** = implemented this session · **Next** = designed, unbuilt · **Later** = vision. Evidence/status per item; completion authority is `MILESTONES.md`.

## Now (done, see MILESTONES)

- M1 Tauri v2 menu-bar scaffold + popover/tray (no Dock icon).
- M2 llama.cpp router preset + model switching API (verified on test port).
- M3 Universal service registry (spawn/brew/monitor tiers, 15 services).
- M4 Bonsai consolidated into `~/local-server/bonsai227b` by rename; Qoder model paths repointed; zero-interruption verified.
- M5 Central schema (`config/schema.json`) + MVC split (`model.rs`), fail-closed validation.
- M6 Task runner MVP (Qoder-style background tasks, schema state machine).
- M7 Inbuilt repo-aware debug/help agent (snapshot/debug/ask).
- M8 AI agent hub panel (Qoder/OpenCode/Shams/Ollama detection, copy endpoint).
- M10 Backend API + RBAC + dashboard frontend.
- M11 Dynamic per-service resource usage.
- M12 Memory-optimised operation (guard, Free Memory, Qwen4 q4_0 KV, Ollama context cap).
- M13 Watchdog + Server optimise (alerts auto-expire; task dedupe; router-log copy).
- Full doc set (this folder) for further use.

## Next

| ID | Item | Why | Depends on |
|---|---|---|---|
| R-01 | Persistent task queue (`tasks.json` per central schema, survive restart) + priorities/quotas; router serialises GPU tasks | Tasks currently die with the app; multi-agent use needs durability + fair scheduling on 24 GB | M6 |
| R-02 | Streaming task output (SSE into task record, live token view) | Long generations currently show nothing until done | R-01 |
| R-03 | GUI end-to-end verification pass (click every button: spawn/stop/router switch/task/repo-ask) + checklist sign-off | Only unit/API-level verification exists so far | M6–M8 |
| R-04 | One-click “Register in Qoder/OpenCode” writers (backup + schema-validated JSON writes, router model ids) | Hub currently only *detects* agents; writing providers closes the loop | M5, M8 |
| R-05 | Clean `npm install` (remove `node_modules` symlink, commit `package-lock.json`) when registry cooperates | KI-001 | external network |
| R-06 | Apply wired limit runbook automation check (window header shows status; document per-reboot step for agents) | KI-002 |

## Later (vision: unique hub for AI agents)

| ID | Item |
|---|---|
| R-07 | Agent-to-agent delegation: agent A submits a task naming agent/model B (e.g. Qoder → qwen4-35b patch, Shams → bonsai-2b classify); hub routes, enforces quotas, returns result. |
| R-08 | Per-agent usage/latency panel (tokens/sec from server timings/slots, per-client counters) + shared `reasoning_effort: low` coding profile. |
| R-09 | Auto-start on demand: first request to a hub endpoint spawns the right backend (router autoload covers llama.cpp; extend to Ollama/brew tiers). |
| R-10 | Repo agent deepening: run repo test suites as tasks, summarise failures, open fix tasks — still suggestion-only until a human/agent approves edits. |
| R-11 | Multi-machine/LAN hub mode is explicitly **out of scope** unless binds/auth are redesigned (localhost trust model, see `SECURITY.md`). |
| R-12 | Performance Optimizer workstream (LSMS-PERF-001, Balanced profile): telemetry extension → admission guard → residency manager → safe config preview → optimizer API/UI → scheduler → benchmarks → Collective Intelligence. **Specification saved, NOT implemented**; see `PERFORMANCE_OPTIMIZER_SPEC.md` (incl. grounding review §0: what already exists vs new work). |
| R-13 | Collective retry escalation ladder (T-021): on 429 / queue-limit / timeout from a ranked candidate, step to the next ranked model, then wait for admission recovery (hysteresis) before declaring failure; each rung recorded in `x_local_collaboration` stages. |
| R-14 | Collective cost + success-probability scoring (T-021): rank score already joins measured outcomes × benchmarks (D-049); extend with an explicit success-probability prior (per model, per task class) and a cost profile (tokens/sec, load/unload seconds, RAM MB) — surfaced read-only on the Collective screen; no fixed roles. |
