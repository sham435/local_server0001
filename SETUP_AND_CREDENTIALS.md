# SETUP_AND_CREDENTIALS — Local Server Management Studio

> This file contains **no secret values** — only configuration locations and env-var *names*.
> If a value ever appears here, treat it as compromised and rotate it.

## Layout after setup

```
/Users/sham4/local-server/                 ← project (this repo)
├── bonsai227b/                            ← Bonsai models + llama-server binary (nested git repo)
├── config/                                ← schema.json (contract), services.json, repos.json, models.ini
├── src/ + index.html                      ← View (window)
├── src-tauri/                             ← Controller + Model (lib.rs / model.rs), dashboard.html
└── *.md                                   ← this doc set (see PROJECT_CONTEXT_INDEX.md)
/Applications/Local Server Management Studio.app   ← canonical installed copy (only one)
```

## First-time setup

1. Toolchain: Rust 1.95 + `cargo install tauri-cli` (or use `npx tauri`), Node 24, Xcode CLT.
2. Dependencies: `npm install` in the project root. **Known blocker KI-001**: npm registry
   timed out in this session, so `node_modules` is currently a symlink to a sibling project's
   deps (same majors). On a healthy network: remove the symlink, `npm install`, commit the lockfile (T-002).
3. Rust deps resolve from `src-tauri/Cargo.lock` via `cargo test` / `cargo tauri build`.
4. Wired limit (once per reboot): window **Apply 18944 MB** or
   `sudo sysctl iogpu.wired_limit_mb=18944`.
5. Launch: `open "/Applications/Local Server Management Studio.app"` (after `cargo tauri build --bundles app`
   + install steps in `DEPLOYMENT.md`), or dev: `npm run tauri dev`.
6. Verify: window shows :8080 router status + wired limit; `curl -s http://127.0.0.1:8090/health`;
   `curl -s http://127.0.0.1:8080/health` (Bonsai standalone, if running).

## Environment variables (names only)

| Variable | Purpose | Default |
|---|---|---|
| `LLAMA_BIN` | llama-server binary override | `~/local-server/bonsai227b/bin/mac/llama-server` → fallbacks |
| `OLLAMA_BIN` | ollama binary override | `/usr/local/bin/ollama` → Homebrew → PATH |
| `BREW_BIN` | brew binary for the brew tier | `/opt/homebrew/bin/brew` → `/usr/local/bin/brew` |
| `MODELS_INI` | router preset override | `~/local-server/config/models.ini` |
| `SERVICES_JSON` / `REPOS_JSON` | registry overrides | `~/local-server/config/*.json` |
| `LOCAL_SERVER_ADMIN_TOKEN` | backend API admin token | unset ⇒ loopback-dev mode |
| `LOCAL_SERVER_OPERATOR_TOKEN` | backend API operator token | unset |
| `LOCAL_SERVER_VIEWER_TOKEN` | backend API viewer token | unset |
| `OLLAMA_CONTEXT_LENGTH` | Ollama serve context cap (set by the `com.sham4.ollama-serve` LaunchAgent in `~/Library/LaunchAgents/`, not by Ollama.app which force-injects 65536) | `8192` |

Note: `.app` launched from Finder does **not** inherit shell env — set tokens via a wrapper
script/`launchctl setenv` + relaunch if you want RBAC on the installed app, or accept loopback-dev.

## Where credentials actually live (never copy into this repo)

| Credential | Location (user-owned, outside repo) | This app's use |
|---|---|---|
| Qoder cloud API key | `~/.qoder/settings.json` (`providers.*.apiKey`) | **Never read** — hub parser reads `baseUrl`/`model`/`displayName` only |
| OpenCode provider keys | `~/.config/opencode/opencode.json` / env | Never read (same fields-only rule) |
| Shams AI DB/app secrets | Shams repo `.env` (its own setup docs govern) | Never read; app uses Shams by URL only |
| Backend API tokens | `LOCAL_SERVER_*_TOKEN` env at launch | Compared in-memory; never logged/persisted by the app |
| macOS admin (sysctl apply) | system prompt at click time | Via `osascript … with administrator privileges`; never stored |

Handling rules: keep `~/.qoder/settings.json` at mode `600`; backups (`settings.json.bak-*`)
stay in `~/.qoder/` only; rotate any key that was ever shared in chat/screenshots; prefer
env-injected tokens in scripts over files inside the project tree.
