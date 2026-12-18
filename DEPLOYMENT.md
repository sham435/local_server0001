# DEPLOYMENT — Local Server Management Studio

## Prerequisites (VERIFIED on this machine)

macOS Apple Silicon (M4 Pro, 24 GiB), Rust 1.95 (`cargo`, `cargo-tauri` 2.12+),
Node 24 + npm/pnpm, Xcode CLT. Disk: ~1.2 GB release target + ~11 GB Bonsai tree
(already in-tree at `bonsai227b/` — move by rename, never copy). Free space at last
check ~48 GiB.

## Build & install

```sh
cd /Users/sham4/local-server
cargo test --manifest-path src-tauri/Cargo.toml     # 8 tests
cargo tauri build --bundles app,dmg                 # .app + .dmg (dmg step needs no mounted copies)
# install (quit any running instance first — a running bundle reports "in use" on replace):
pkill -f 'Local Server Management Studio.app/Contents/MacOS' ; sleep 1
rm -rf "/Applications/Local Server Management Studio.app"
ditto "src-tauri/target/release/bundle/macos/Local Server Management Studio.app" "/Applications/Local Server Management Studio.app"
open "/Applications/Local Server Management Studio.app"     # window shows on launch; tray icon top-right
```

Canonical installed copy is **`/Applications/Local Server Management Studio.app`** — exactly
one. The `bundle/macos/` copy is a build artifact; the `.dmg` is an installer (app +
Applications shortcut). Don't run the app from the mounted dmg or the build folder while
installing/updating — that's what triggers Finder’s “item is in use” (KI-011).

## Runtime configuration

- Wired limit (once per reboot, before heavy models): window **Apply 18944 MB** or
  `sudo sysctl iogpu.wired_limit_mb=18944`.
- Backend API auto-starts on `127.0.0.1:8090` (loopback-dev unless `LOCAL_SERVER_*_TOKEN`
  env vars are set in the launching environment — see `SETUP_AND_CREDENTIALS.md`).
  Dashboard: `http://127.0.0.1:8090/`.
- Router vs standalone: canonical multi-model mode is the router on :8080
  (`--models-max 1`). Standalone services exist for single-model use; do not run
  Bonsai 27B + Qwen4 generation simultaneously on 24 GB.

## Rollback

- App: quit tray instance, restore previous `/Applications` copy or rebuild from git-less
  source tree (`cargo tauri build --bundles app`); bundle id unchanged, so settings persist.
- Bonsai tree: `mv ~/local-server/bonsai227b ~/bonsai227b-shamsai/bonsai227b` (single rename),
  then revert path strings in `config/models.ini`, `config/services.json` (`{home}/…` prefixes),
  `src-tauri/src/lib.rs` binary candidates, and `~/.qoder/settings.json` model ids
  (a `settings.json.bak-*` from 2026-12-15 exists in `~/.qoder/`).
- Qoder settings: restore from the timestamped `~/.qoder/settings.json.bak-*` written before the path update.
- Ollama context cap: `launchctl bootout gui/$UID/com.sham4.ollama-serve`, remove `~/Library/LaunchAgents/com.sham4.ollama-serve.plist`, relaunch Ollama.app (restores its 65536-context default).

## Environments

Dev: `npm run tauri dev` (Vite HMR :1420 + Rust rebuild-on-change). Prod: installed `.app`.
There is no stagingremote — everything is loopback on this Mac. Backups: source tree +
`config/` are the state; tasks are in-memory (R-01 persistence pending). Helper scripts
from the earlier standalone phase remain at `~/.qoder/llama-server-qwen4/` (superseded by the hub UI).

## Free CI and release hosting (GitHub)

**Chosen free host: GitHub Actions + GitHub Releases.** This is a native macOS process
manager, not a deployable web service: its API/dashboard is deliberately loopback-only and
controls processes on this Mac. Vercel/Netlify/Render cannot run that backend, and exposing
`:8090` to the internet would violate the localhost-only security boundary.

- `.github/workflows/ci.yml` — on pushes to `main`, pull requests, or manual dispatch, a
  GitHub-hosted `macos-15` runner installs Node 24 + stable Rust, runs `npm run build` and
  `cargo test --manifest-path src-tauri/Cargo.toml`, builds the `.app` + DMG, and stores the
  DMG as a downloadable **Actions artifact** for 7 days.
- `.github/workflows/release.yml` — pushing a version tag builds and tests the app, stores a
  30-day artifact, and publishes the DMG on **GitHub Releases** using the workflow's
  automatically scoped `GITHUB_TOKEN` (no personal token or secret is committed):

  ```sh
  git tag v0.1.0
  git push origin v0.1.0
  ```

  The tag/release is not created by normal CI; choose and push the version explicitly.

- Cost: standard GitHub-hosted Actions and Releases are free for this **public** repository.
  Private repositories have limited included Actions minutes/storage and macOS minutes count
  at a higher multiplier. No paid deployment host is configured or required.
- The free builds are unsigned/not notarized. macOS Gatekeeper may therefore warn on another
  Mac; Apple Developer signing/notarization is a separate paid distribution option.
- Workflow status is **NOT VERIFIED until GitHub runs it after push**. Local equivalents
  (`tsc`, Vite, `cargo test`, and the macOS `.app` build) are verified in
  `CURRENT_PROJECT_STATE.md`.
