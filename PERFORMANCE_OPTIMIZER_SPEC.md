# PERFORMANCE_OPTIMIZER_SPEC — Local Server Management Studio

Specification ID: LSMS-PERF-001 · Version: 1.0 · Status: **PROPOSED — not implemented**
Source: user-provided specification (2026-12-17), grounded against the repository the same day.
Execution status: **specification prepared only** — no source files, services, LaunchAgents, environment variables or running processes were modified to produce it.

---

## 0. Specification review & grounding (2026-12-17, evidence-based)

This review records what the specification asks for versus what this repository has
**already built and live-verified**, what is stale in the spec text, and the integration
decisions PERF implementation must honour. Evidence references are to `MILESTONES.md`
(M…), `DECISIONS.md` (D…), `KNOWN_ISSUES.md` (KI…), `TASKS.md` (T…) and live API probes.

### 0.1 Already implemented — do NOT rebuild (re-scope as "verify + extend")

| Spec area | Existing verified implementation | Evidence |
|---|---|---|
| Unified runtime telemetry & attribution (PERF-01) | Runtime Reconciler: one timestamped snapshot (`GET /api/v1/runtime`, `observed_at` epoch secs) drives window, dashboard, watchdog and gateway; per-PID single attribution with cmdline identity; **footprint (`mem_mb`) and RSS (`rss_mb`) reported separately**; dedupe by pid | M17/M18, D-027…D-036, KI-019/020/022 |
| The "162 MB vs 9,356 MB" discrepancy (§4.2) | **Already eliminated** — root causes fixed (wrong-process RSS, double attribution, footprint-vs-RSS confusion); both metrics now surfaced side by side and labelled | KI-019, KI-020, KI-022 |
| Model-loading verified from provider, never from PID existence | Model→instance association from live `/v1/models` (both old `data[]` and master `models[]` formats) + Ollama `/api/ps`; `model_state` per instance; card shows lifecycle × health × readiness × model separately | M17/M19, KI-025/026 |
| Ownership / supervision accuracy | Verified runtime ownership (supervised / recovered / launchagent / homebrew / app_orphaned / external); provenance-verified orphan recovery; zombies reaped; never "external" merely for missing child handle | M18, D-038, KI-024/026 |
| Memory guard with pressure bands (§2.2 partial) | Guard refuses at high/critical, warns-and-proceeds at elevated; resident-model credit; incremental-footprint ceiling vs wired budget (`model_budget_mb`, 16,896 MB at 18944) | M12, D-039 |
| Watchdog signals (§3 metric separation) | Alert on **swap-in rate + concurrent low available RAM**, not on existing swap allocation; dedupe 5 min; auto-expire 10 min; dismissible; copyable | M13, KI-015 |
| Operations history / auditability (§10 rollback records, partial) | Typed `OperationRecord` for every start/stop/restart/model action; `GET /api/v1/operations`; dashboard recent-operations | D-032 |
| Gateway stable identities (§6.5) | Permanent `:8090/v1`; logical model IDs never leak paths; response `model` rewritten to logical ID; per-model routing to the identity-verified running instance | D-012/D-018/D-037, KI-023 |
| RBAC / loopback (§8) | Loopback-only, token RBAC (viewer<operator<admin), loopback-dev fallback; viewer redaction | D-022, M10 |
| Wired-limit handling (§2.3) | Read + display + `wired_ok` detection + user-run-sudo toggle flow; never auto-privileged | KI-002 flow, live 2026-12-16 (18944 applied by user) |
| Optimise covering controllable services | Server optimise / Free memory stop supervised **and** provenance-verified recovered services through the lifecycle engine; offline services never controllable; Ollama excluded | KI-028 |
| Qwen4 verified managed model (§3 pool) | `running · healthy · ready · model=loaded`, supervised, :8081, fresh llama.cpp build; gateway chat verified | M19, KI-027 FIXED |

**PERF-01 re-scope:** telemetry *attribution* is done and verified. PERF-01 becomes
"verify + extend": add compressed-memory and swap-out-rate fields, an explicit
GPU/Metal-unavailable flag, snapshot `source`/`freshness`/`warnings` fields (§4.2),
and the sampling cadence of §4.3 — on top of the existing reconciler, not beside it.

> **Status update 2026-12-17 (M20 / D-040):** PERF-01 fields are IMPLEMENTED and
> live-verified — `compressed_mb`, `swap_used_mb`, `swap_in_per_sec`,
> `swap_out_per_sec`, `gpu_metrics_available`, snapshot `source`/`freshness`/
> `warnings` (pure rules; historical-swap-vs-thrash warning verified live),
> surfaced via `/api/runtime`, `/api/resources` (+v1) and the dashboard.
> Remaining: §4.3 dedicated 3s sampler + history endpoints → PERF-06.
> Next unblocked: PERF-02 (profile schema + policy engine) → Phase B.
>
> **Phase B COMPLETE 2026-12-17 (M21 / D-041..D-043):** PERF-02 profiles, PERF-03
> admission hysteresis, PERF-04 residency manager (provider-verified states, pins,
> policy-gated verified eviction, standalone never auto-evicted) — 18/18 tests +
> live-verified. Bonus fix KI-029: spawn children no longer die on app restart
> (durable log files), making orphan recovery actually reachable (Qwen survived a
> real app kill and recovered with the same pid). Next unblocked: PERF-05 (safe
> config preview) + PERF-06 (optimizer API); Phase C.

### 0.2 Stale or incorrect facts in the spec text (fix during implementation)

1. **Router port**: spec §6.2 and the §3 diagram target the router at `:8080`. Since
   D-037 the llama.cpp router is **:8083**; **:8080 is the Bonsai 27B standalone**
   (kept stable for Qoder/Shams clients). Update targets to the registered endpoints
   (router :8083, standalone :8080, Qwen4 :8081, Bonsai 2B :8910, TwIL :8084).
2. **"D-037 through D-046"**: `DECISIONS.md` currently ends at **D-039**. D-040…D-046
   are *reserved for decisions the Optimizer will make* (snapshot schema extension,
   profile system, admission controller, residency manager, scheduler, streaming
   passthrough, collective orchestration). Record each as D-04x when implemented —
   they do not exist yet.
3. **Snapshot wire format**: §4.2's example JSON uses ISO-8601 + `source`/`freshness`.
   The live snapshot uses epoch seconds (`observed_at: u64`) and no freshness fields.
   Decision (D-040): extend `RuntimeSnapshot` additively (keep epoch seconds for
   wire compatibility; add `source`, `freshness`, `warnings`, compressed/swap-out
   metrics) rather than migrate.
4. **Topology drift**: the diagram predates TwIL (:8084, fresh llama.cpp build), the
   :8083 router move, and the dual-binary reality (bundled 10787 for Bonsai presets,
   master build for Qwen4/TwIL). Re-draw at implementation time.
5. **Ollama env (§6.1)**: verified true that the LaunchAgent sets
   `OLLAMA_CONTEXT_LENGTH=8192` (plist inspected 2026-12-17; it is the *only* env var
   today). The four additional vars are **proposals only** — the plist is a
   user-owned file; changes go through preview → explicit approval → backup →
   controlled restart → verify-effective-env, with the documented KI-016 rollback.
6. **Live state at grounding time** (2026-12-17): Qwen4 supervised/running/loaded;
   Ollama stopped (user Stop, 2026-12-16 23:54); router/Bonsai/TwIL/2B stopped;
   wired 18944 `wired_ok: true`; pressure ok, ~9.1 GB free; swap still allocated
   (consistent with the spec's own "do not reboot solely to clear swap").

### 0.3 Integration constraints (mandatory, from repo hard rules)

- **No second inventory or controller**: the Optimizer reads `config/services.json` +
  the runtime snapshot and calls the *existing* lifecycle engine. Residency/scheduler
  state is transient (in-memory or `optimizer.json` for **user preferences only** —
  never PIDs or loaded-state in config; spec §11 agrees).
- **Gateway streaming does not exist yet**: today `:8090/v1` forces `stream: false`
  upstream and relays complete responses (KI-018). PERF-08/§7.4 must implement true
  SSE passthrough with backpressure/cancellation — this is new work, not a tweak.
- **Single-heavy-model policy stays**: the admission controller (PERF-03) *extends*
  the existing guard (headroom target + hysteresis per §2.2); it must not weaken the
  current refuse-at-high/critical semantics.
- **Never signal unmanaged processes; never auto-restart; never touch** Shams AI :3001,
  News-Monster, databases, model files/caches, or the user's sudo boundary (AGENTS.md
  hard rules 2/3/7/9 + this repo's standing no-sudo agent rule).
- **Benchmarks (§13)** run sequentially on existing managed instances only; never
  simultaneous heavy models on this 24 GB machine (spec §12.3 concurs).
- Chat artifacts ("Worked for 31s", citation markers, duplicated prompt lines) were
  stripped from the saved spec; content is otherwise verbatim.

### 0.4 Verdict

The specification is sound and consistent with the architecture built so far. Implement
in the stated phase order (A→F). Phase A (PERF-01) is largely complete — re-scope per
§0.1. First decision to record when work starts: D-040 (snapshot schema extension).

---

# Implementation Specification: Performance Optimizer — Balanced profile

(Verbatim user-provided specification below. Design only — no changes executed.)

Product: Local Server Management Studio
Platform: macOS · Apple Silicon M4 Pro · 24 GB unified memory · 20-core GPU
Backend: Tauri 2 + Rust
Frontend: Vanilla TypeScript
Management API: 127.0.0.1:8090
Universal Agent Gateway: 127.0.0.1:8090/v1

The Balanced profile optimizes for sustained inference, predictable model switching, memory stability and responsive agent clients—not maximum simultaneous model execution.

The design accounts for two important runtime behaviours: Ollama parallel requests can multiply context-memory requirements, and llama.cpp router mode supports a maximum number of simultaneously loaded models and configurable memory margins.

## 1. Product objective

Implement an intelligent Performance Optimizer that continuously observes the local environment and safely optimizes AI inference, model residency, memory allocation, service activity and request scheduling.

The optimizer must integrate with the existing:
- Universal Service Registry.
- Runtime Reconciler.
- Server Lifecycle Manager.
- Universal Agent Gateway.
- Resource Monitoring Engine.
- Watchdog.
- Repo-aware Infrastructure Assistant.

It must not create parallel server inventories or competing lifecycle controllers.

### Primary objectives
1. Prevent unnecessary memory pressure and swap thrashing.
2. Keep inference responsive during normal development work.
3. Load and unload models according to actual demand.
4. Avoid duplicate model loads and competing heavy inference requests.
5. Provide actionable performance recommendations.
6. Apply reversible configuration changes.
7. Preserve existing user configurations unless explicitly approved.
8. Provide measurable evidence that optimization improved performance.

### Non-goals
The first release must not:
- Automatically modify model weights or quantization.
- Automatically terminate unmanaged processes.
- Automatically increase Metal wired memory limits.
- Automatically restart every server during optimization.
- Assume all 24 GB of unified memory is available to inference.
- Force every model to use one context size.
- Introduce fixed AI agent teams or roles.
- Replace the current inference engines.
- Modify Shams AI or its PostgreSQL data.

## 2. Balanced profile specification

The Balanced profile is the default recommended operating mode.

Its strategy is:

One heavy model resident by default, bounded request concurrency, short idle retention, sufficient system memory headroom and controlled background services.

### 2.1 Operating defaults

| Setting | Balanced default |
|---|---|
| Heavy model residency | 1 |
| Heavy model concurrency | 1 |
| Ollama loaded models | 1 |
| Ollama parallel requests | 1 |
| Ollama context | 8,192 |
| Ollama queue capacity | 16 |
| Ollama idle retention | 5 minutes |
| Gateway heavy-request waiting queue | 8 |
| Model autoload | On demand |
| Model preloading | Disabled |
| Memory headroom target | 4 GB |
| Idle managed-model eviction | After 5 minutes |
| Automatic stopping of external servers | Never |
| Automatic stopping of unrelated services | Never |

These are initial policy values. Runtime measurements must validate that they are appropriate for each model.

### 2.2 Memory admission policy

Use a combination of available unified memory, memory pressure, current swap activity and estimated model-loading requirements.

Initial policy:

| Condition | Action |
|---|---|
| Pressure normal, sufficient headroom | Normal inference |
| Available memory below 4 GB | Warn |
| Elevated pressure | Warn and prohibit unnecessary preloading |
| High pressure | Refuse new heavy model loads |
| Critical pressure | Block new heavy workloads and recommend recovery |
| Recovery confirmed | Gradually permit model loading again |

The 4 GB headroom target is an initial configurable threshold, not a universal macOS guarantee.

Use hysteresis to avoid rapid state changes:
- Enter warning after the configured threshold persists for 15 seconds.
- Enter critical mode immediately for a confirmed critical system memory-pressure state.
- Leave warning only after memory recovers above the recovery threshold for 30 seconds.
- Never unload an actively executing model merely because a single memory measurement fluctuates.

Existing project safeguards that refuse high/critical loads and warn at elevated pressure must be retained.

### 2.3 Metal configuration

Existing configuration:

`iogpu.wired_limit_mb = 18944`

Required behaviour:
- Read and display the active value.
- Distinguish active setting from intended setting.
- Preserve the existing 18,944 MB value.
- Detect reboot-related reset.
- Display whether the limit needs reapplication.
- Never silently invoke privileged commands.

The Optimizer must not treat the entire wired-memory limit as an available inference budget.

## 3. Architecture

### 3.1 Component architecture

```
LOCAL SERVER MANAGEMENT STUDIO
             |
   PERFORMANCE OPTIMIZER
             |
  +----------+----------+
  |          |          |
Telemetry  Memory     Policy
Collector  Guard      Engine
  |          |          |
  +----------+----------+
             |
   Model Residency Manager
             |
     Inference Scheduler
             |
      Universal Gateway
         :8090/v1
             |
    PROVIDER ADAPTER LAYER
             |
  +----------+----------+
  |                     |
llama.cpp             Ollama
 Router               Runner
  |                     |
:8080                :11434
  |
Router model catalogue
  |
Bonsai / other GGUF models
```

(Note: grounding §0.2 — router endpoint is :8083 since D-037; redraw at implementation.)

### 3.2 Architectural responsibilities

**A. Telemetry Collector**
Collects system and process metrics.

Sources include:
- vm_stat
- memory_pressure
- sysctl
- Process information.
- ps
- lsof
- Provider health endpoints.
- Provider model inventory.
- Model loading information.
- llama.cpp metrics and slots when enabled and available.
- Ollama runner and model state.

All measurements must have timestamps and source attribution.

**B. Memory Guard**
Responsible for load admission and memory-related safety decisions.

It must not directly kill processes.

**C. Policy Engine**
Evaluates the selected profile against live machine state and produces recommended actions.

**D. Model Residency Manager**
Maintains the logical relationship between models, physical server instances and model-loading state.

**E. Inference Scheduler**
Coordinates requests, bounded queues, concurrency and model switching.

**F. Optimizer Controller**
Exposes the policy, recommendation, preview and application operations to the UI.

## 4. Resource telemetry specification

### 4.1 Required metrics

System metrics:

| Metric | Unit | Collection |
|---|---|---|
| Physical memory | MB | System |
| Available memory | MB | System |
| Memory pressure | State | System |
| Compressed memory | MB | System |
| Swap used | MB | System |
| Swap-in activity | Pages/sec | Interval |
| Swap-out activity | Pages/sec | Interval |
| Wired memory | MB | System |
| Metal wired limit | MB | System |

Per-service metrics:

| Metric | Description |
|---|---|
| PID | Primary process identifier |
| Process tree | Verified descendants |
| CPU | Process CPU percentage |
| RSS | Resident set size |
| Physical footprint | macOS physical memory footprint |
| GPU/Metal memory | Where reliable measurement exists |
| Endpoint | Listening API endpoint |
| Lifecycle | Current service lifecycle |
| Readiness | Actual readiness |
| Model | Loaded model identity |
| Last observed | Snapshot timestamp |

### 4.2 Correct memory accounting

The existing discrepancy between 162 MB and 9,356 MB must be eliminated.

Requirements:
1. Each physical PID is counted once.
2. Parent/child process memory is not double-counted.
3. Multiple registry entries pointing to the same PID are deduplicated.
4. Footprint and RSS remain separate metrics.
5. Unknown GPU allocation is explicitly identified as unavailable.
6. Model residency is validated through provider information.
7. Wrapper processes are not mistaken for model inference engines.
8. Stale metrics must not be shown as current.

Every resource snapshot must include:

```json
{
  "observed_at": "ISO-8601 timestamp",
  "source": "runtime-reconciler",
  "freshness": "live",
  "system": {
    "physical_mb": 24576,
    "available_mb": 0,
    "pressure": "normal",
    "swap_used_mb": 0
  },
  "models": [],
  "services": [],
  "warnings": []
}
```

The numbers above are placeholders for schema illustration, not live measurements.

(See grounding §0.2 item 3 — keep epoch seconds; add fields additively via D-040.)

### 4.3 Sampling frequency

Recommended defaults:
- System memory: every 3 seconds.
- CPU and process statistics: every 3 seconds.
- Provider readiness: every 5 seconds.
- Model catalogue: on changes and periodically.
- Detailed process discovery: every 10–15 seconds.
- Heavy diagnostics: on demand.
- Dashboard state updates: event-driven with polling fallback.

Do not launch ps, lsof and other expensive process-discovery commands excessively.

## 5. Model Residency Manager

### 5.1 Purpose

Manage which models are loaded, unloaded and available for inference.

The model registry must distinguish:
- Model definition.
- Physical model file.
- Provider.
- Server instance.
- Runtime loading state.
- Estimated memory requirement.
- Measured memory consumption.
- Context capability.
- Last inference timestamp.
- Pinned status.

### 5.2 Residency lifecycle

```
UNLOADED
   |
   v
ADMISSION_CHECK
   |
   v
LOADING
   |
   v
HEALTH_CHECK
   |
   v
READY
   |
   v
ACTIVE_INFERENCE
   |
   v
IDLE
   |
   v
EVICTION_CHECK
   |
   v
UNLOADING
   |
   v
UNLOADED
```

Failure paths must preserve a clear error state and allow recovery.

### 5.3 Model admission process

Before loading a model:
1. Confirm the requested model exists.
2. Discover the provider and selected runtime instance.
3. Confirm that the endpoint is owned by the expected server.
4. Check whether the model is already loaded.
5. Estimate memory requirements.
6. Read current memory pressure and headroom.
7. Check active requests.
8. Determine whether another heavy model must be unloaded.
9. Generate a resource admission decision.
10. Start the load operation only when safe.

If model memory requirements are unknown, use conservative estimates and the single-heavy-model limit.

Do not treat compressed model file size as the complete runtime memory requirement.

### 5.4 Switching models

A switch operation must:
1. Queue the incoming request.
2. Stop accepting additional requests for the outgoing heavy model where needed.
3. Wait for active requests to finish or reach their approved timeout.
4. Unload the previous model through its provider adapter.
5. Verify unloading.
6. Reassess available memory.
7. Load the requested model.
8. Verify actual provider readiness.
9. Release waiting requests.

If switching fails, return a structured failure with the last known state.

No arbitrary process termination.

### 5.5 Pinning

Allow users to pin a frequently used model.

Pinned models:
- Are protected from ordinary idle eviction.
- Remain subject to the global memory admission policy.
- Must not cause unsafe additional heavy-model residency.
- Can be explicitly unpinned.

Default Balanced profile: no heavy model is pinned automatically.

## 6. Safe provider configuration

Changes must be generated as previewable configuration diffs.

No provider configuration is automatically rewritten during profile selection.

### 6.1 Ollama

Target: `127.0.0.1:11434`

Recommended proposed environment:

```
OLLAMA_CONTEXT_LENGTH=8192
OLLAMA_MAX_LOADED_MODELS=1
OLLAMA_NUM_PARALLEL=1
OLLAMA_MAX_QUEUE=16
OLLAMA_KEEP_ALIVE=5m
```

Requirements:
- Preserve the current managed LaunchAgent architecture.
- Preserve its existing executable and paths.
- Preserve model storage configuration.
- Preserve existing logging configuration.
- Never modify the Ollama.app or launchd configuration without a preview.
- Do not restart Ollama automatically.
- Report that settings require a controlled LaunchAgent restart.
- Verify the effective environment after restart.

The configuration should only be changed when the user approves the exact proposed diff.

Official configuration references:
- https://github.com/ollama/ollama/blob/main/docs/faq.mdx
- https://github.com/ollama/ollama/blob/main/envconfig/config.go

(Grounding: current plist sets only `OLLAMA_CONTEXT_LENGTH=8192`; the rest are proposals — see §0.2 item 5.)

### 6.2 llama.cpp router / Bonsai

Target: the router's registered endpoint (grounding: **:8083** since D-037; spec originally said :8080).

Retain the established router mode:

```
--models-max 1
```

Policy:
- One heavy model loaded by default.
- One heavy generation in progress by default.
- Do not force a global context reduction.
- Preserve existing preset model identifiers.
- Preserve working model paths and aliases.
- Do not add unverified command-line parameters.
- Do not change KV cache quantization automatically.
- Do not change GPU offloading automatically.
- Keep existing server startup arguments unless a benchmark-backed recommendation is approved.

The `--models-memory-margin` router option may be evaluated in a later tuning phase using measured Metal memory behaviour.

Official reference:
- https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md

### 6.3 Qwen4 standalone

Target: `127.0.0.1:8081`

Requirements:
- Preserve current working launch configuration.
- Retain App-managed Spawn supervision.
- Verify PID and process ancestry.
- Confirm model loading independently from process health.
- Use controlled unloading before switching heavy models.
- Never create a second instance on the same endpoint.

### 6.4 Bonsai 2B standalone

Target: `127.0.0.1:8910`

Treat as a potential lightweight model.

It can be considered for concurrent use only when its measured memory requirement and the live system budget permit.

Do not classify a model as lightweight solely by its parameter count.

### 6.5 Agent gateway

Permanent endpoint: `http://127.0.0.1:8090/v1`

The Optimizer must never change connected agents' Base URLs.

Provider-specific configuration remains behind the gateway.

## 7. Inference Scheduler

### 7.1 Scheduling objectives
- Minimize user-visible latency.
- Avoid duplicate heavy model loading.
- Maintain bounded queues.
- Protect active streaming requests.
- Prioritize interactive requests over background tasks.
- Allow sequential collective inference.

### 7.2 Request classes

| Class | Priority |
|---|---|
| Interactive agent request | High |
| User-submitted task | Normal |
| Collective intelligence stage | Normal |
| Background evaluation | Low |
| Benchmarking | Lowest |

These classes must not bypass the global memory admission policy.

### 7.3 Concurrency

Balanced defaults:
- One heavy generation at a time.
- Lightweight concurrency subject to measured capacity.
- One model-switch operation at a time per physical server.
- One active model-load operation at a time by default.
- Bounded waiting queue.

Requests must receive structured overload responses instead of waiting indefinitely.

### 7.4 Streaming

SSE streaming requirements:
- Preserve OpenAI-compatible response formatting.
- Forward provider chunks promptly.
- Implement backpressure.
- Detect client disconnects.
- Cancel provider work when cancellation is supported.
- Ensure cancellation does not corrupt the model lifecycle state.
- Avoid buffering complete model responses in memory.

(Grounding: gateway streaming passthrough does not exist yet — KI-018; this is new work.)

### 7.5 Collective Intelligence integration

The Optimizer provides resource decisions to the future Collective Intelligence engine.

Supported execution modes:
- Single model.
- Sequential multi-model.
- Parallel multi-model when safe.

Do not make the Performance Optimizer responsible for deciding task semantics or model collaboration roles. That belongs to the orchestration engine.

The Optimizer only provides capacity, availability and execution constraints.

## 8. Management API specification

All endpoints belong to the existing API server on port 8090.

Base: `http://127.0.0.1:8090/api/v1`

All operations must use existing authentication, RBAC and request validation.

### 8.1 Profile API

| Method | Endpoint | Function |
|---|---|---|
| GET | /optimizer/profile | Read active profile |
| PUT | /optimizer/profile | Update profile preference |
| GET | /optimizer/profiles | List available profiles |
| GET | /optimizer/settings | Read effective settings |

Example profile:

```json
{
  "id": "balanced",
  "name": "Balanced",
  "heavy_models_max_loaded": 1,
  "heavy_inference_concurrency": 1,
  "memory_headroom_mb": 4096,
  "idle_eviction_seconds": 300,
  "autoload": "on_demand",
  "preload": false,
  "auto_stop_external": false
}
```

Profile selection must not immediately change running services.

### 8.2 Telemetry API

| Method | Endpoint | Function |
|---|---|---|
| GET | /optimizer/telemetry | Current metrics |
| GET | /optimizer/telemetry/history | Historical measurements |
| GET | /resources | Existing normalized resource view |
| GET | /optimizer/health | Optimizer subsystem health |

Support optional query filters:
- service_id
- model_id
- from
- to
- interval

Avoid introducing a second competing resource endpoint when the existing resource API can be extended.

### 8.3 Recommendations API

| Method | Endpoint | Function |
|---|---|---|
| GET | /optimizer/recommendations | Current recommendations |
| GET | /optimizer/recommendations/:id | Recommendation details |
| POST | /optimizer/recommendations/:id/dismiss | Dismiss recommendation |

Each recommendation should contain:

```json
{
  "id": "rec-001",
  "severity": "warning",
  "category": "memory",
  "title": "Heavy model admission blocked",
  "evidence": [],
  "suggested_actions": [],
  "requires_approval": true,
  "created_at": "ISO-8601 timestamp"
}
```

Dismissal must not change system configuration.

### 8.4 Optimization plan API

| Method | Endpoint | Function |
|---|---|---|
| POST | /optimizer/plan | Generate dry-run plan |
| GET | /optimizer/operations/:id | Inspect operation |
| POST | /optimizer/operations/:id/apply | Apply approved plan |
| POST | /optimizer/operations/:id/cancel | Cancel eligible operation |
| POST | /optimizer/operations/:id/rollback | Restore previous configuration |

Plan generation — the plan endpoint is read-only.

Example request:

```json
{
  "profile": "balanced",
  "scope": ["ollama", "model-residency"],
  "dry_run": true
}
```

Example response:

```json
{
  "plan_id": "plan-example",
  "status": "preview",
  "changes": [
    {
      "target": "ollama",
      "setting": "OLLAMA_NUM_PARALLEL",
      "current": "existing-value",
      "proposed": "1",
      "requires_restart": true
    }
  ],
  "risks": [],
  "requires_approval": true
}
```

This is an illustrative response. The actual current value must be discovered, not assumed.

Applying a plan — application must require:
- Authorized user.
- Explicit approval.
- Valid plan ID.
- Unexpired preview.
- Matching current configuration revision.
- Idempotency key.
- Rollback snapshot.

If the configuration changed after preview, reject application and request a fresh plan.

### 8.5 Event API

| Method | Endpoint | Function |
|---|---|---|
| GET | /optimizer/events | SSE optimization events |

Events:
- telemetry.updated
- memory.warning
- memory.recovered
- model.admission.allowed
- model.admission.denied
- model.loading
- model.ready
- model.unloading
- optimization.plan.created
- optimization.started
- optimization.completed
- optimization.failed
- optimization.rollback.completed

Events must not contain API keys, inference prompts or sensitive environment variables.

## 9. Frontend UI/UX specification

### 9.1 Navigation

Add Performance Optimizer as a first-class Control Plane section.

Proposed navigation:
1. Overview
2. Servers
3. Models
4. Performance
5. Agents
6. Activity
7. AI Assistant
8. Settings

Retain the existing Vanilla TypeScript architecture and design tokens.

Do not introduce a large frontend framework solely for this feature.

### 9.2 Performance Overview

The first screen must answer:
- How healthy is the machine?
- How much memory is available?
- Which models are loaded?
- Which services consume the most resources?
- Is inference being limited?
- Are optimization recommendations available?

Summary metrics:
- CPU.
- Physical memory.
- Available memory.
- Swap activity.
- Memory pressure.
- Wired memory.
- Metal configuration.
- Heavy models resident.
- Active inference requests.

Model residency panel — every model card displays:
- Model ID.
- Provider.
- Server endpoint.
- Lifecycle status.
- Actual health.
- Model readiness.
- Loaded/unloaded status.
- RSS and footprint.
- Last inference.
- Pin status.
- Start, unload, inspect and diagnose actions.

### 9.3 Profile selector

Provide:
- Balanced.
- Performance.
- Memory Saver.
- Collective AI.

Balanced is selected by default.

Changing a profile must show a summary of proposed effects.

Example: "Balanced profile selected. No running services or provider settings have been changed."

### 9.4 Recommendation cards

Each recommendation must show:
- Problem.
- Severity.
- Supporting measurements.
- Why it matters.
- Recommended solution.
- Estimated impact, where measurable.
- Whether restart is required.
- Whether user approval is required.

Available actions:
- Review.
- Preview fix.
- Apply approved fix.
- Dismiss.

Never display an Apply button that bypasses the preview and authorization process.

### 9.5 Optimization execution interface

Display a clear timeline:

```
Optimization
    |
    +-- Inspecting runtime
    +-- Evaluating resource capacity
    +-- Preparing approved changes
    +-- Applying configuration
    +-- Restarting authorized service
    +-- Verifying readiness
    +-- Recording results
```

Show actual progress and the operation's current state.

### 9.6 Performance comparison

Provide Before/After comparisons for:
- Available RAM.
- Memory pressure.
- Peak model footprint.
- Swap-in activity.
- TTFT.
- Tokens per second.
- Model loading time.
- Request queue wait time.

Do not claim improvements without measurements.

### 9.7 Interaction requirements
- Keyboard-accessible controls.
- Responsive layout.
- Clear focus rings.
- Reduced-motion support.
- Accessible status labels.
- Copy controls for diagnostic values.
- Non-blocking notifications.
- Persistent activity records.
- Consistent window and dashboard state.

## 10. Optimizer execution safety

The Optimizer follows five stages: **Observe → Recommend → Preview → Apply → Verify**

### Permission model

| Operation | Default permission |
|---|---|
| Read telemetry | Automatic |
| Inspect server health | Automatic |
| Generate recommendation | Automatic |
| Generate dry-run plan | Automatic |
| Change profile preference | User controlled |
| Change server configuration | Explicit approval |
| Restart server | Explicit approval |
| Unload idle managed model | Allowed under configured policy, with no active requests |
| Unload active model | Explicit approval or controlled cancellation |
| Change Metal wired limit | Explicit approval |
| Stop external process | Never |
| Modify unrelated projects | Never |

### Rollback requirements

Every configuration-changing operation must store:
- Original configuration.
- Proposed configuration.
- Configuration hash.
- Manager identity.
- Applied timestamp.
- Operation result.
- Verification result.

Rollback restores only the settings owned by the relevant optimization operation.

Never overwrite unrelated user modifications.

## 11. Rust implementation structure

Recommended logical module organization under `src-tauri/src/`:

```
src-tauri/src/
  model.rs

  optimizer/
    mod.rs
    profile.rs
    settings.rs
    telemetry.rs
    memory_guard.rs
    policy_engine.rs
    recommendations.rs
    optimization_plan.rs
    optimizer_controller.rs

    residency/
      mod.rs
      model_catalogue.rs
      residency_manager.rs
      admission.rs
      eviction.rs

    scheduler/
      mod.rs
      request_queue.rs
      concurrency.rs
      model_switch.rs

    providers/
      mod.rs
      ollama.rs
      llama_cpp.rs

    operations/
      mod.rs
      operation_record.rs
      execution.rs
      rollback.rs
```

Use the existing MVC boundary:
- Model: typed structures, parsing, validation and pure policy decisions.
- Controller: IO, OS telemetry, manager calls, provider requests and APIs.
- View: UI only, consuming backend state and invoking commands.

All UI and API control operations must call the same backend service implementation.

Do not maintain separate logic for dashboard buttons and Tauri buttons.

### Schema rules

Update the central contract in `config/schema.json`.

Mirror relevant validation rules in Rust.

Add tests ensuring schema and Rust validation agree.

Keep configuration and runtime state separate:
- `services.json`: configured server definitions.
- `optimizer.json`: user preferences and profile settings.
- Runtime snapshots: transient process and resource observations.
- Operation records: optimization history.

Do not write live PID or transient loading state into optimizer configuration.

## 12. Testing and verification

### 12.1 Rust unit tests

**Profile tests**
- Balanced defaults parse correctly.
- Invalid resource settings are rejected.
- Missing fields receive documented defaults.
- User preferences survive application restart.
- Schema and Rust validators remain synchronized.

**Memory guard tests**
- Normal memory permits approved model loads.
- Elevated pressure produces warning.
- High pressure blocks new heavy loads.
- Critical pressure blocks new heavy workloads.
- Recovery requires stable measurements.
- High existing swap without active swap thrashing does not independently trigger emergency shutdown.
- Unknown memory estimates fail safely.

**Residency tests**
- Duplicate load requests are deduplicated.
- Only one heavy model loads by default.
- Active models are not evicted.
- Idle models can be unloaded under policy.
- Failed unload does not claim memory was released.
- Provider readiness is required before reporting loaded/ready.

**Scheduler tests**
- Heavy requests obey concurrency limits.
- Queue is bounded.
- Queue overflow returns a controlled error.
- Client disconnect is handled.
- Model switching does not corrupt active operations.
- Cancellation preserves correct lifecycle state.

**Rollback tests**
- Previous configuration is restored.
- Unrelated configuration changes are preserved.
- Hash conflicts prevent blind rollback.
- Repeated rollback is idempotent.

### 12.2 API integration tests

Test:
- Profile GET and PUT.
- Recommendation creation and dismissal.
- Dry-run planning.
- Approval enforcement.
- Stale-plan rejection.
- Operation progress.
- Rollback authorization.
- SSE connection and reconnection.
- Token-mode RBAC.
- Viewer permissions.
- Credential redaction.

### 12.3 Runtime integration tests

Use mocks or isolated test instances.

Never start additional heavy models on the primary 24 GB machine just to test concurrency.

Test:
- Ollama environment parsing.
- Ollama readiness.
- llama.cpp model loading state.
- Provider failure.
- Port conflicts.
- External process ownership.
- Spawn supervision.
- LaunchAgent ownership.
- Model unload verification.

### 12.4 UI tests

Verify:
- Balanced profile selection.
- Configuration preview.
- Apply confirmation.
- Disabled controls with explanations.
- Progress state.
- Failure and retry UI.
- Rollback display.
- Dashboard and desktop synchronization.
- Keyboard navigation.
- Reduced-motion behaviour.

### 12.5 Real-hardware acceptance

Use existing managed model instances and run controlled sequential benchmarks.

Benchmark:
1. Baseline system without a new optimization.
2. Balanced settings.
3. Model switching.
4. Interactive inference.
5. Sustained inference.
6. Recovery after memory pressure.

Compare identical prompts, context sizes and generation lengths.

Do not run simultaneous heavy-model benchmarks that deliberately create unsafe memory pressure.

## 13. Performance benchmark specification

Every model should have a baseline profile.

| Metric | Required |
|---|---|
| Model load duration | Yes |
| TTFT | Yes |
| Prompt tokens/sec | Where available |
| Generation tokens/sec | Yes |
| Peak RSS | Yes |
| Peak footprint | Yes |
| Peak Metal allocation | If available |
| Swap-in rate | Yes |
| Maximum queue wait | Yes |
| Failed requests | Yes |

The Optimizer should identify whether a proposed change improved:
- Responsiveness.
- Throughput.
- Memory efficiency.
- Stability.
- Model switching.

An optimization is not successful simply because it uses less RAM. It must preserve useful inference performance.

## 14. Implementation milestones

| Milestone | Deliverable | Priority |
|---|---|---|
| PERF-01 | Accurate unified resource telemetry | P0 |
| PERF-02 | Balanced profile schema and policy engine | P0 |
| PERF-03 | Memory admission guard | P0 |
| PERF-04 | Model residency manager | P0 |
| PERF-05 | Safe provider configuration preview | P0 |
| PERF-06 | Unified Optimizer API | P1 |
| PERF-07 | Performance dashboard UI | P1 |
| PERF-08 | Inference scheduler integration | P1 |
| PERF-09 | Recommendations and rollback | P1 |
| PERF-10 | Historical benchmarks | P2 |
| PERF-11 | Collective Intelligence integration | P2 |
| PERF-12 | Outcome-driven optimization | P2 |

### Implementation order

- **Phase A — Instrumentation**: Complete PERF-01 first. Do not change provider configurations until the system can reliably attribute memory to actual processes.
- **Phase B — Safety foundation**: Implement PERF-02, PERF-03 and PERF-04. The system must be able to refuse unsafe loads and track model residency accurately.
- **Phase C — Configuration and API**: Implement PERF-05 and PERF-06. Every change must be previewable, authorized and reversible.
- **Phase D — User experience**: Implement PERF-07 and PERF-09. Users must be able to understand what the Optimizer is doing.
- **Phase E — Scheduling**: Implement PERF-08. Integrate resource decisions into the permanent Agent Gateway.
- **Phase F — Intelligent optimization**: Implement PERF-10 through PERF-12. Use actual outcomes to improve scheduling and collaboration.

## 15. Existing project preservation requirements

These constraints are mandatory.
- Keep the application on port 8090.
- Keep the Universal Agent Gateway at 127.0.0.1:8090/v1.
- Keep Bonsai router on its registered endpoint.
- Keep Qwen4 standalone on :8081.
- Keep Bonsai 2B standalone on :8910.
- Retain the Ollama LaunchAgent architecture on :11434.
- Preserve the current Metal limit of 18,944 MB unless explicitly approved otherwise.
- Do not kill external processes.
- Do not modify the Shams AI Rails service on :3001.
- Do not modify the News-Monster application.
- Do not reset databases.
- Do not remove model files or caches automatically.
- Preserve dirty worktrees and user-owned configuration.
- Do not install unnecessary frameworks or dependencies.

## 16. Definition of Done

The Performance Optimizer is accepted only when all of these conditions pass.

**Runtime accuracy**
- One authoritative source for system and process metrics.
- No duplicate PID memory attribution.
- Verified model-loading state.
- Accurate server lifecycle and ownership state.

**Balanced operation**
- One heavy model resident by default.
- Heavy-model admission checks work.
- Duplicate model loads are prevented.
- Model switching is controlled.
- Queue limits are enforced.
- Existing memory protections remain operational.

**Configuration safety**
- Configuration changes are previewable.
- Explicit authorization is required.
- Backups exist before changes.
- Failed operations are visible.
- Rollback is tested.

**User experience**
- Performance overview is understandable.
- Recommendations contain evidence.
- Users can inspect proposed changes.
- Operations provide accurate progress.
- Dashboard and desktop UI remain synchronized.

**Performance evidence**
- Baseline and post-optimization benchmarks exist.
- No unexplained increases in memory pressure.
- No avoidable swap thrashing.
- Inference performance is measured.
- Model switching and readiness are verified.

**Project stability**
- Existing application tests pass.
- No unrelated application is interrupted.
- Documentation is updated.
- Rollback instructions are provided.

## 17. Required engineering completion report

The implementation agent must provide:
1. Repository identity and initial Git state.
2. Root-cause findings from runtime instrumentation.
3. Architecture and files changed.
4. Configuration changes and before/after diffs.
5. New API routes and schemas.
6. UI screens implemented.
7. Rust and API test results.
8. Real hardware benchmark results.
9. Memory and swap comparison.
10. Rollback verification.
11. Remaining limitations.
12. Updated project documentation.

Every item must be marked: **PASS / FAIL / BLOCKED / NOT RUN**

Do not claim successful optimization based on compilation or mocked tests alone.

## Final architectural decision

The Performance Optimizer is a resource-intelligence subsystem of Local Server Management Studio, not an independent server manager.

It observes the authoritative runtime, recommends safe actions, coordinates existing lifecycle managers and verifies actual results.

**Balanced profile principle:**

Use one heavy model efficiently, switch intelligently, preserve memory headroom, keep background infrastructure under control and provide a responsive, stable experience to every connected AI agent.

One machine. One control plane. One intelligent model pool.

## Key implementation decisions (locked before development)

1. **Telemetry first**: do not tune what cannot be measured accurately.
2. **Preview before applying**: profile selection must never silently rewrite provider configurations.
3. **One heavy model by default**: allow exceptions only through measured memory admission.
4. **Reuse existing management infrastructure**: no second service registry or competing process manager.
5. **Verify performance gains**: compare TTFT, tokens/sec, memory pressure, swap activity and model-switch duration.

### Recommended first development milestone

**PERF-01 — Unified Resource Telemetry and Attribution**

Implemented first, before Ollama or llama.cpp settings are changed. (Grounding §0.1: attribution is already built and verified — re-scope PERF-01 to verify + extend per that section.)