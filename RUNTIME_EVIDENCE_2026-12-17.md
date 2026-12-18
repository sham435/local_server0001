# RUNTIME EVIDENCE — 2026-12-17 (Stage A re-probe, post-dec-15)

Probed with live `lsof` / `ps` / `launchctl` / provider health before any Stage G
change. Historical Dec-15 PIDs (4273 / 2512 / 6717) were re-checked and are gone.

## Listener inventory (observation timestamp: 2026-12-17 ~10:2x local)

| Endpoint | Owner PID | PPID | Executable / args (abridged) | Registry match | Verified manager | Notes |
|---|---|---|---|---|---|---|
| :8080 | — | — | none | bonsai-27b-standalone (stopped) | — | endpoint free |
| :8081 | 45250 | 1 | llama.cpp-src build/bin/llama-server -hf unsloth/Qwen4-35B-A3B-GGUF:UD-IQ2_XS --alias qwen4-35b … --port 8081 | qwen4-standalone | app_orphaned → **recovered** (provenance-verified) | was orphaned by an app restart; recovered, no reload |
| :8083 | 68150 | 1 | bonsai227b/bin/mac/llama-server --models-preset config/models.ini --models-max 1 --port 8083 | llama-router | app_orphaned → **recovered** | router mode; model child serves loaded model |
| :8910 | — | — | none | bonsai-2b-standalone (stopped) | — | endpoint free |
| :11434 | 992 | 925 | /Applications/Ollama.app/Contents/Resources/ollama serve | ollama | **external** (Ollama.app GUI serve; com.ollama.ollama job) | KI-016: capped agent `com.sham4.ollama-serve` NOT loaded; GUI injects 65536 ctx |
| :8090 | — (at probe) | — | app backend | local-server | app | **APP PROCESS WAS DEAD at probe time** (see below) |
| :3001 | 1157 | 890 | puma 7.2.1 [shams] | rails-puma (monitor) | external | Shams AI — untouched, read-only verify only |
| :5432 | 908 | 1 | postgresql@18 | postgresql@18 (brew) | homebrew | running |
| :6379 | 894 | 1 | redis-server | redis (brew) | homebrew | running |
| :9000 | — | — | none | minio (brew, stopped) | — | stopped |
| :27017 | 877 | 1 | mongod | mongodb (monitor) | external/monitor | running |

## App-backend outage (found during probe)

- `:8090` refused connections and **no `Local Server Management Studio` process existed**:
  the desktop app had exited/crashed at some point during the session (no crash log in
  ~/Library/Logs; DiagnosticReports not inspected — unresolved question).
- The in-app watchdog self-heal only runs while the app is alive, so a dead app cannot
  heal itself. Relaunching `/Applications/Local Server Management Studio.app` restored
  the API within ~2 s; router + qwen were re-recovered via provenance (same PIDs).
- Verified after relaunch: `/health` ok; router (recovered) + qwen4 (recovered) healthy;
  ollama external (GUI) healthy.

## Historical PID re-check

- 4273 / 2512 / 6717: no longer present (ps confirms). No action taken on any of them.

## Ownership classifications in effect (reconciler, live)

- qwen4-standalone, llama-router: `recovered` (app-launched orphan, provenance-verified,
  now supervised-by-recovery with Stop/Restart enabled).
- ollama: `external` (GUI serve) — monitor-only until the user quits Ollama.app (KI-016).
- postgres/redis/mongo: homebrew / monitor per registry; never signalled by the app.
- Shams :3001: external, monitor-only, untouched.

## Unresolved questions

1. Why did the desktop app exit during the session (crash vs manual quit)? No log left.
2. Ollama capped agent remains displaced by the GUI serve (KI-016) — user action required.
3. Metal wired limit reads 0 until the user re-applies 18944 per boot (KI-002).