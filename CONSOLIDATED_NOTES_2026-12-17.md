# CONSOLIDATED NOTES — 2026-12-17 (user-provided source material, mapped to repo state)

Source: user pasted a consolidated architecture & implementation notes document
(Parts 1–15) on 2026-12-17. This file maps each part to the repository's authoritative
docs and records what was newly built from it. Where this file and the repo docs
disagree, the repo docs win (`PROJECT_CONTEXT_INDEX.md` authority order).

## Part 1–9 — architecture & decisions: ALREADY IN FORCE

Everything in Parts 1–9 (three planes, permanent gateway :8090/v1, management API,
one registry, runtime reconciler, ownership classes, endpoint exclusivity, resource
accounting, snapshot consistency, manager adoption) is implemented and live-verified:
see `DECISIONS.md` D-011…D-047 and `MILESTONES.md` M1…M25. The document's "current
state" snapshot (PIDs 2512/6717, :8080 dual claim, 162 MB vs 9,356 MB) is historical;
all five inconsistencies were resolved in M17–M20 (see KI-019/020/022/026/030).

## Part 10 — Control Plane UI: IMPLEMENTED THIS SESSION (T-015, M26)

Eight screens with a remembered last screen (localStorage) + ⌘K command palette:
Overview · Servers · Models · Agents · Performance · Collective · Activity ·
AI Assistant · Settings. Overview answers the five questions (gateway, resources,
active models, incidents). Screens consume the same RouterState/reconciler snapshot
as every other surface (D-035). Keyboard-accessible tabs (role=tablist,
aria-selected), copy controls throughout, reduced-motion respected via existing
tokens. Verified: rendered window screenshot + tsc/build clean.

## Part 11 — Repo-aware Infrastructure Agent: WIRED THIS SESSION (T-014, M26)

Three modes map onto existing typed operations (no shell bypass): Diagnose =
Snapshot/Debug (read-only, now including machine memory checks: 3s swap sample,
available RAM/pressure, top consumer + fix hint, gateway health, wired limit);
Fix = debug output fix hints + "Apply fix" button (typed Server optimise path);
Manage = the existing Start/Stop/Restart/adopt controls (approval-gated by
ownership). New routes: `GET /api/repos`, `GET /api/repos/:id/debug`. Redaction
unchanged (hub parsers read only displayName/baseUrl/model; secrets never copied).

## Part 12 — Performance Optimizer (LSMS-PERF-001): IMPLEMENTED M20–M25

PERF-01…12 all delivered and verified (see `MILESTONES.md` M20–M25,
`PERFORMANCE_OPTIMIZER_SPEC.md` status notes). The document's Part 12 matches the
saved spec; deviations recorded there: optimizer events are long-polling (true SSE
deferred to D-019), Rust module layout kept flat (`optimizer.rs`) instead of the
proposed `optimizer/` tree (same MVC boundary, one file per responsibility group).

## Part 13 — Collective Intelligence: MVP IMPLEMENTED THIS SESSION (M26, D-048/049)

- Virtual orchestrator IDs on the permanent gateway: `local-auto` (adaptive
  single-model selection from measured outcomes + benchmarks, task-class heuristic)
  and `local-collective` (sequential analyze→synthesize through the SAME typed
  collective executor: admission-gated, unload+verify between heavy stages,
  parallel refused on 24 GB). Discoverable via `GET /v1/models` (+ `/:id`),
  never in the physical catalogue/residency/benchmarks.
- No fixed roles: selection = `rank_models_for_task` over the outcome ring +
  benchmark history (evidence-only; no evidence = not ranked).
- Collaboration observability: responses carry `x_local_collaboration` (stages,
  per-stage model/http/tokens/secs/unload actions) and `x_local_participation`
  (orchestrator/task/resolved); the Collective screen renders pool, ranking and a
  sample-run inspector.
- Live-verified: local-auto → resolved bonsai-2b, correct answer; local-collective
  → qwen4-35b analyze → unload verified → bonsai-2b synthesize, both stages 200.
- NOT implemented (future, T-021): parallel collective, shared-workspace artifact
  store beyond the findings string, outcome-driven *learning* feedback loop into
  selection weights, topology visualisation.

## Part 14 — optimization guidance: ALREADY IN FORCE / IMPLEMENTED

Balanced baseline = default profile; admission policy incl. hysteresis = PERF-03
(high pressure now blocks HEAVY loads only, per the doc's own table — D-050);
scheduler rules = PERF-08; SSE streaming = M24; Ollama env extension = PERF-05
plan flow (preview→approve→apply→verify, KI-016 rollback intact). Wired limit is
an upper limit, displayed with active-vs-intended distinction (never auto-applied).

## Part 15 — roadmap & definition of done

P0 items (runtime reconciliation/identity, lifecycle engine, one runtime API) =
M17–M20, done. P1 Control Plane UI = T-015 done this session; P1 Repo-agent modes =
T-014 done this session. P2 advanced automation = roadmap R-xx + collective future
work (T-021). Definition-of-done criteria are tracked per milestone in
`MILESTONES.md`; the global principles (preserve Shams :3001, no heavy-model
stampede, rollback paths) remain AGENTS.md hard rules.

## Repo Agent task stages (document's final TASK)

Stages 1–7 (investigation, reproduction, authoritative runtime model, endpoint
collisions, lifecycle engine, unified API/UI, control-plane UI) = done across
M17–M26. Remaining documented gaps: GUI click-path checklist (T-001, user at
desktop), clean npm install (KI-001), persistent task queue (R-01).

## Addendum (2026-12-17, post-consolidation) — agent-server card copy-status + context menu

Follow-through of hard rule 10 (copyable by default) / KI-015+KI-017 to the managed agent-server cards (T-121, D-051). Each window card gains a ghost **Copy status** button — a one-click diagnostic dump (name+id · status · health · readiness · inference URL · pid/CPU/footprint/RSS/model-state · verified ownership · endpoint-conflict · last-error) — and a right-click **context menu** mirroring the card actions (Copy status · Copy inference URL · Stop · Start/Restart), each honouring the same capability gates as the buttons. Pure View change in `src/main.ts` (no backend surface). Verified: `tsc --noEmit` + `vite build` clean, `cargo test` 23/23, rebuilt and reinstalled to `/Applications` (gateway :8090 online post-install). Post-install live recommendations (user-action items): Metal wired limit reset to 0 (reapply `sudo sysctl iogpu.wired_limit_mb=18944`) and Ollama.app GUI displacement (KI-016 — quit the GUI, then Start the Ollama card to restore the capped 8192-ctx agent).