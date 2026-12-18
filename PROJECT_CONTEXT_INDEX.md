# PROJECT_CONTEXT_INDEX — Local Server Management Studio

Authority map for this doc set. If two docs disagree, the authoritative one below wins;
fix the other in the same change (`AGENTS.md` rule 4). Future-session startup order:
`AGENTS.md` → this index → `README.md` → `BLUEPRINT.md` → `CURRENT_PROJECT_STATE.md` → `SESSION.md`.

| Document | Authoritative for | Status |
|---|---|---|
| `AGENTS.md` | How agents must work in this repo: hard rules, layout, change workflow | VERIFIED (current) |
| `README.md` | Product overview, features, run/build commands, agent-hub connection matrix | VERIFIED (current) |
| `BLUEPRINT.md` | Vision, system context diagram, module map, acceptance criteria | VERIFIED |
| `REQUIREMENTS.md` | FR/NFR catalogue with evidence status | VERIFIED |
| `ARCHITECTURE.md` | MVC layers, Controller/Model/View detail, backend API, data-flow guarantees | VERIFIED |
| `DATABASE_SCHEMA.md` | `config/schema.json` contract, services/repos/tasks shapes, external stores | VERIFIED |
| `ROADMAP.md` | Now/Next/Later plan (R-01…R-12) | VERIFIED |
| `assets/icon-src.html`, `assets/tray-src.html` | Vector sources of the app icon (server rack + AI cluster + loopback) and the monochrome tray template; rebuilt via headless Chrome + iconutil (D-054) | BUILD ARTIFACT SOURCE (icon output = src-tauri/icons/) |
| `CONSOLIDATED_NOTES_2026-12-17.md` | User-provided consolidated notes (Parts 1–15) mapped to repo state; source material for T-015/T-014/collective work | SOURCE MATERIAL (repo docs authoritative) |
| `PERFORMANCE_OPTIMIZER_SPEC.md` | Performance Optimizer design (LSMS-PERF-001, Balanced profile), PERF-01…12 milestones, grounding review §0 (what exists vs proposed) | PROPOSED — not implemented |
| `MILESTONES.md` | M1–M10 achievement evidence | VERIFIED |
| `TASKS.md` | Backlog T-001… with priorities + acceptance criteria | VERIFIED |
| `KNOWN_ISSUES.md` | KI-001… open/workaround issues | VERIFIED |
| `DECISIONS.md` | D-001… architecture decisions | VERIFIED |
| `AUDIT_REPORT.md` | 2026-12-15 audit findings A-01… + positive controls | VERIFIED |
| `TESTING.md` | Exact test commands, live API/RBAC matrix, GUI checklist (T-001) | VERIFIED except GUI checklist open |
| `SECURITY.md` | RBAC model, binds, secrets handling, brew/sysctl safety | VERIFIED |
| `DEPLOYMENT.md` | Build/install/rollback, canonical app location, per-reboot sysctl | VERIFIED |
| `SETUP_AND_CREDENTIALS.md` | Setup steps, env-var names, credential locations (no values) | VERIFIED |
| `CURRENT_PROJECT_STATE.md` | Execution snapshot: built/running/open work | VERIFIED (snapshot, refresh per change) |
| `design-system/local-server-management-studio/MASTER.md` (+ `pages/dashboard.md`) | UI design tokens/patterns (ui-ux-pro-max generated, adapted to native macOS) | VERIFIED (applied in styles/dashboard) |
| `SESSION.md` | 2026-12-15 session checkpoint used for the workspace move | HISTORIC snapshot |

Code/config authority (overrides all prose): `config/schema.json` + validators in
`src-tauri/src/model.rs`; runtime behaviour in `src-tauri/src/lib.rs`; registry data in
`config/services.json` / `config/repos.json` / `config/models.ini`. External truths
(live ports, agent configs) are re-verified by probes at runtime — docs never override a live probe.
