use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, State};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub timestamp: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ChatResponse {
    pub id: String,
    pub role: String,
    pub content: String,
    pub streaming: bool,
    pub done: bool,
    pub evidence: Vec<String>,
    pub warnings: Vec<String>,
}

mod model;
mod optimizer;
use optimizer::{
    admission_decision, default_profile_id, eviction_candidates, plan_expiry, profile_for,
    propose_ollama_env, residency_state_for, revision_hash, validate_profile_id,
    AdmissionDecision, OptimizerPlan, OptimizerProfile, OptimizerView, ResidencyEntry,
    ADMISSION_RECOVERY_SECS,
};
use model::{
    build_task_request, can_transition, filter_lazy_mode, load_repos_from, load_services_from,
    parse_opencode_hub,
    aggregate_activity, estimate_model_mb, evaluate_watchdog, heavy_services,
    adoption_state, apply_endpoint_conflicts, brew_service_started, capabilities_for_runtime, cmdline_exe_matches, configured_manager_for, controllable_for, expected_exe_substr,
    legacy_ownership, logical_for_upstream, parse_lstart_epoch,
    parse_utc_offset_secs, provenance_matches, runtime_ownership_for, LaunchProvenance,
    launchagent_plist, logical_model, models_list_array, models_list_id, generate_recommendations,
    LogicalModel, memory_checks, ORCHESTRATOR_MODELS, ownership_for, parse_footprint_mb, RecInputs, Recommendation, ModelRuntime, RuntimeInstance,
    RuntimeSnapshot, OperationRecord,
    LOGICAL_MODELS,
    is_duplicate_task,
    parse_lsof_port_pids, parse_ps_output, parse_qoder_hub, parse_swapusage, parse_vm_swapins,
    parse_vm_swapouts, plan_optimise, snapshot_freshness, snapshot_warnings,
    process_matches,
    pressure_level, prune_alerts, role_allows, role_for_token, scheduler_decision, subtree_usage,
    subst, rank_models_for_task, collective_plan, CollectiveStageReq, BenchmarkRecord, ModelOutcome,
    task_response_text,
    ResourceUsage, SystemResources, WatchdogAlert,
    tokens_from_env, validate_task_submission,
    AgentServer, DebugCheck, DebugReport, HubClient, PortState, RepoDef, RepoInfo, RepoSnapshot,
    ServiceDef,
    ServiceStatus, TaskRecord, AgentProfile,
    Mission, MissionPlan, MissionState, MissionVerification,
};

const HOST: &str = "127.0.0.1";
/// llama.cpp router port (D-037): :8083 so the live Bonsai 27B standalone
/// keeps :8080 (Qoder/Shams continuity — never moved under running clients).
const ROUTER_PORT: u16 = 8083;
const STANDALONE_27B_PORT: u16 = 8080;
const TWIL_PORT: u16 = 8084;
const QWEN_PORT: u16 = 8081;
const BONSAI_2B_PORT: u16 = 8910;
const ROUTER_BASE: &str = "http://127.0.0.1:8083";
const WIRED_TARGET_MB: &str = "18944";

// Controller (MVC): Tauri commands + tray + process/probe control.
// Model: src/model.rs · View: index.html + src/main.ts + src/styles.css
// ---------------------------------------------------------------------------
// Universal service registry (config/services.json)
//
// control = "spawn"   -> this app spawns/kills the child process (AI servers)
// control = "brew"    -> start/stop via `brew services` (PostgreSQL, Redis...)
// control = "monitor" -> probe only; never signalled by this app
// probe   = "tcp"     -> TCP connect succeeds
// probe   = "http:/x" -> any HTTP response from GET /x (127.0.0.1, then [::1])
// ---------------------------------------------------------------------------


fn resolve_services_json() -> PathBuf {
    if let Ok(p) = std::env::var("SERVICES_JSON") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        home().join("local-server/config/services.json"),
        PathBuf::from("config/services.json"),
        PathBuf::from("../config/services.json"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..10 {
            if let Some(d) = &dir {
                candidates.push(d.join("config/services.json"));
                dir = d.parent().map(|p| p.to_path_buf());
            } else {
                break;
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| home().join("local-server/config/services.json"))
}

fn load_services() -> Vec<ServiceDef> {
    // Central schema is strict: an invalid registry fails closed (empty)
    // rather than running a partially-valid configuration.
    match load_services_from(&resolve_services_json()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("local-server: services registry rejected by central schema: {e}");
            vec![]
        }
    }
}


fn bin_supports_lazy(bin: &str) -> bool {
    Command::new(bin)
        .arg("--help")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("--lazy-mode"))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Managed child processes (only processes spawned by this app are ever
// killed; a server already running on a port is reported, never touched).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Inner {
    children: HashMap<String, Child>,
    logs: HashMap<String, VecDeque<String>>,
    tasks: Vec<TaskRecord>,
    api_stop: Option<Arc<AtomicBool>>,
    api_port: Option<u16>,
    watchdog_alerts: Vec<WatchdogAlert>,
    watchdog_last: std::collections::HashMap<String, u64>,
    adopted: Vec<String>,
    operations: Vec<OperationRecord>,
    provenance: Vec<LaunchProvenance>,
    provenance_loaded: bool,
    recovered: HashMap<String, u32>,
    brew_cache: HashMap<String, (u64, bool)>,
    footprint_cache: std::collections::HashMap<u32, (u64, f64)>,
    lifecycle_ops: std::collections::HashMap<String, String>,
    lifecycle_errors: std::collections::HashMap<String, String>,
    /// Latest watchdog-sampled swap rates (pages/sec, D-040 telemetry).
    telemetry_swap_in_per_sec: f64,
    telemetry_swap_out_per_sec: f64,
    /// PERF-02: active optimizer profile id (persisted in config/optimizer.json).
    optimizer_profile: String,
    /// PERF-03 hysteresis clocks: when available RAM dropped below the
    /// profile headroom (and when it recovered above it).
    admission_below_since: Option<u64>,
    admission_recovered_at: Option<u64>,
    /// Latest admission decision (display + recommendations; enforcement
    /// stays in memory_guard_check).
    last_admission: Option<AdmissionDecision>,
    /// PERF-04: provider-verified residency per logical model + pins.
    residency: HashMap<String, ResidencyEntry>,
    pinned: std::collections::HashSet<String>,
    /// Last executed idle eviction (audit display).
    last_eviction: Option<String>,
    /// PERF-05: optimization plans (preview/applied/cancelled/rolled_back).
    plans: Vec<OptimizerPlan>,
    /// PERF-06: bounded event ring (long-polling; true SSE deferred to D-019).
    events: std::collections::VecDeque<serde_json::Value>,
    event_seq: u64,
    /// PERF-06: telemetry ring (3s system samples, ~2h capacity).
    telemetry_history: std::collections::VecDeque<serde_json::Value>,
    telemetry_last_at: u64,
    /// PERF-09: dismissed recommendation ids -> dismissed-at epoch (60 min
    /// expiry; dismissal never changes configuration).
    dismissed_recs: HashMap<String, u64>,
    /// PERF-08 inference scheduler: heavy generations in flight + bounded
    /// FIFO wait queue (structured overload instead of unbounded waiting).
    heavy_active: usize,
    heavy_queue: VecDeque<(u64, String)>,
    heavy_seq: u64,
    /// PERF-10: benchmark history (persisted, bounded 200).
    benchmarks: Vec<BenchmarkRecord>,
    benchmarks_loaded: bool,
    /// PERF-12: inference outcome ring (in-memory, bounded 500).
    outcomes: VecDeque<ModelOutcome>,
    /// M29: durable PEV missions (Application Support/missions.json).
    missions: Vec<Mission>,
    missions_loaded: bool,
    /// Set when the mission store failed to parse: mutations are refused
    /// until the file is repaired (evidence is never clobbered).
    missions_corrupt: Option<String>,
}

struct ServerState(Arc<Mutex<Inner>>);

impl Default for ServerState {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Inner::default())))
    }
}

fn child_alive(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}

fn push_log(state: &ServerState, id: &str, line: String) {
    if let Ok(mut g) = state.0.lock() {
        let q = g.logs.entry(id.to_string()).or_default();
        q.push_back(line);
        while q.len() > 300 {
            q.pop_front();
        }
    }
}

/// Durable per-service log file (same convention as the LaunchAgent
/// adapter): `~/Library/Logs/local-server-<id>.log`.
fn service_log_path(id: &str) -> PathBuf {
    home()
        .join("Library/Logs")
        .join(format!("local-server-{id}.log"))
}

/// Tail of a service's durable log (the same file spawn_logged appends to),
/// newest lines last — used to explain an immediate post-spawn exit.
fn service_log_tail(id: &str, max_lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(service_log_path(id)) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

fn spawn_logged(state: &ServerState, id: &str, mut cmd: Command) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    // Own process group per child: deterministic teardown/recovery by
    // PGID later, and wrappers never share the app's group (D-039).
    cmd.process_group(0);
    cmd.stdin(Stdio::null());
    // KI-029: NEVER pipe a child's stdout/stderr into the app. When the
    // app exits/restarts the pipe read-end closes and the next log write
    // in the child gets SIGPIPE — supervised services died silently on
    // every app update (an actively-used Qwen4 died on a rebuild swap
    // while an idle one survived by luck). Redirecting to a durable
    // append-only file decouples child lifetime from app lifetime AND
    // makes service logs survive restarts. Piped fallback only if the
    // file cannot be opened (then the pump drains to avoid a full buffer).
    let log_path = service_log_path(id);
    let file_mode = {
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok()
    };
    let use_file = file_mode.is_some();
    match file_mode {
        Some(f) => {
            let err = f
                .try_clone()
                .map_err(|e| format!("spawn {id}: log clone: {e}"))?;
            cmd.stdout(Stdio::from(f));
            cmd.stderr(Stdio::from(err));
        }
        None => {
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
    }
    let mut child = cmd.spawn().map_err(|e| format!("spawn {id}: {e}"))?;
    let pid = child.id();
    fn pump<R: std::io::Read + Send + 'static>(r: R, st: ServerState, id: String) {
        std::thread::spawn(move || {
            for line in BufReader::new(r).lines().map_while(Result::ok) {
                push_log(&st, &id, line);
            }
        });
    }
    // Only the (rare) piped fallback needs draining; file mode writes
    // straight to disk.
    if !use_file {
        if let Some(out) = child.stdout.take() {
            pump(out, ServerState(Arc::clone(&state.0)), id.to_string());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, ServerState(Arc::clone(&state.0)), id.to_string());
        }
    }
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    g.children.insert(id.to_string(), child);
    Ok(pid)
}

fn stop_child(state: &ServerState, id: &str) -> Result<(), String> {
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    if let Some(mut child) = g.children.remove(id) {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}

fn stop_all_spawned(state: &ServerState) {
    let ids: Vec<String> = match state.0.lock() {
        Ok(g) => g.children.keys().cloned().collect(),
        Err(_) => return,
    };
    for id in ids {
        let _ = stop_child(state, &id);
    }
}

fn managed_alive(state: &ServerState, id: &str) -> bool {
    let mut g = match state.0.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    let alive = match g.children.get_mut(id) {
        Some(child) => child_alive(child),
        None => false,
    };
    if !alive {
        g.children.remove(id);
    }
    alive
}

fn port_in_use(port: u16) -> bool {
    tcp_probe(port)
}

fn tcp_probe(port: u16) -> bool {
    for raw in [format!("{HOST}:{port}"), format!("[::1]:{port}")] {
        if let Ok(addr) = raw.parse::<SocketAddr>() {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Binary / preset / brew resolution (this Mac has no llama-server on PATH)
// ---------------------------------------------------------------------------

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn resolve_llama_bin() -> String {
    if let Ok(p) = std::env::var("LLAMA_BIN") {
        if !p.is_empty() {
            return p;
        }
    }
    let h = home();
    for p in [
        h.join("local-server/bonsai227b/bin/mac/llama-server"),
        h.join("bonsai227b-shamsai/bonsai227b/bin/mac/llama-server"),
        PathBuf::from("/opt/homebrew/bin/llama-server"),
        h.join(".docker/bin/inference/llama-server"),
    ] {
        if p.is_file() {
            return p.display().to_string();
        }
    }
    "llama-server".to_string()
}

fn resolve_ollama_bin() -> String {
    if let Ok(p) = std::env::var("OLLAMA_BIN") {
        if !p.is_empty() {
            return p;
        }
    }
    for p in ["/usr/local/bin/ollama", "/opt/homebrew/bin/ollama"] {
        if Path::new(p).is_file() {
            return p.to_string();
        }
    }
    "ollama".to_string()
}

fn resolve_brew_bin() -> String {
    if let Ok(p) = std::env::var("BREW_BIN") {
        if !p.is_empty() {
            return p;
        }
    }
    for p in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        if Path::new(p).is_file() {
            return p.to_string();
        }
    }
    "brew".to_string()
}

fn resolve_models_ini() -> PathBuf {
    if let Ok(p) = std::env::var("MODELS_INI") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        home().join("local-server/config/models.ini"),
        PathBuf::from("config/models.ini"),
        PathBuf::from("../config/models.ini"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..10 {
            if let Some(d) = &dir {
                candidates.push(d.join("config/models.ini"));
                dir = d.parent().map(|p| p.to_path_buf());
            } else {
                break;
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| home().join("local-server/config/models.ini"))
}

// ---------------------------------------------------------------------------
// Generic start/stop across the registry
// ---------------------------------------------------------------------------

fn brew_toggle(name: &str, start: bool) -> Result<(), String> {
    let bin = resolve_brew_bin();
    let out = Command::new(&bin)
        .args(["services", if start { "start" } else { "stop" }, name])
        .output()
        .map_err(|e| format!("{bin}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string()
            + &String::from_utf8_lossy(&out.stdout);
        Err(format!("brew services {} {name} failed: {}", if start { "start" } else { "stop" }, msg.chars().take(300).collect::<String>()))
    }
}

fn record_operation(
    state: &ServerState,
    kind: &str,
    service_id: &str,
    detail: &str,
    result: &Result<(), String>,
    started_at: u64,
) {
    let (status, error) = match result {
        Ok(()) => ("completed", String::new()),
        Err(e) => ("failed", e.chars().take(500).collect::<String>()),
    };
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let rec = OperationRecord {
        id: format!("op-{millis}"),
        kind: kind.to_string(),
        service_id: service_id.to_string(),
        detail: detail.to_string(),
        status: status.to_string(),
        started_at,
        finished_at: Some(epoch_secs()),
        error,
    };
    if let Ok(mut g) = state.0.lock() {
        g.operations.push(rec);
        while g.operations.len() > 100 {
            g.operations.remove(0);
        }
    }
}

fn toggle_service_inner(state: &ServerState, id: &str, start: bool) -> Result<(), String> {
    let t0 = epoch_secs();
    let res = toggle_service_inner_raw(state, id, start);
    record_operation(state, if start { "start" } else { "stop" }, id, "", &res, t0);
    res
}

fn toggle_service_inner_raw(state: &ServerState, id: &str, start: bool) -> Result<(), String> {
    let def = load_services()
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("unknown service {id} (check config/services.json)"))?;
    match (def.control.as_str(), start) {
        ("monitor", _) => Err(format!("{} is monitor-only", def.name)),
        ("brew", s) => {
            let name = def.brew_name.clone().unwrap_or_else(|| def.id.clone());
            brew_toggle(&name, s)
        }
        // Ollama lifecycle is owned by its LaunchAgent, never by spawning
        // `ollama serve` ourselves and never via `ollama stop` (model unload).
        (_, true) if id == "ollama" => ollama_launchd_toggle(state, true),
        (_, false) if id == "ollama" => ollama_launchd_toggle(state, false),
        // Recovered orphan (provenance-verified pid from a previous app
        // instance): stop re-verifies provenance, then SIGTERMs that pid.
        (_, false) if recovered_pid(state, id).is_some() => stop_recovered(state, id),
        // Generic LaunchAgent-managed: plist presence is the manager
        // configuration; stop goes through launchd bootout only.
        (_, false)
            if id != "ollama"
                && generic_launchagent_plist_path(id).exists()
                && launchagent_loaded(&launchagent_label(id)) =>
        {
            generic_launchagent_toggle(state, id, false)
        }
        (_, true) if id != "ollama" && generic_launchagent_plist_path(id).exists() => {
            generic_launchagent_toggle(state, id, true)
        }
        ("spawn", false) => {
            lifecycle_set(state, id, "stopping");
            let res = stop_child(state, id);
            lifecycle_clear(state, id);
            match res {
                Ok(()) => {
                    lifecycle_clear_error(state, id);
                    Ok(())
                }
                Err(e) => {
                    lifecycle_record_error(state, id, &e);
                    Err(e)
                }
            }
        }
        ("spawn", true) => {
            if managed_alive(state, id) {
                return Ok(());
            }
            if port_in_use(def.port) {
                return Err(format!(
                    "port {} is already in use by an external server. \
                     local-server will not kill processes it did not start -- stop that server first.",
                    def.port
                ));
            }
            let (program, args) = service_launch_spec(&def)?;
            let mut cmd = Command::new(&program);
            cmd.args(&args);
            lifecycle_set(state, id, "starting");
            let res = spawn_logged(state, id, cmd);
            lifecycle_clear(state, id);
            let pid = match res {
                Ok(p) => p,
                Err(e) => {
                    lifecycle_record_error(state, id, &e);
                    return Err(e);
                }
            };
            lifecycle_clear_error(state, id);
            push_log(state, id, format!("started pid={pid} program={program} args={}", args.join(" ")));
            record_provenance(state, id, pid);
            // Liveness confirmation: a child that dies immediately after spawn
            // (e.g. a model larger than the free RAM) must surface as an error
            // carrying the child's own log tail — never as a silent no-op that
            // leaves the UI showing "stopped" with no explanation.
            std::thread::sleep(Duration::from_millis(1500));
            if !managed_alive(state, id) {
                let tail = service_log_tail(id, 8);
                lifecycle_record_error(state, id, &format!("pid {pid} exited immediately after spawn"));
                return Err(format!(
                    "pid {pid} exited immediately after spawn — last log: {}",
                    if tail.trim().is_empty() {
                        "(no log output)".to_string()
                    } else {
                        tail
                    }
                ));
            }
            Ok(())
        }
        (other, _) => Err(format!("invalid control '{other}' for service {id}")),
    }
}

#[tauri::command]
fn toggle_service(state: State<ServerState>, id: String, start: bool) -> Result<(), String> {
    toggle_service_inner(&state, &id, start)
}

#[tauri::command]
fn toggle_router(state: State<ServerState>, start: bool) -> Result<(), String> {
    toggle_service_inner(&state, "llama-router", start)
}

#[tauri::command]
fn toggle_ollama(state: State<ServerState>, start: bool) -> Result<(), String> {
    toggle_service_inner(&state, "ollama", start)
}

// ---------------------------------------------------------------------------
// Native macOS menu bar (macos-design-guidelines §1 CRITICAL: every Mac app
// needs App/File/Edit/View/Window/Help with keyboard shortcuts). Custom
// items bridge into the webview via window.__lsmsMenu; predefined items
// (Quit, Hide, Copy, Minimize…) are handled by the OS. Building the menu
// must never break app startup, so callers log-and-continue on error.
// ---------------------------------------------------------------------------
fn install_native_menu(app: &tauri::App) -> tauri::Result<()> {
    let m = app.handle().clone();
    let app_menu = Submenu::with_items(
        &m,
        "Local Server",
        true,
        &[
            &PredefinedMenuItem::about(
                &m,
                Some("About Local Server Management Studio"),
                None,
            )?,
            &PredefinedMenuItem::separator(&m)?,
            &MenuItemBuilder::with_id("nav:settings", "Settings…")
                .accelerator("CmdOrControl+Comma")
                .build(&m)?,
            &PredefinedMenuItem::separator(&m)?,
            &PredefinedMenuItem::hide(&m, None)?,
            &PredefinedMenuItem::hide_others(&m, None)?,
            &PredefinedMenuItem::show_all(&m, None)?,
            &PredefinedMenuItem::separator(&m)?,
            &PredefinedMenuItem::quit(&m, None)?,
        ],
    )?;
    let file_menu =
        Submenu::with_items(&m, "File", true, &[&PredefinedMenuItem::close_window(&m, None)?])?;
    let edit_menu = Submenu::with_items(
        &m,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(&m, None)?,
            &PredefinedMenuItem::redo(&m, None)?,
            &PredefinedMenuItem::separator(&m)?,
            &PredefinedMenuItem::cut(&m, None)?,
            &PredefinedMenuItem::copy(&m, None)?,
            &PredefinedMenuItem::paste(&m, None)?,
            &PredefinedMenuItem::select_all(&m, None)?,
        ],
    )?;
    let view_menu = Submenu::with_items(
        &m,
        "View",
        true,
        &[
            &MenuItemBuilder::with_id("refresh", "Refresh Runtime Snapshot")
                .accelerator("CmdOrControl+R")
                .build(&m)?,
            &MenuItemBuilder::with_id("palette", "Command Palette…")
                .accelerator("CmdOrControl+K")
                .build(&m)?,
            &PredefinedMenuItem::separator(&m)?,
            &MenuItemBuilder::with_id("nav:overview", "Overview")
                .accelerator("CmdOrControl+1")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:servers", "Servers")
                .accelerator("CmdOrControl+2")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:models", "Models")
                .accelerator("CmdOrControl+3")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:performance", "Performance")
                .accelerator("CmdOrControl+4")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:agents", "Agents")
                .accelerator("CmdOrControl+5")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:activity", "Activity")
                .accelerator("CmdOrControl+6")
                .build(&m)?,
            &MenuItemBuilder::with_id("nav:assistant", "AI Assistant")
                .accelerator("CmdOrControl+7")
                .build(&m)?,
            &PredefinedMenuItem::separator(&m)?,
            &Submenu::with_items(
                &m,
                "Appearance",
                true,
                &[
                    &MenuItemBuilder::with_id("appearance:system", "System").build(&m)?,
                    &MenuItemBuilder::with_id("appearance:dark", "Dark").build(&m)?,
                    &MenuItemBuilder::with_id("appearance:light", "Light").build(&m)?,
                ],
            )?,
        ],
    )?;
    let window_menu = Submenu::with_items(
        &m,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(&m, None)?,
            &PredefinedMenuItem::zoom(&m, None)?,
            &PredefinedMenuItem::fullscreen(&m, None)?,
            &PredefinedMenuItem::separator(&m)?,
            &PredefinedMenuItem::close_window(&m, None)?,
        ],
    )?;
    let help_menu = Submenu::with_items(
        &m,
        "Help",
        true,
        &[
            &MenuItemBuilder::with_id("open_dashboard", "Open Dashboard (127.0.0.1:8090)")
                .build(&m)?,
            &MenuItemBuilder::with_id("open_docs", "Open Project Documentation").build(&m)?,
        ],
    )?;
    let menu = Menu::with_items(
        &m,
        &[&app_menu, &file_menu, &edit_menu, &view_menu, &window_menu, &help_menu],
    )?;
    m.set_menu(menu)?;
    m.on_menu_event(|app, event| {
        let id = event.id().as_ref().to_string();
        let js = if id == "open_dashboard" {
            let _ = std::process::Command::new("open").arg("http://127.0.0.1:8090/").spawn();
            None
        } else if id == "open_docs" {
            let _ = std::process::Command::new("open")
                .arg(home().join("local-server/PROJECT_CONTEXT_INDEX.md"))
                .spawn();
            None
        } else if let Some(screen) = id.strip_prefix("nav:") {
            Some(format!("window.__lsmsMenu && __lsmsMenu('navigate:{screen}')"))
        } else if let Some(mode) = id.strip_prefix("appearance:") {
            Some(format!("window.__lsmsMenu && __lsmsMenu('appearance:{mode}')"))
        } else if id == "refresh" || id == "palette" {
            Some(format!("window.__lsmsMenu && __lsmsMenu('{id}')"))
        } else {
            None
        };
        if let Some(js) = js {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.eval(&js);
            }
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Managed agent servers: lifecycle-verified snapshots + stop/restart.
// Control only processes this app spawned (spawn tier) or the Ollama
// LaunchAgent — never an arbitrary occupant of a port.
// ---------------------------------------------------------------------------

fn lifecycle_set(state: &ServerState, id: &str, status: &str) {
    if let Ok(mut g) = state.0.lock() {
        g.lifecycle_ops.insert(id.to_string(), status.to_string());
    }
}

fn lifecycle_clear(state: &ServerState, id: &str) {
    if let Ok(mut g) = state.0.lock() {
        g.lifecycle_ops.remove(id);
    }
}

fn lifecycle_record_error(state: &ServerState, id: &str, msg: &str) {
    if let Ok(mut g) = state.0.lock() {
        g.lifecycle_errors
            .insert(id.to_string(), msg.chars().take(500).collect());
    }
}

fn lifecycle_clear_error(state: &ServerState, id: &str) {
    if let Ok(mut g) = state.0.lock() {
        g.lifecycle_errors.remove(id);
    }
}

/// PERF-09: gather observed facts into the pure recommendation rules.
/// One call per refresh; no second inventory, no state mutation.
fn gather_recommendations(state: &ServerState, snap: &RuntimeSnapshot) -> Vec<Recommendation> {
    let now = epoch_secs();
    // Prune stale dismissals (60 min).
    let dismissed: Vec<String> = match state.0.lock() {
        Ok(mut g) => {
            g.dismissed_recs.retain(|_, at| now.saturating_sub(*at) < 3600);
            g.dismissed_recs.keys().cloned().collect()
        }
        Err(_) => vec![],
    };
    let ollama_inst = snap
        .instances
        .iter()
        .find(|i| i.service_id == "ollama" && i.lifecycle == "running");
    let disk_free_mb: u64 = run_capture("df", &["-k", "/System/Volumes/Data"])
        .lines()
        .nth(1)
        .and_then(|l| l.split_whitespace().nth(3))
        .and_then(|v| v.parse::<u64>().ok())
        .map(|kb| kb / 1024)
        .unwrap_or(0);
    let input = RecInputs {
        system: &snap.system,
        admission_action: snap.optimizer.admission.action,
        admission_reason: &snap.optimizer.admission.reason,
        ollama_ownership: ollama_inst.map(|i| i.ownership.as_str()).unwrap_or("none"),
        ollama_running: ollama_inst.is_some(),
        heavy_count: heavy_services(&snap.resources).len(),
        disk_free_mb,
        dismissed: &dismissed,
    };
    generate_recommendations(&input)
}

fn ollama_plist_path() -> PathBuf {
    home().join("Library/LaunchAgents/com.sham4.ollama-serve.plist")
}

fn backups_dir() -> PathBuf {
    home().join("Library/Application Support/local-server/backups")
}

/// PERF-06 event ring: bounded, id-ordered, consumed by the long-polling
/// events endpoint. Kinds: memory.allow/warn/deny, model.<state>,
/// model.evicted, optimization.plan.created/applied/cancelled/
/// rolled_back/failed. Never carries secrets or inference payloads.
fn add_event(state: &ServerState, kind: &str, data: serde_json::Value) {
    if let Ok(mut g) = state.0.lock() {
        g.event_seq += 1;
        let rec = serde_json::json!({
            "id": g.event_seq,
            "at": epoch_secs(),
            "kind": kind,
            "data": data,
        });
        g.events.push_back(rec);
        while g.events.len() > 500 {
            g.events.pop_front();
        }
    }
}

/// PERF-05: discover current LaunchAgent env (never assume — spec §8.4).
fn plist_env_map(path: &Path) -> Option<std::collections::BTreeMap<String, String>> {
    let out = Command::new("plutil")
        .args(["-convert", "json", "-o", "-", &path.display().to_string()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut m = std::collections::BTreeMap::new();
    if let Some(env) = v.get("EnvironmentVariables").and_then(|e| e.as_object()) {
        for (k, val) in env {
            m.insert(k.clone(), val.as_str().unwrap_or("").to_string());
        }
    }
    Some(m)
}

fn plist_text(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// PERF-05: merge env keys into the plist, preserving every other key
/// (Label, ProgramArguments, RunAtLoad, KeepAlive, log paths) via a
/// plutil JSON round-trip.
fn write_plist_env(path: &Path, merges: &[(String, String)]) -> Result<(), String> {
    let json_out = Command::new("plutil")
        .args([
            "-convert", "json", "-o", "-",
            &path.display().to_string(),
        ])
        .output()
        .map_err(|e| format!("plutil read failed: {e}"))?;
    if !json_out.status.success() {
        return Err(format!(
            "plutil read failed: {}",
            String::from_utf8_lossy(&json_out.stderr).trim()
        ));
    }
    let mut v: serde_json::Value = serde_json::from_slice(&json_out.stdout)
        .map_err(|e| format!("plist JSON parse: {e}"))?;
    let env = v
        .as_object_mut()
        .ok_or("plist root is not an object")?
        .entry("EnvironmentVariables")
        .or_insert_with(|| serde_json::json!({}));
    let env_obj = env
        .as_object_mut()
        .ok_or("EnvironmentVariables is not an object")?;
    for (k, val) in merges {
        env_obj.insert(k.clone(), serde_json::json!(val));
    }
    let json_text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    let tmp = std::env::temp_dir().join(format!("lsms-plist-{}.json", epoch_secs()));
    std::fs::write(&tmp, &json_text).map_err(|e| format!("temp write: {e}"))?;
    let out = Command::new("plutil")
        .args(["-convert", "xml1", "-o", &path.display().to_string(), &tmp.display().to_string()])
        .output()
        .map_err(|e| format!("plutil write failed: {e}"))?;
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        return Err(format!(
            "plutil write failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// PERF-06 slim telemetry sample (2 cheap spawns: vm_stat + swapusage;
/// memsize/pagesize are constants per boot). 3s cadence per spec §4.3.
fn sample_telemetry(state: &ServerState, page_size: u64) {
    let vm = run_capture("vm_stat", &[]);
    let (mut used_pages, mut avail_pages, mut compressed_pages) = (0u64, 0u64, 0u64);
    for line in vm.lines() {
        let key = line.split(':').next().unwrap_or("").trim();
        let n = line
            .split(':')
            .nth(1)
            .and_then(|v| v.trim().trim_end_matches('.').parse::<u64>().ok());
        let Some(n) = n else { continue };
        match key {
            "Pages active" | "Pages wired down" => used_pages += n,
            "Pages occupied by compressor" => {
                used_pages += n;
                compressed_pages = n;
            }
            "Pages free" | "Pages inactive" | "Pages speculative" | "Pages purgeable" => {
                avail_pages += n
            }
            _ => {}
        }
    }
    let free_mb = avail_pages * page_size / 1048576;
    let (_, swap_used) = parse_swapusage(&run_capture("sysctl", &["vm.swapusage"]));
    let (rin, rout) = state
        .0
        .lock()
        .map(|g| (g.telemetry_swap_in_per_sec, g.telemetry_swap_out_per_sec))
        .unwrap_or((0.0, 0.0));
    let now = epoch_secs();
    let rec = serde_json::json!({
        "at": now,
        "free_mb": free_mb,
        "used_mb": used_pages * page_size / 1048576,
        "compressed_mb": compressed_pages * page_size / 1048576,
        "swap_used_mb": swap_used.round() as u64,
        "pressure": pressure_level(free_mb),
        "swap_in_per_sec": rin,
        "swap_out_per_sec": rout,
    });
    if let Ok(mut g) = state.0.lock() {
        g.telemetry_history.push_back(rec);
        while g.telemetry_history.len() > 2400 {
            g.telemetry_history.pop_front();
        }
        g.telemetry_last_at = now;
    }
}

fn telemetry_loop(state: ServerState) {
    let page_size: u64 = run_capture("sysctl", &["-n", "hw.pagesize"])
        .trim()
        .parse()
        .unwrap_or(16384);
    loop {
        std::thread::sleep(Duration::from_secs(3));
        sample_telemetry(&state, page_size);
    }
}

/// PERF-05: generate a dry-run plan (read-only; spec §8.4). Current
/// values are DISCOVERED from the plist, never assumed. Scope "ollama"
/// proposes the LaunchAgent env diff; other scopes propose nothing by
/// design (existing launch args are retained unless benchmark-backed —
/// spec §6.2).
fn gen_plan_inner(state: &ServerState, profile_id: &str, scope: &[String]) -> Result<OptimizerPlan, String> {
    let profile = profile_for(profile_id).ok_or_else(|| format!("unknown profile '{profile_id}'"))?;
    let now = epoch_secs();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut plan = OptimizerPlan {
        id: format!("plan-{millis}"),
        created_at: now,
        expires_at: plan_expiry(now),
        profile_id: profile.id.to_string(),
        scope: scope.to_vec(),
        changes: Vec::new(),
        risks: Vec::new(),
        revision: String::new(),
        status: "preview".to_string(),
        backup_path: String::new(),
        backup_hash: String::new(),
        applied_at: None,
        applied_hash: String::new(),
        verify: String::new(),
    };
    if scope.iter().any(|s| s == "ollama") {
        let path = ollama_plist_path();
        if !path.exists() {
            return Err(format!("404: ollama LaunchAgent plist not found at {}", path.display()));
        }
        let current = plist_env_map(&path).ok_or("cannot read plist environment (plutil failed)")?;
        plan.changes = propose_ollama_env(&current, profile);
        plan.revision = revision_hash(&plist_text(&path).unwrap_or_default());
        plan.risks = vec![
            "LaunchAgent restart briefly interrupts Ollama serving; connected clients reconnect automatically".to_string(),
            "OLLAMA_KEEP_ALIVE changes how long idle runners stay loaded (memory vs reload latency)".to_string(),
        ];
        if plan.changes.is_empty() {
            plan.risks.push("environment already converged with the profile — apply is a no-op".to_string());
        }
    } else {
        plan.risks.push(
            "no provider configuration changes are proposed for this scope under the current profile (existing launch arguments are retained per spec §6.2 unless a benchmark-backed recommendation is approved)".to_string(),
        );
    }
    if let Ok(mut g) = state.0.lock() {
        g.plans.push(plan.clone());
        while g.plans.len() > 20 {
            g.plans.remove(0);
        }
    }
    add_event(state, "optimization.plan.created", serde_json::json!({
        "plan_id": plan.id, "profile": plan.profile_id, "scope": plan.scope,
        "changes": plan.changes.len(),
    }));
    Ok(plan)
}

fn find_plan_mut(state: &ServerState, id: &str, f: impl FnOnce(&mut OptimizerPlan) -> Result<(), String>) -> Result<OptimizerPlan, String> {
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    let plan = g
        .plans
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| format!("404: unknown plan '{id}'"))?;
    f(plan)?;
    Ok(plan.clone())
}

/// PERF-05 apply: approval-gated, revision-checked, backup-first, with a
/// controlled LaunchAgent restart and provider verification. A failed
/// apply restores the backup automatically. Idempotent on re-apply.
fn apply_plan_inner(state: &ServerState, id: &str, approve: bool) -> Result<serde_json::Value, String> {
    let now = epoch_secs();
    // Pre-checks under one lock.
    let (changes, revision) = {
        let g = state.0.lock().map_err(|e| e.to_string())?;
        let p = g.plans.iter().find(|p| p.id == id).ok_or_else(|| format!("404: unknown plan '{id}'"))?;
        if p.status == "applied" {
            return Ok(serde_json::json!({
                "plan_id": p.id, "status": "applied",
                "note": "already applied (idempotent)", "verify": p.verify,
            }));
        }
        if p.status == "rolled_back" {
            return Err("409: plan was rolled back — generate a fresh plan".to_string());
        }
        if p.status != "preview" {
            return Err(format!("409: plan status is '{}', apply requires 'preview'", p.status));
        }
        if now >= p.expires_at {
            return Err("409: plan expired (10-minute preview window) — generate a fresh plan".to_string());
        }
        (p.changes.clone(), p.revision.clone())
    };
    if !approve {
        return Err("400: explicit approval required (apply body must set \"approve\": true)".to_string());
    }
    let path = ollama_plist_path();
    let current_text = plist_text(&path).ok_or("404: ollama plist unreadable")?;
    if revision_hash(&current_text) != revision {
        return Err("409: configuration changed since preview (stale plan) — generate a fresh plan".to_string());
    }
    // Backup before any change (spec §10).
    let _ = std::fs::create_dir_all(backups_dir());
    let backup_path = backups_dir().join(format!("com.sham4.ollama-serve-{}.plist", now));
    std::fs::copy(&path, &backup_path).map_err(|e| format!("backup failed: {e}"))?;
    let backup_hash = revision_hash(&current_text);
    let was_running = tcp_probe(11434);
    let t0 = epoch_secs();
    // Write the merged env.
    let merges: Vec<(String, String)> = changes.iter().map(|c| (c.setting.clone(), c.proposed.clone())).collect();
    let write_res = write_plist_env(&path, &merges);
    let result: Result<String, String> = match write_res {
        Err(e) => Err(format!("plist write failed: {e}")),
        Ok(()) => {
            if was_running {
                // Controlled restart through the existing LaunchAgent engine.
                match ollama_agent_stop().and_then(|_| ollama_agent_start()) {
                    Ok(()) => {
                        // Verify effective env in the NEW serve process.
                        let spid = port_listener_pid(11434);
                        let env_ok = match spid {
                            Some(pid) => {
                                let env = run_capture("ps", &["eww", &pid.to_string()]);
                                changes.iter().all(|c| env.contains(&format!("{}={}", c.setting, c.proposed)))
                            }
                            None => false,
                        };
                        if env_ok {
                            Ok(format!(
                                "restarted + verified: {} env keys effective in serve pid {:?}",
                                changes.len(), spid
                            ))
                        } else {
                            Err("restart ok but effective env verification failed".to_string())
                        }
                    }
                    Err(e) => Err(format!("controlled restart failed: {e}")),
                }
            } else {
                Ok("plist updated; ollama was not running — changes take effect at next Start".to_string())
            }
        }
    };
    let applied_hash = revision_hash(&plist_text(&path).unwrap_or_default());
    match result {
        Ok(verify) => {
            find_plan_mut(state, id, |p| {
                p.status = "applied".to_string();
                p.applied_at = Some(epoch_secs());
                p.backup_path = backup_path.display().to_string();
                p.backup_hash = backup_hash.clone();
                p.applied_hash = applied_hash.clone();
                p.verify = verify.clone();
                Ok(())
            })?;
            record_operation(state, "optimizer_apply", "ollama", id, &Ok(()), t0);
            add_event(state, "optimization.applied", serde_json::json!({
                "plan_id": id, "changes": changes.len(), "verify": verify,
            }));
            Ok(serde_json::json!({ "plan_id": id, "status": "applied", "verify": verify, "backup": backup_path.display().to_string() }))
        }
        Err(e) => {
            // Auto-restore the backup (spec §10: failures are visible and reversible).
            let _ = std::fs::copy(&backup_path, &path);
            if was_running {
                let _ = ollama_agent_stop().and_then(|_| ollama_agent_start());
            }
            find_plan_mut(state, id, |p| {
                p.status = "failed".to_string();
                p.verify = e.clone();
                Ok(())
            })?;
            record_operation(state, "optimizer_apply", "ollama", id, &Err(e.clone()), t0);
            add_event(state, "optimization.failed", serde_json::json!({ "plan_id": id, "error": e }));
            Err(format!("500: {e} (backup restored)"))
        }
    }
}

/// PERF-05 rollback: restores ONLY the settings owned by this operation,
/// guarded by the applied-hash (a later external edit refuses blind
/// rollback). Idempotent on re-rollback.
fn rollback_plan_inner(state: &ServerState, id: &str) -> Result<serde_json::Value, String> {
    let (status, backup_path, applied_hash) = {
        let g = state.0.lock().map_err(|e| e.to_string())?;
        let p = g.plans.iter().find(|p| p.id == id).ok_or_else(|| format!("404: unknown plan '{id}'"))?;
        (p.status.clone(), p.backup_path.clone(), p.applied_hash.clone())
    };
    if status == "rolled_back" {
        return Ok(serde_json::json!({ "plan_id": id, "status": "rolled_back", "note": "already rolled back (idempotent)" }));
    }
    if status != "applied" {
        return Err(format!("409: plan status is '{status}', rollback requires 'applied'"));
    }
    let path = ollama_plist_path();
    let current_text = plist_text(&path).ok_or("404: ollama plist unreadable")?;
    if !applied_hash.is_empty() && revision_hash(&current_text) != applied_hash {
        return Err("409: configuration changed since apply (hash conflict) — refusing blind rollback; review the plist manually".to_string());
    }
    let backup = PathBuf::from(&backup_path);
    if !backup.exists() {
        return Err("500: backup file missing — cannot roll back safely".to_string());
    }
    let was_running = tcp_probe(11434);
    let t0 = epoch_secs();
    std::fs::copy(&backup, &path).map_err(|e| format!("500: restore failed: {e}"))?;
    let mut verify = String::from("plist restored from backup");
    if was_running {
        match ollama_agent_stop().and_then(|_| ollama_agent_start()) {
            Ok(()) => verify.push_str(" + agent restarted healthy"),
            Err(e) => verify.push_str(&format!(" + restart failed: {e}")),
        }
    }
    find_plan_mut(state, id, |p| {
        p.status = "rolled_back".to_string();
        p.verify = verify.clone();
        Ok(())
    })?;
    record_operation(state, "optimizer_rollback", "ollama", id, &Ok(()), t0);
    add_event(state, "optimization.rollback.completed", serde_json::json!({ "plan_id": id, "verify": verify }));
    Ok(serde_json::json!({ "plan_id": id, "status": "rolled_back", "verify": verify }))
}

fn cancel_plan_inner(state: &ServerState, id: &str) -> Result<serde_json::Value, String> {
    let status = {
        let g = state.0.lock().map_err(|e| e.to_string())?;
        let p = g.plans.iter().find(|p| p.id == id).ok_or_else(|| format!("404: unknown plan '{id}'"))?;
        p.status.clone()
    };
    if status == "cancelled" {
        return Ok(serde_json::json!({ "plan_id": id, "status": "cancelled", "note": "already cancelled" }));
    }
    if status != "preview" {
        return Err(format!("409: plan status is '{status}', cancel requires 'preview' (use rollback for applied plans)"));
    }
    find_plan_mut(state, id, |p| {
        p.status = "cancelled".to_string();
        Ok(())
    })?;
    add_event(state, "optimization.cancelled", serde_json::json!({ "plan_id": id }));
    Ok(serde_json::json!({ "plan_id": id, "status": "cancelled" }))
}

fn ollama_agent_loaded() -> bool {
    run_capture("launchctl", &["list"])
        .lines()
        .any(|l| l.contains("com.sham4.ollama-serve"))
}

/// PID launchd reports for our Ollama agent label (None = not loaded or
/// loaded-but-exited). Managed is only true when this pid IS the :11434
/// listener — an Ollama.app GUI serve displacing the agent must never
/// read as managed (its Stop would bootout a dead label and "succeed"
/// while the GUI serve keeps answering).
fn ollama_agent_pid() -> Option<u32> {
    launchagent_label_pid("com.sham4.ollama-serve")
}

fn port_listener_pid(port: u16) -> Option<u32> {
    parse_lsof_port_pids(&run_capture("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"]))
        .get(&port)
        .copied()
}

fn ollama_agent_stop() -> Result<(), String> {
    let mut bootout_err = String::new();
    if ollama_agent_loaded() {
        let uid = run_capture("id", &["-u"]).trim().to_string();
        let out = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/com.sham4.ollama-serve")])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            bootout_err = format!(
                " (launchctl bootout said: {})",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
    }
    for _ in 0..20 {
        if !tcp_probe(11434) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    match port_listener_pid(11434) {
        Some(pid) => Err(format!(
            "ollama serve is still running (pid {pid}) after stopping the com.sham4.ollama-serve agent{bootout_err} — that pid is not owned by the agent (Ollama.app GUI serve?). Quit Ollama.app manually; this app will not kill it."
        )),
        None => Err(format!(
            "ollama serve did not stop within 5s of launchd bootout{bootout_err}"
        )),
    }
}

fn ollama_agent_start() -> Result<(), String> {
    // Never claim (or fight) a foreign serve: if something else holds
    // :11434, say so plainly instead of bootstrapping a doomed agent.
    if let Some(pid) = port_listener_pid(11434) {
        if ollama_agent_pid() != Some(pid) {
            return Err(format!(
                "port 11434 is held by pid {pid}, which is not the com.sham4.ollama-serve agent (Ollama.app GUI serve?) — quit Ollama.app manually, then press Start. This app will not kill it."
            ));
        }
    } else if ollama_agent_loaded() {
        // Stale label whose serve already exited (e.g. displaced earlier):
        // bootout so the bootstrap below is a fresh start, not a no-op.
        let uid = run_capture("id", &["-u"]).trim().to_string();
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/com.sham4.ollama-serve")])
            .output();
        wait_launchagent_unloaded("com.sham4.ollama-serve");
    }
    if !ollama_agent_loaded() {
        let uid = run_capture("id", &["-u"]).trim().to_string();
        let plist = home().join("Library/LaunchAgents/com.sham4.ollama-serve.plist");
        let out = Command::new("launchctl")
            .args(["bootstrap", &format!("gui/{uid}"), &plist.display().to_string()])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "launchctl bootstrap ollama agent failed (plist {}): {}",
                plist.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    for _ in 0..60 {
        if sync_http_ok(11434, "/api/tags") {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("ollama did not become healthy within 15s after launchd bootstrap".to_string())
}

fn ollama_launchd_toggle(state: &ServerState, start: bool) -> Result<(), String> {
    lifecycle_set(state, "ollama", if start { "starting" } else { "stopping" });
    let res = if start { ollama_agent_start() } else { ollama_agent_stop() };
    lifecycle_clear(state, "ollama");
    match res {
        Ok(()) => {
            lifecycle_clear_error(state, "ollama");
            Ok(())
        }
        Err(e) => {
            lifecycle_record_error(state, "ollama", &e);
            Err(e)
        }
    }
}

/// Resolve a service's launch spec (program + substituted args) exactly as
/// the Spawn manager runs it — shared by Spawn and the generic LaunchAgent
/// adapter so both managers launch identical commands.
fn service_launch_spec(def: &ServiceDef) -> Result<(String, Vec<String>), String> {
    let llama = resolve_llama_bin();
    let ollama = resolve_ollama_bin();
    let preset = resolve_models_ini();
    let h = home();
    let program = subst(&def.program.clone().unwrap_or_default(), &llama, &ollama, &preset, &h);
    if program.is_empty() {
        return Err(format!("service {} has no program in services.json", def.id));
    }
    let mut args: Vec<String> = def
        .args
        .iter()
        .map(|a| subst(a, &llama, &ollama, &preset, &h))
        .collect();
    if program == llama {
        args = filter_lazy_mode(&args, bin_supports_lazy(&program));
    }
    Ok((program, args))
}

// Generic LaunchAgent lifecycle adapter (D-026/D-036): a dedicated
// `com.sham4.local-server.<id>` agent mirroring the Spawn spec. Its plist
// existing on disk IS the manager configuration (like Ollama's); the app
// only bootstrap/bootouts the label, never signals the process directly.
fn launchagent_label(id: &str) -> String {
    format!("com.sham4.local-server.{id}")
}

fn generic_launchagent_plist_path(id: &str) -> PathBuf {
    home()
        .join("Library/LaunchAgents")
        .join(format!("{}.plist", launchagent_label(id)))
}

fn launchagent_loaded(label: &str) -> bool {
    run_capture("launchctl", &["list"])
        .lines()
        .any(|l| l.contains(label))
}

/// True when this service is genuinely managed by its dedicated LaunchAgent:
/// plist configured, label loaded, and identity confirmed in the snapshot.
/// (Ollama keeps its own `com.sham4.ollama-serve` path and is excluded.)
/// PID launchd reports for a label (None = unloaded or exited).
fn launchagent_label_pid(label: &str) -> Option<u32> {
    run_capture("launchctl", &["list"]).lines().find_map(|l| {
        let mut parts = l.split_whitespace();
        let pid_s = parts.next()?;
        let _status = parts.next()?;
        let found = parts.next()?;
        if found == label {
            pid_s.parse::<u32>().ok()
        } else {
            None
        }
    })
}

/// Verified generic-LaunchAgent control: plist configured AND the
/// label's pid IS the confirmed listener pid (D-038).
fn generic_launchagent_managed(id: &str, confirmed_pid: Option<u32>) -> bool {
    id != "ollama"
        && confirmed_pid.is_some()
        && generic_launchagent_plist_path(id).exists()
        && launchagent_label_pid(&launchagent_label(id)) == confirmed_pid
}

/// Verified Homebrew control: `brew services list` reports the service
/// started (cached 30s — brew is slow and reconcile runs on a poll).
fn brew_verified(state: &ServerState, name: &str) -> bool {
    let now = epoch_secs();
    if let Ok(g) = state.0.lock() {
        if let Some((ts, v)) = g.brew_cache.get(name) {
            if now.saturating_sub(*ts) < 30 {
                return *v;
            }
        }
    }
    let out = run_capture(&resolve_brew_bin(), &["services", "list"]);
    let v = brew_service_started(&out, name);
    if let Ok(mut g) = state.0.lock() {
        g.brew_cache.insert(name.to_string(), (now, v));
    }
    v
}

fn provenance_path() -> PathBuf {
    home().join("Library/Application Support/local-server/provenance.json")
}

fn ensure_provenance_loaded(state: &ServerState) {
    if let Ok(g) = state.0.lock() {
        if g.provenance_loaded {
            return;
        }
    }
    let records: Vec<LaunchProvenance> = std::fs::read_to_string(provenance_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if let Ok(mut g) = state.0.lock() {
        if !g.provenance_loaded {
            g.provenance = records;
            g.provenance_loaded = true;
        }
    }
}

/// Persist launch provenance so a later app instance can distinguish
/// "app-launched but orphaned" from a truly external process (D-038).
fn record_provenance(state: &ServerState, id: &str, pid: u32) {
    ensure_provenance_loaded(state);
    let rec = LaunchProvenance {
        service_id: id.to_string(),
        pid,
        started_at: epoch_secs(),
        pgid: Some(pid), // process_group(0) at spawn ⇒ group leader
    };
    let snapshot = {
        let Ok(mut g) = state.0.lock() else { return };
        g.provenance.retain(|r| !(r.service_id == id && r.pid == pid));
        g.provenance.push(rec);
        if g.provenance.len() > 50 {
            let n = g.provenance.len() - 50;
            g.provenance.drain(0..n);
        }
        g.provenance.clone()
    };
    let path = provenance_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(&snapshot) {
        let _ = std::fs::write(&path, text);
    }
}

fn ps_start_epoch(pid: u32) -> Option<u64> {
    let offset = parse_utc_offset_secs(&run_capture("date", &["+%z"]))?;
    let raw = run_capture("ps", &["-o", "lstart=", "-p", &pid.to_string()]);
    parse_lstart_epoch(raw.trim(), offset)
}

fn recovered_pid(state: &ServerState, id: &str) -> Option<u32> {
    state.0.lock().ok().and_then(|g| g.recovered.get(id).copied())
}

/// Stop a recovered orphan: re-verify provenance + cmdline identity,
/// SIGTERM only the verified pid, then clear the recovery registration.
fn stop_recovered(state: &ServerState, id: &str) -> Result<(), String> {
    lifecycle_set(state, id, "stopping");
    let res = stop_recovered_raw(state, id);
    lifecycle_clear(state, id);
    match res {
        Ok(()) => {
            lifecycle_clear_error(state, id);
            Ok(())
        }
        Err(e) => {
            lifecycle_record_error(state, id, &e);
            Err(e)
        }
    }
}

fn stop_recovered_raw(state: &ServerState, id: &str) -> Result<(), String> {
    let Some(pid) = recovered_pid(state, id) else {
        return Ok(());
    };
    ensure_provenance_loaded(state);
    let records: Vec<LaunchProvenance> = state
        .0
        .lock()
        .map(|g| g.provenance.clone())
        .unwrap_or_default();
    let cmd = run_capture("ps", &["-o", "command=", "-p", &pid.to_string()]);
    let verified = process_matches(id, cmd.trim())
        && ps_start_epoch(pid)
            .map(|t| provenance_matches(&records, id, pid, t))
            .unwrap_or(false);
    if !verified {
        if let Ok(mut g) = state.0.lock() {
            g.recovered.remove(id);
        }
        return Err(format!(
            "{id} pid {pid} no longer verifies against launch provenance — refusing to signal it"
        ));
    }
    // Signal the whole process group when the spawn owned one (pgid ==
    // pid): wrappers' workers never survive. Legacy records (no pgid,
    // or pgid != pid) signal the pid only — never a foreign group.
    let own_group = records
        .iter()
        .find(|r| r.service_id == id && r.pid == pid)
        .and_then(|r| r.pgid)
        .map(|g| g == pid)
        .unwrap_or(false);
    let mut kill_cmd = Command::new("kill");
    kill_cmd.arg("-TERM");
    if own_group {
        kill_cmd.arg(format!("-{pid}"));
    } else {
        kill_cmd.arg(pid.to_string());
    }
    let out = kill_cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "kill {pid} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if let Ok(mut g) = state.0.lock() {
        g.recovered.remove(id);
    }
    if let Some(def) = load_services().into_iter().find(|d| d.id == id) {
        for _ in 0..20 {
            if !tcp_probe(def.port) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        return Err(format!("{id} pid {pid} did not stop within 5s of SIGTERM"));
    }
    Ok(())
}

fn generic_launchagent_toggle(state: &ServerState, id: &str, start: bool) -> Result<(), String> {
    lifecycle_set(state, id, if start { "starting" } else { "stopping" });
    let res = generic_launchagent_toggle_raw(id, start);
    lifecycle_clear(state, id);
    match res {
        Ok(()) => {
            lifecycle_clear_error(state, id);
            Ok(())
        }
        Err(e) => {
            lifecycle_record_error(state, id, &e);
            Err(e)
        }
    }
}

fn wait_launchagent_unloaded(label: &str) {
    // launchd deregisters a booted-out label asynchronously — the port
    // frees before the label disappears. A bootstrap attempted in that
    // window silently no-ops ("already loaded"), leaving a dead service.
    for _ in 0..20 {
        if !launchagent_loaded(label) {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn generic_launchagent_toggle_raw(id: &str, start: bool) -> Result<(), String> {
    let label = launchagent_label(id);
    let uid = run_capture("id", &["-u"]).trim().to_string();
    let def = load_services().into_iter().find(|d| d.id == id);
    if start {
        let plist = generic_launchagent_plist_path(id);
        if !plist.exists() {
            return Err(format!(
                "no LaunchAgent plist for {id} at {} — use Manage Server → LaunchAgent-managed to create one",
                plist.display()
            ));
        }
        // Already ours and serving? (label pid IS the listener pid.)
        let ours_running = def.as_ref().map(|d| {
            let lp = launchagent_label_pid(&label);
            lp.is_some() && lp == port_listener_pid(d.port)
        }).unwrap_or(false);
        if !ours_running {
            if launchagent_loaded(&label) {
                // Stale/terminating label: bootout and wait for launchd to
                // deregister it before bootstrapping fresh.
                let _ = Command::new("launchctl")
                    .args(["bootout", &format!("gui/{uid}/{label}")])
                    .output();
                wait_launchagent_unloaded(&label);
            }
            let out = Command::new("launchctl")
                .args(["bootstrap", &format!("gui/{uid}"), &plist.display().to_string()])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                // Lost a deregistration race: if the label now runs our
                // pid, the health wait downstream decides — don't fail here.
                let lp = launchagent_label_pid(&label);
                let ours = def.as_ref().map(|d| lp.is_some() && lp == port_listener_pid(d.port)).unwrap_or(false);
                if !ours {
                    return Err(format!(
                        "launchctl bootstrap {label} failed (plist {}): {}",
                        plist.display(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
            }
        }
        if let Some(def) = &def {
            for _ in 0..40 {
                if tcp_probe(def.port) {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        Ok(())
    } else {
        if !launchagent_loaded(&label) {
            return Ok(());
        }
        let out = Command::new("launchctl")
            .args(["bootout", &format!("gui/{uid}/{label}")])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "launchctl bootout {label} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        if let Some(def) = &def {
            for _ in 0..20 {
                if !tcp_probe(def.port) {
                    wait_launchagent_unloaded(&label);
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            return Err(format!("{id} did not stop within 5s of launchd bootout"));
        }
        wait_launchagent_unloaded(&label);
        Ok(())
    }
}

fn agent_base_url(id: &str) -> String {
    match id {
        "ollama" => "http://localhost:11434/v1".to_string(),
        "qwen4-standalone" => "http://127.0.0.1:8081/v1".to_string(),
        "bonsai-2b-standalone" => "http://127.0.0.1:8910/v1".to_string(),
        "llama-router" => format!("http://127.0.0.1:{ROUTER_PORT}/v1"),
        "twil-8b" => format!("http://127.0.0.1:{TWIL_PORT}/v1"),
        _ => "http://127.0.0.1:8080/v1".to_string(),
    }
}

/// Identity-checked "is this exact service the listener on this port":
/// listener pid from lsof + cmdline marker (never port alone, D-030).
fn identity_running(port: u16, service_id: &str) -> bool {
    let pids = parse_lsof_port_pids(&run_capture("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"]));
    let Some(pid) = pids.get(&port).copied() else {
        return false;
    };
    let cmd = run_capture("ps", &["-o", "command=", "-p", &pid.to_string()]);
    process_matches(service_id, cmd.trim())
}

/// Gateway upstream choice (D-037): Ollama → :11434; llama models → the
/// Bonsai standalone on :8080 when it is the verified listener, else the
/// router on :8083. Upstream model strings are the logical ids, which
/// both targets accept (preset ids on the router; alias/single-model on
/// the standalone — verified live both ways).
fn gateway_port_for(lm: &LogicalModel) -> u16 {
    if lm.service == "ollama" {
        return 11434;
    }
    if lm.service == "twil-8b" {
        return TWIL_PORT;
    }
    // llama family: prefer the identity-verified running instance that
    // actually serves this model (D-037+); router (:8083) is the default
    // and serves any preset on demand.
    if lm.id == "bonsai-27b" && identity_running(STANDALONE_27B_PORT, "bonsai-27b-standalone") {
        return STANDALONE_27B_PORT;
    }
    if lm.id == "qwen4-35b" && identity_running(QWEN_PORT, "qwen4-standalone") {
        return QWEN_PORT;
    }
    if lm.id == "bonsai-2b" && identity_running(BONSAI_2B_PORT, "bonsai-2b-standalone") {
        return BONSAI_2B_PORT;
    }
    ROUTER_PORT
}

/// Logical ids of llama models loaded on either running llama instance:
/// router (:8083) entries carry status=loaded; standalone (:8080) has
/// no status field — listed = loaded, mapped via its service identity.
fn llama_loaded_logical_ids() -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    // Router: strict status=loaded — presets are always listed, so
    // "listed" never means "loaded" there.
    if let Some(v) = sync_http_get_json(ROUTER_PORT, "/models") {
        if let Some(arr) = models_list_array(&v) {
            for m in arr {
                if m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded") {
                    if let Some(id) = models_list_id(m) {
                        let mapped = logical_for_upstream("llama-router", &id)
                            .map(|lm| lm.id.to_string())
                            .unwrap_or(id);
                        out.insert(mapped);
                    }
                }
            }
        }
    }
    // Standalone instances: only what they serve is listed → listed = loaded.
    for (port, svc) in [
        (STANDALONE_27B_PORT, "bonsai-27b-standalone"),
        (QWEN_PORT, "qwen4-standalone"),
        (BONSAI_2B_PORT, "bonsai-2b-standalone"),
        (TWIL_PORT, "twil-8b"),
    ] {
        if !identity_running(port, svc) {
            continue;
        }
        if let Some(v) = sync_http_get_json(port, "/models") {
            if let Some(arr) = models_list_array(&v) {
                for m in arr {
                    if let Some(id) = models_list_id(m) {
                        if let Some(lm) = logical_for_upstream(svc, &id) {
                            out.insert(lm.id.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

fn llama_model_state(service_id: &str, status: Option<&str>) -> &'static str {
    match status {
        Some("loaded") => "loaded",
        Some("loading") => "loading",
        // Standalone servers send no status: listed means loaded.
        None if service_id != "llama-router" => "loaded",
        _ => "unloaded",
    }
}

fn reconcile_runtime(state: &ServerState) -> RuntimeSnapshot {
    let (resources, system) = compute_resources(state, true);
    let defs = load_services();
    ensure_provenance_loaded(state);
    let (ops, errors, adopted, provenance_records, recovered_map) = match state.0.lock() {
        Ok(g) => (
            g.lifecycle_ops.clone(),
            g.lifecycle_errors.clone(),
            g.adopted.clone(),
            g.provenance.clone(),
            g.recovered.clone(),
        ),
        Err(_) => (
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
            vec![],
            vec![],
            std::collections::HashMap::new(),
        ),
    };
    let agent_pid = ollama_agent_pid();
    let mut instances: Vec<RuntimeInstance> = defs
        .iter()
        .map(|def| {
            let res = resources.iter().find(|r| r.id == def.id);
            // compute_resources identity-filters port pids for agent
            // servers, so a present pid here is a verified process.
            let confirmed = res.and_then(|r| r.pid);
            // Ownership-relevant pid: the service's OWN process (launcher in
            // router mode), not the model child used for metrics.
            let control = res.and_then(|r| r.control_pid);
            // Verified runtime ownership (D-038/D-047): configured manager
            // in services.json proves nothing — each flag below is checked
            // against the live process/manager relationship. Ownership uses
            // `control` (the service's OWN process: launcher in router mode),
            // never the model child used for metrics.
            let agent_owned = control.is_some() && agent_pid == control;
            let la_verified = if def.id == "ollama" {
                agent_owned
            } else {
                generic_launchagent_managed(&def.id, control)
            };
            let supervised = control.is_some()
                && def.control == "spawn"
                && res.map(|r| r.managed).unwrap_or(false);
            let recovered = control.is_some() && recovered_map.get(&def.id).copied() == control;
            let brew_ver = def.control == "brew"
                && control.is_some()
                && brew_verified(state, def.brew_name.as_deref().unwrap_or(def.id.as_str()));
            let provenance = control.is_some()
                && !supervised
                && !recovered
                && !la_verified
                && def.control == "spawn"
                && {
                    let pid = control.unwrap();
                    ps_start_epoch(pid)
                        .map(|t| provenance_matches(&provenance_records, &def.id, pid, t))
                        .unwrap_or(false)
                };
            let runtime_ownership = runtime_ownership_for(
                &def.control,
                supervised,
                recovered,
                provenance,
                la_verified,
                brew_ver,
                confirmed.is_some(),
            )
            .to_string();
            let configured_manager = configured_manager_for(
                &def.id,
                &def.control,
                def.id != "ollama" && generic_launchagent_plist_path(&def.id).exists(),
            )
            .to_string();
            let managed = matches!(
                runtime_ownership.as_str(),
                "supervised" | "recovered" | "launchagent" | "homebrew"
            );
            let health = if confirmed.is_none() {
                "unknown".to_string()
            } else if let Some(path) = def.probe.strip_prefix("http:") {
                if sync_http_ok(def.port, path) { "healthy" } else { "unhealthy" }.to_string()
            } else if tcp_probe(def.port) {
                "healthy".to_string()
            } else {
                "unhealthy".to_string()
            };
            // Degraded: alive + CPU-active but residency far too low for
            // a loaded model (downloading / wrapper / stuck load).
            let health = if health == "unhealthy" && confirmed.is_some() {
                let (cpu, rss, fp) = res
                    .map(|r| (r.cpu_percent, r.rss_mb, r.mem_mb))
                    .unwrap_or((0.0, 0.0, 0.0));
                if cpu > 25.0 && fp < 2048.0 && rss < 2048.0 {
                    "degraded".to_string()
                } else {
                    health
                }
            } else {
                health
            };
            let lifecycle = if let Some(op) = ops.get(&def.id) {
                op.clone()
            } else if confirmed.is_some() {
                "running".to_string()
            } else if errors.contains_key(&def.id) {
                "failed".to_string()
            } else {
                "stopped".to_string()
            };
            let last_error = if lifecycle == "running" && health == "healthy" {
                String::new()
            } else {
                errors.get(&def.id).cloned().unwrap_or_default()
            };
            RuntimeInstance {
                instance_id: format!(
                    "{}:{}",
                    def.id,
                    control
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "stopped".to_string())
                ),
                service_id: def.id.clone(),
                pid: control,
                process_ids: confirmed.map(|p| vec![p]).unwrap_or_default(),
                endpoint: if def.agent_server {
                    Some(agent_base_url(&def.id))
                } else {
                    None
                },
                lifecycle,
                health,
                readiness: "not_ready".to_string(),
                port: def.port,
                ownership: legacy_ownership(
                    &runtime_ownership,
                    &ownership_for(
                        &def.id,
                        &def.control,
                        managed,
                        confirmed.is_some(),
                        match confirmed {
                            Some(p) => agent_pid == Some(p),
                            None => agent_pid.is_some(),
                        },
                    ),
                ),
                adoption: adoption_state(managed, confirmed.is_some(), adopted.contains(&def.id)).to_string(),
                endpoint_conflict: String::new(),
                conflict_owner_pid: None,
                conflict_owner_service_id: String::new(),
                conflict_owner_ownership: String::new(),
                runtime_ownership,
                configured_manager,
                cpu_percent: if confirmed.is_some() {
                    res.map(|r| r.cpu_percent).unwrap_or(0.0)
                } else {
                    0.0
                },
                mem_mb: if confirmed.is_some() {
                    res.map(|r| r.mem_mb).unwrap_or(0.0)
                } else {
                    0.0
                },
                rss_mb: if confirmed.is_some() {
                    res.map(|r| r.rss_mb).unwrap_or(0.0)
                } else {
                    0.0
                },
                managed,
                last_error,
            }
        })
        .collect();
    apply_endpoint_conflicts(&mut instances);
    // Model-to-instance association from live provider responses. Both
    // llama instances may run at once now (standalone :8080, router
    // :8083) — associate models per running owner instance.
    let mut models: Vec<ModelRuntime> = Vec::new();
    let llama_owners: Vec<RuntimeInstance> = instances
        .iter()
        .filter(|i| {
            (i.port == STANDALONE_27B_PORT
                || i.port == ROUTER_PORT
                || i.port == TWIL_PORT
                || i.port == QWEN_PORT
                || i.port == BONSAI_2B_PORT)
                && i.lifecycle == "running"
        })
        .cloned()
        .collect();
    for owner in &llama_owners {
        if let Some(v) = sync_http_get_json(owner.port, "/models") {
            // Old builds: {"data":[{id,status}]}; master: {"models":[{name,model}]}.
            if let Some(arr) = models_list_array(&v) {
                for m in arr {
                    let upstream = models_list_id(m).unwrap_or_default();
                    let logical = logical_for_upstream(&owner.service_id, &upstream)
                        .map(|l| l.id.to_string())
                        .unwrap_or_else(|| upstream.clone());
                    let status = m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str());
                    let state_str = llama_model_state(&owner.service_id, status);
                    // Listed twice (id + HF path): "loaded" wins.
                    match models.iter_mut().find(|e| {
                        e.model_id == logical && e.runtime_instance_id == owner.instance_id
                    }) {
                        Some(e) => {
                            if state_str == "loaded" {
                                e.state = state_str.to_string();
                            }
                        }
                        None => models.push(ModelRuntime {
                            model_id: logical,
                            runtime_instance_id: owner.instance_id.clone(),
                            state: state_str.to_string(),
                        }),
                    }
                }
            }
        }
    }
    if let Some(owner) = instances
        .iter()
        .find(|i| i.service_id == "ollama" && i.lifecycle == "running")
        .cloned()
    {
        if let Some(v) = sync_http_get_json(11434, "/api/ps") {
            if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
                for m in arr {
                    if let Some(name) = m.get("name").and_then(|x| x.as_str()) {
                        let logical = logical_for_upstream("ollama", name)
                            .map(|l| l.id.to_string())
                            .unwrap_or_else(|| name.to_string());
                        if !models.iter().any(|m| {
                            m.model_id == logical && m.runtime_instance_id == owner.instance_id
                        }) {
                            models.push(ModelRuntime {
                                model_id: logical,
                                runtime_instance_id: owner.instance_id.clone(),
                                state: "loaded".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    for lm in LOGICAL_MODELS.iter() {
        if !models.iter().any(|m| m.model_id == lm.id) {
            let inst_id = instances
                .iter()
                .find(|i| i.service_id == lm.service)
                .map(|i| i.instance_id.clone())
                .unwrap_or_else(|| lm.service.to_string());
            models.push(ModelRuntime {
                model_id: lm.id.to_string(),
                runtime_instance_id: inst_id,
                state: "unloaded".to_string(),
            });
        }
    }
    for inst in instances.iter_mut() {
        inst.readiness = if inst.lifecycle == "running" && inst.health == "healthy" {
            if inst.service_id == "llama-router"
                && !models
                    .iter()
                    .any(|m| m.runtime_instance_id == inst.instance_id && m.state == "loaded")
            {
                "warming".to_string()
            } else {
                "ready".to_string()
            }
        } else if inst.lifecycle == "starting"
            || (inst.lifecycle == "running" && inst.pid.is_some())
        {
            // Process verified alive but not healthy/ready (loading,
            // downloading, pre-bind): warming, never mistaken for ready.
            "warming".to_string()
        } else {
            "not_ready".to_string()
        };
    }
    let observed_at = epoch_secs();
    // PERF-02/03/04: residency + admission derived from THIS snapshot so
    // every surface consumes one consistent optimizer view (D-035).
    let residency = refresh_residency(state, &models, observed_at);
    let admission = admission_for_display(state, &system);
    let optimizer = OptimizerView {
        profile: profile_for(&load_optimizer_profile_id(state))
            .unwrap_or(PROFILES_DEFAULT)
            .clone(),
        admission,
        residency,
    };
    RuntimeSnapshot {
        observed_at,
        stale: false,
        source: "runtime-reconciler".to_string(),
        freshness: snapshot_freshness(observed_at, observed_at).to_string(),
        warnings: snapshot_warnings(&system),
        optimizer,
        instances,
        models,
        connections: get_hub_clients(),
        resources,
        system,
    }
}

fn agent_servers(state: &ServerState) -> Vec<AgentServer> {
    let snap = reconcile_runtime(state);
    let defs = load_services();
    snap.instances
        .iter()
        .filter(|i| defs.iter().any(|d| d.agent_server && d.id == i.service_id))
        .filter_map(|inst| {
            let def = defs.iter().find(|d| d.id == inst.service_id)?;
            let conflict = !inst.endpoint_conflict.is_empty();
            // Model dimension (D-039): derived from provider-reported
            // states on THIS instance — never from process existence.
            let model_state = {
                let states: Vec<&str> = snap
                    .models
                    .iter()
                    .filter(|m| m.runtime_instance_id == inst.instance_id)
                    .map(|m| m.state.as_str())
                    .collect();
                if states.iter().any(|s| *s == "loaded") {
                    "loaded"
                } else if states.iter().any(|s| *s == "loading") {
                    "loading"
                } else {
                    "unloaded"
                }
            }
            .to_string();
            Some(AgentServer {
                id: inst.service_id.clone(),
                name: def.name.clone(),
                status: inst.lifecycle.clone(),
                health: inst.health.clone(),
                base_url: agent_base_url(&inst.service_id),
                managed: inst.managed,
                ownership: inst.ownership.clone(),
                capabilities: capabilities_for_runtime(
                    &inst.runtime_ownership,
                    &inst.configured_manager,
                    inst.pid.is_some(),
                    conflict,
                ),
                adoption: inst.adoption.clone(),
                endpoint_conflict: inst.endpoint_conflict.clone(),
                conflict_owner_pid: inst.conflict_owner_pid,
                conflict_owner_service_id: inst.conflict_owner_service_id.clone(),
                conflict_owner_ownership: inst.conflict_owner_ownership.clone(),
                runtime_ownership: inst.runtime_ownership.clone(),
                configured_manager: inst.configured_manager.clone(),
                readiness: inst.readiness.clone(),
                model_state,
                port: inst.port,
                pid: inst.pid,
                cpu_percent: inst.cpu_percent,
                mem_mb: inst.mem_mb,
                rss_mb: inst.rss_mb,
                last_error: inst.last_error.clone(),
            })
        })
        .collect()
}

fn agent_server_snapshot(state: &ServerState, id: &str) -> Option<AgentServer> {
    agent_servers(state).into_iter().find(|s| s.id == id)
}

fn wait_service_healthy(state: &ServerState, def: &ServiceDef) -> Result<(), String> {
    // Cold loads (35B, HF fetch/page-in) can exceed 90s; llama-server
    // answers 503 (or nothing) meanwhile. Wait up to 180s, but fail fast
    // if our supervised child exits during startup. A timeout with the
    // process still alive is reported as still-starting, not dead —
    // the snapshot keeps tracking it to healthy/unhealthy truthfully.
    let path = def.probe.strip_prefix("http:").unwrap_or("/health");
    let child_exited = |state: &ServerState, id: &str| -> bool {
        if let Ok(mut g) = state.0.lock() {
            if let Some(child) = g.children.get_mut(id) {
                return !child_alive(child);
            }
        }
        false
    };
    for _ in 0..720 {
        if sync_http_ok(def.port, path) {
            return Ok(());
        }
        if child_exited(state, &def.id) {
            let e = format!("{} exited during startup — see its log (Servers card)", def.id);
            lifecycle_record_error(state, &def.id, &e);
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let still_alive = !child_exited(state, &def.id)
        && (def.control != "spawn" || {
            let p = port_listener_pid(def.port);
            p.is_some()
        });
    let e = if still_alive {
        format!(
            "{} did not become healthy within 180s but its process is still starting — check its card (large cold loads can exceed this; it may still become healthy)",
            def.id
        )
    } else {
        format!("{} did not become healthy within 180s", def.id)
    };
    lifecycle_record_error(state, &def.id, &e);
    Err(e)
}

fn mark_adopted(state: &ServerState, id: &str) {
    if let Ok(mut g) = state.0.lock() {
        if !g.adopted.iter().any(|x| x == id) {
            g.adopted.push(id.to_string());
        }
    }
}

fn unmark_adopted(state: &ServerState, id: &str) {
    if let Ok(mut g) = state.0.lock() {
        g.adopted.retain(|x| x != id);
    }
}

/// Manage Server workflow (D-026): register a lifecycle manager for a
/// service without ever killing an external process. If the service is
/// running externally, adoption stays *pending* (409) until the user
/// stops that process manually; only then do controls become real.
fn adopt_agent_server_inner(state: &ServerState, id: &str, mode: &str) -> Result<AgentServer, String> {
    let srv = agent_server_snapshot(state, id)
        .ok_or_else(|| format!("404: unknown agent server '{id}'"))?;
    let def = load_services()
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("404: unknown agent server '{id}'"))?;
    if mode == "external" {
        // Explicit monitor-only choice: never signal the process, clear
        // any pending adoption. Controls stay disabled by capability.
        unmark_adopted(state, id);
        return agent_server_snapshot(state, id).ok_or_else(|| "404: snapshot unavailable".to_string());
    }
    if id == "ollama" {
        if mode != "launchagent" {
            return Err("400: ollama is LaunchAgent-managed; mode must be 'launchagent' (or 'external' for monitor-only)".to_string());
        }
        if srv.managed {
            mark_adopted(state, id);
            return Ok(srv);
        }
        if srv.status == "running" {
            mark_adopted(state, id);
            return Err(format!(
                "409: ollama is running externally (pid {:?}, GUI serve); adoption pending — quit Ollama.app manually, then retry Adopt. This app will not kill it.",
                srv.pid
            ));
        }
        mark_adopted(state, id);
        ollama_launchd_toggle(state, true).map_err(|e| format!("400: {e}"))?;
        return agent_server_snapshot(state, id)
            .ok_or_else(|| "502: started but snapshot unavailable".to_string());
    }
    let plist = generic_launchagent_plist_path(id);
    let la_loaded = plist.exists() && launchagent_loaded(&launchagent_label(id));
    match mode {
        "recover" => {
            // App-launched orphan (D-038): provenance file proves this app
            // spawned the pid at a recorded time; identity + start-time
            // re-verified by the reconciler just now. Recovery registers
            // that pid so Stop (SIGTERM, re-verified) / Restart (fresh
            // spawn) work — no process is signalled without the proof.
            let inst = reconcile_runtime(state)
                .instances
                .into_iter()
                .find(|i| i.service_id == id);
            match inst {
                Some(i) if i.runtime_ownership == "app_orphaned" => {
                    let pid = i.pid.ok_or("400: orphaned instance without pid")?;
                    if let Ok(mut g) = state.0.lock() {
                        g.recovered.insert(id.to_string(), pid);
                    }
                    mark_adopted(state, id);
                    Ok(agent_server_snapshot(state, id).unwrap_or(srv))
                }
                _ => Err(format!(
                    "400: recover requires a provenance-verified app-launched orphan for {id}; none detected (not supervised, launchagent/brew/external, or provenance unverifiable)"
                )),
            }
        }
        "launchagent" => {
            if srv.managed && !la_loaded {
                return Err(format!(
                    "400: {id} is currently App-managed (Spawn child pid {:?}); stop it first, then Adopt → LaunchAgent-managed",
                    srv.pid
                ));
            }
            if srv.managed && la_loaded {
                mark_adopted(state, id);
                return Ok(srv);
            }
            if srv.status == "running" {
                mark_adopted(state, id);
                return Err(format!(
                    "409: {id} is running externally (pid {:?}); adoption pending — stop that process manually (the terminal/session that started it), then retry Adopt. This app will not kill it.",
                    srv.pid
                ));
            }
            // Stopped: install the dedicated LaunchAgent mirroring the
            // Spawn spec, bootstrap it via launchd, wait for readiness.
            let (program, args) = service_launch_spec(&def)?;
            let log_dir = home().join("Library/Logs");
            std::fs::create_dir_all(&log_dir).map_err(|e| format!("400: cannot create {}: {e}", log_dir.display()))?;
            let xml = launchagent_plist(
                &launchagent_label(id),
                &program,
                &args,
                &log_dir.join(format!("local-server-{id}.log")).display().to_string(),
                &log_dir.join(format!("local-server-{id}.err.log")).display().to_string(),
            );
            std::fs::write(&plist, xml)
                .map_err(|e| format!("400: cannot write {}: {e}", plist.display()))?;
            mark_adopted(state, id);
            generic_launchagent_toggle(state, id, true).map_err(|e| format!("400: {e}"))?;
            wait_service_healthy(state, &def)?;
            Ok(agent_server_snapshot(state, id).unwrap_or(srv))
        }
        "spawn" => {
            if la_loaded {
                return Err(format!(
                    "400: {id} is currently LaunchAgent-managed ({}); stop it first, then Adopt → App-managed (Spawn)",
                    launchagent_label(id)
                ));
            }
            if srv.managed {
                mark_adopted(state, id);
                return Ok(srv);
            }
            if srv.status == "running" {
                mark_adopted(state, id);
                return Err(format!(
                    "409: {id} is running externally (pid {:?}); adoption pending — stop that process manually (the terminal/session that started it), then press Start here. This app will not kill it.",
                    srv.pid
                ));
            }
            // Switching managers: remove any stale dedicated plist so the
            // Spawn manager (not launchd) owns the next start.
            if plist.exists() {
                let _ = std::fs::remove_file(&plist);
            }
            mark_adopted(state, id);
            toggle_service_inner(state, id, true).map_err(|e| format!("400: {e}"))?;
            wait_service_healthy(state, &def)?;
            Ok(agent_server_snapshot(state, id).unwrap_or(srv))
        }
        other => Err(format!(
            "400: unknown adoption mode '{other}' (use 'spawn', 'launchagent' or 'external')"
        )),
    }
}

#[tauri::command]
fn adopt_agent_server(state: State<ServerState>, id: String, mode: String) -> Result<AgentServer, String> {
    adopt_agent_server_inner(&state, &id, &mode)
}

fn stop_agent_server_inner(state: &ServerState, id: &str) -> Result<AgentServer, String> {
    let srv = agent_server_snapshot(state, id)
        .ok_or_else(|| format!("unknown agent server '{id}'"))?;
    if !srv.managed {
        if srv.status == "running" {
            return Err(format!(
                "{id} is running externally (pid {:?}) and is not managed by this app; stop is disabled",
                srv.pid
            ));
        }
        return Ok(srv); // already stopped: idempotent
    }
    toggle_service_inner(state, id, false)?;
    Ok(agent_server_snapshot(state, id).unwrap_or(srv))
}

fn restart_agent_server_inner(state: &ServerState, id: &str) -> Result<AgentServer, String> {
    let srv = agent_server_snapshot(state, id)
        .ok_or_else(|| format!("unknown agent server '{id}'"))?;
    if !srv.managed && srv.status == "running" {
        return Err(format!(
            "{id} is running externally (pid {:?}) and is not managed by this app; restart is disabled",
            srv.pid
        ));
    }
    let def = load_services().into_iter().find(|d| d.id == id);
    if srv.status == "running" || srv.managed {
        toggle_service_inner(state, id, false)?;
    }
    if let Some(def) = &def {
        for _ in 0..20 {
            if !tcp_probe(def.port) {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    toggle_service_inner(state, id, true)?;
    if id != "ollama" {
        if let Some(def) = &def {
            wait_service_healthy(state, def)?;
        }
    }
    lifecycle_clear_error(state, id);
    Ok(agent_server_snapshot(state, id).unwrap_or(srv))
}

#[tauri::command]
fn get_agent_servers(state: State<ServerState>) -> Vec<AgentServer> {
    agent_servers(&state)
}

#[tauri::command]
fn stop_agent_server(state: State<ServerState>, id: String) -> Result<AgentServer, String> {
    stop_agent_server_inner(&state, &id)
}

#[tauri::command]
fn restart_agent_server(state: State<ServerState>, id: String) -> Result<AgentServer, String> {
    restart_agent_server_inner(&state, &id)
}

/// Resolve the writable agent-profile registry. Prefers an explicit env
/// override, then the user's repo copy (works for the packaged app where
/// the process CWD is not the repo), then cwd/exe-relative copies.
fn resolve_agent_profiles_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENT_PROFILES_JSON") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        home().join("local-server/config/agent-profiles.json"),
        PathBuf::from("config/agent-profiles.json"),
        PathBuf::from("../config/agent-profiles.json"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..10 {
            if let Some(d) = &dir {
                candidates.push(d.join("config/agent-profiles.json"));
                dir = d.parent().map(|p| p.to_path_buf());
            } else {
                break;
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| home().join("local-server/config/agent-profiles.json"))
}

/// Resolve the acting agent profile for an action. With no explicit id the
/// first profile (registry order) allowed by role/permission is used. Deny
/// when the registry is corrupt or no profile allows the action.
fn authorize_agent_action(profile_id: Option<&str>, action: &str) -> Result<AgentProfile, String> {
    let profiles = model::load_agent_profiles(&resolve_agent_profiles_path())?;
    let profile = match profile_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| format!("unknown agent profile '{id}'"))?,
        None => profiles
            .iter()
            .find(|p| model::profile_allows_action(p, action))
            .cloned()
            .ok_or_else(|| format!("no agent profile is permitted to perform '{action}'"))?,
    };
    if !model::profile_allows_action(&profile, action) {
        return Err(format!(
            "agent profile '{}' (role {}) is not permitted to perform '{}'",
            profile.name, profile.role, action
        ));
    }
    Ok(profile)
}

#[tauri::command]
fn load_agent_profiles(_path: Option<String>) -> Result<Vec<AgentProfile>, String> {
    model::load_agent_profiles(&resolve_agent_profiles_path())
}

#[tauri::command]
fn save_agent_profile(profile: AgentProfile) -> Result<Vec<AgentProfile>, String> {
    model::save_agent_profile_to(&resolve_agent_profiles_path(), profile)
}

#[tauri::command]
fn delete_agent_profile(id: String) -> Result<Vec<AgentProfile>, String> {
    model::delete_agent_profile_from(&resolve_agent_profiles_path(), &id)
}

#[tauri::command]
fn import_agent_profiles(json: String) -> Result<Vec<AgentProfile>, String> {
    model::import_agent_profiles_to(&resolve_agent_profiles_path(), &json)
}

#[tauri::command]
fn export_agent_profiles() -> Result<String, String> {
    model::export_agent_profiles_from(&resolve_agent_profiles_path())
}

// ---------------------------------------------------------------------------
// M29 PEV Mission Engine: durable state machine + evidence store. Missions
// live in `~/Library/Application Support/local-server/missions.json` and are
// written atomically. A corrupt store fails closed (writes refused, reads
// report the error) so evidence is never overwritten.
// ---------------------------------------------------------------------------

fn missions_path() -> PathBuf {
    if let Ok(p) = std::env::var("MISSIONS_JSON") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    home().join("Library/Application Support/local-server/missions.json")
}

fn ensure_missions_loaded(state: &ServerState) {
    if let Ok(g) = state.0.lock() {
        if g.missions_loaded {
            return;
        }
    }
    match model::load_missions_store(&missions_path()) {
        Ok(store) => {
            if let Ok(mut g) = state.0.lock() {
                if !g.missions_loaded {
                    g.missions = store.missions;
                    g.missions_loaded = true;
                    g.missions_corrupt = None;
                }
            }
        }
        Err(e) => {
            eprintln!("local-server: missions store rejected (fail closed): {e}");
            if let Ok(mut g) = state.0.lock() {
                g.missions_loaded = true;
                g.missions_corrupt = Some(e);
            }
        }
    }
}

fn mission_state_err(g: &Inner) -> Result<(), String> {
    match &g.missions_corrupt {
        Some(e) => Err(format!(
            "missions store is corrupt (writes refused until repaired): {e}"
        )),
        None => Ok(()),
    }
}

fn persist_missions_locked(g: &mut Inner) -> Result<(), String> {
    let store = model::MissionStore {
        version: "1.0.0".to_string(),
        missions: g.missions.clone(),
    };
    model::save_missions_store(&missions_path(), &store)
}

fn mission_index(g: &Inner, id: &str) -> Result<usize, String> {
    g.missions
        .iter()
        .position(|m| m.id == id)
        .ok_or_else(|| format!("unknown mission '{id}'"))
}

fn mission_create_inner(
    state: &ServerState,
    title: String,
    description: String,
    criteria: Vec<String>,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    let title = title.trim().to_string();
    if title.is_empty() || title.len() > 200 {
        return Err("mission title must be 1..200 chars".to_string());
    }
    if description.len() > 4000 {
        return Err("mission description exceeds 4000 chars".to_string());
    }
    let criteria: Vec<String> = criteria
        .into_iter()
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
        .collect();
    if criteria.is_empty() {
        return Err("mission requires at least one acceptance criterion".to_string());
    }
    if criteria.len() > 32 {
        return Err("mission accepts at most 32 acceptance criteria".to_string());
    }
    if criteria.iter().any(|c| c.len() > 500) {
        return Err("acceptance criterion exceeds 500 chars".to_string());
    }
    let now = epoch_secs();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let mut id = format!("m-{millis}");
    let mut n = 1;
    while g.missions.iter().any(|m| m.id == id) {
        id = format!("m-{millis}-{n}");
        n += 1;
        if n > 1000 {
            return Err("could not allocate a unique mission id".to_string());
        }
    }
    let mut mission = Mission {
        id,
        title,
        description,
        state: MissionState::Created,
        created_at: now,
        updated_at: now,
        plan: None,
        acceptance_criteria: criteria,
        assignments: Vec::new(),
        events: Vec::new(),
        artifacts: Vec::new(),
        approvals: Vec::new(),
        verifications: Vec::new(),
        last_error: String::new(),
    };
    model::mission_push_event(&mut mission, now, "created", "mission created".to_string())?;
    g.missions.push(mission.clone());
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions.pop();
        return Err(e);
    }
    Ok(mission)
}

fn validate_mission_plan(plan: &MissionPlan) -> Result<(), String> {
    if plan.summary.len() > 2000 {
        return Err("plan summary exceeds 2000 chars".to_string());
    }
    if plan.steps.is_empty() {
        return Err("plan must contain at least one step".to_string());
    }
    if plan.steps.len() > 64 {
        return Err("plan accepts at most 64 steps".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    let profiles = model::load_agent_profiles(&resolve_agent_profiles_path())?;
    for s in &plan.steps {
        if s.id.trim().is_empty() || s.id.len() > 64 {
            return Err("plan step id must be 1..64 chars".to_string());
        }
        if !seen.insert(s.id.as_str()) {
            return Err(format!("duplicate plan step id '{}'", s.id));
        }
        if s.title.trim().is_empty() || s.title.len() > 200 {
            return Err(format!("plan step '{}' needs a title (1..200 chars)", s.id));
        }
        if s.prompt.len() > 4000 {
            return Err(format!("plan step '{}' prompt exceeds 4000 chars", s.id));
        }
        if !s.profile.trim().is_empty() && !profiles.iter().any(|p| p.id == s.profile) {
            return Err(format!(
                "plan step '{}' references unknown agent profile '{}'",
                s.id, s.profile
            ));
        }
        if s.acceptance.iter().any(|a| a.trim().is_empty() || a.len() > 500) {
            return Err(format!(
                "plan step '{}' acceptance entries must be 1..500 chars",
                s.id
            ));
        }
    }
    Ok(())
}

fn mission_set_plan_inner(
    state: &ServerState,
    id: &str,
    plan: MissionPlan,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    validate_mission_plan(&plan)?;
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    match m.state {
        MissionState::Created => {
            m.plan = Some(plan);
            model::mission_apply_transition(&mut m, MissionState::Planning, now, "plan submitted")?;
        }
        MissionState::Planning => {
            m.plan = Some(plan);
            m.updated_at = now;
            let steps = m.plan.as_ref().map(|p| p.steps.len()).unwrap_or(0);
            model::mission_push_event(
                &mut m,
                now,
                "plan",
                format!("plan updated ({steps} step(s))"),
            )?;
        }
        MissionState::AwaitingApproval => {
            m.plan = Some(plan);
            model::mission_apply_transition(
                &mut m,
                MissionState::Planning,
                now,
                "plan changed; approval must be re-issued for the new plan hash",
            )?;
        }
        other => {
            return Err(format!(
                "plan can only be set in CREATED, PLANNING or AWAITING_APPROVAL (mission is {})",
                other.as_str()
            ))
        }
    }
    if let Some(p) = &m.plan {
        let mut assigned: Vec<String> = Vec::new();
        for s in &p.steps {
            let prof = s.profile.trim();
            if !prof.is_empty() && !assigned.iter().any(|a| a == prof) {
                assigned.push(prof.to_string());
            }
        }
        m.assignments = assigned;
    }
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

fn mission_transition_inner(
    state: &ServerState,
    id: &str,
    to: MissionState,
    note: &str,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    if note.len() > 500 {
        return Err("transition note exceeds 500 chars".to_string());
    }
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    model::mission_apply_transition(&mut m, to, now, note)?;
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

fn mission_approve_inner(
    state: &ServerState,
    id: &str,
    by: &str,
    decision: &str,
    note: &str,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    if by.len() > 128 || note.len() > 500 {
        return Err("approver or note exceeds length limit".to_string());
    }
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    model::mission_record_approval(&mut m, now, by, decision, note)?;
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

fn mission_event_inner(
    state: &ServerState,
    id: &str,
    kind: &str,
    detail: &str,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    if kind.trim().is_empty() || kind.len() > 64 {
        return Err("event kind must be 1..64 chars".to_string());
    }
    if detail.len() > 4000 {
        return Err("event detail exceeds 4000 chars".to_string());
    }
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    if m.state.is_terminal() {
        return Err(format!(
            "mission is {} (terminal); no new events accepted",
            m.state.as_str()
        ));
    }
    model::mission_push_event(&mut m, now, kind, detail.to_string())?;
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

fn mission_artifact_inner(
    state: &ServerState,
    id: &str,
    name: &str,
    kind: &str,
    content: &str,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    if name.trim().is_empty() || name.len() > 200 {
        return Err("artifact name must be 1..200 chars".to_string());
    }
    if kind.len() > 64 {
        return Err("artifact kind exceeds 64 chars".to_string());
    }
    if content.len() > 200_000 {
        return Err("artifact content exceeds 200000 chars".to_string());
    }
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    if m.state.is_terminal() {
        return Err(format!(
            "mission is {} (terminal); no new artifacts accepted",
            m.state.as_str()
        ));
    }
    if m.artifacts.len() >= 500 {
        return Err("mission artifact store is full (500)".to_string());
    }
    m.artifacts.push(model::MissionArtifact {
        at: now,
        name: name.to_string(),
        kind: kind.to_string(),
        content: content.to_string(),
    });
    m.updated_at = now;
    model::mission_push_event(
        &mut m,
        now,
        "artifact",
        format!("attached {kind} '{name}' ({} chars)", content.len()),
    )?;
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

fn mission_verify_inner(
    state: &ServerState,
    id: &str,
    criterion: &str,
    test: &str,
    status: &str,
    evidence: &str,
) -> Result<Mission, String> {
    ensure_missions_loaded(state);
    if test.len() > 300 || evidence.len() > 8000 {
        return Err("verification test or evidence exceeds length limit".to_string());
    }
    let now = epoch_secs();
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    let idx = mission_index(&g, id)?;
    let mut m = g.missions[idx].clone();
    if m.state.is_terminal() {
        return Err(format!(
            "mission is {} (terminal); verification is closed",
            m.state.as_str()
        ));
    }
    if !m.acceptance_criteria.iter().any(|c| c == criterion) {
        return Err(format!(
            "criterion '{criterion}' is not part of this mission's acceptance criteria"
        ));
    }
    model::mission_record_verification(
        &mut m,
        MissionVerification {
            at: now,
            criterion: criterion.to_string(),
            test: test.to_string(),
            status: status.to_string(),
            evidence: evidence.to_string(),
        },
    )?;
    let backup = g.missions[idx].clone();
    g.missions[idx] = m.clone();
    if let Err(e) = persist_missions_locked(&mut g) {
        g.missions[idx] = backup;
        return Err(e);
    }
    Ok(m)
}

#[tauri::command]
fn create_mission(
    state: State<ServerState>,
    title: String,
    description: String,
    criteria: Vec<String>,
) -> Result<Mission, String> {
    mission_create_inner(&state, title, description, criteria)
}

#[tauri::command]
fn set_mission_plan(
    state: State<ServerState>,
    id: String,
    plan: MissionPlan,
) -> Result<Mission, String> {
    mission_set_plan_inner(&state, &id, plan)
}

#[tauri::command]
fn transition_mission(
    state: State<ServerState>,
    id: String,
    to: MissionState,
    note: String,
) -> Result<Mission, String> {
    mission_transition_inner(&state, &id, to, &note)
}

#[tauri::command]
fn approve_mission(
    state: State<ServerState>,
    id: String,
    by: String,
    decision: String,
    note: String,
) -> Result<Mission, String> {
    mission_approve_inner(&state, &id, &by, &decision, &note)
}

#[tauri::command]
fn record_mission_event(
    state: State<ServerState>,
    id: String,
    kind: String,
    detail: String,
) -> Result<Mission, String> {
    mission_event_inner(&state, &id, &kind, &detail)
}

#[tauri::command]
fn add_mission_artifact(
    state: State<ServerState>,
    id: String,
    name: String,
    kind: String,
    content: String,
) -> Result<Mission, String> {
    mission_artifact_inner(&state, &id, &name, &kind, &content)
}

#[tauri::command]
fn verify_mission(
    state: State<ServerState>,
    id: String,
    criterion: String,
    test: String,
    status: String,
    evidence: String,
) -> Result<Mission, String> {
    mission_verify_inner(&state, &id, &criterion, &test, &status, &evidence)
}

#[tauri::command]
fn list_missions(state: State<ServerState>) -> Result<Vec<Mission>, String> {
    ensure_missions_loaded(&state);
    let g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    Ok(g.missions.clone())
}

#[tauri::command]
fn get_mission(state: State<ServerState>, id: String) -> Result<Option<Mission>, String> {
    ensure_missions_loaded(&state);
    let g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    Ok(g.missions.iter().find(|m| m.id == id).cloned())
}

#[tauri::command]
async fn send_chat_message(
    state: State<'_, ServerState>,
    repository: String,
    model: String,
    message: String,
) -> Result<ChatResponse, String> {
    // Use a hash of the message as ID for simplicity
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    message.hash(&mut hasher);
    let id = format!("msg-{:x}", hasher.finish());
    // Send message through gateway and get streaming response
    // For now, return a structured response
    Ok(ChatResponse {
        id,
        role: "assistant".to_string(),
        content: String::new(),
        streaming: true,
        done: false,
        evidence: Vec::new(),
        warnings: Vec::new(),
    })
}

/// Merged service log view (KI-029): the durable file tail (server's own
/// output, survives app restarts) + recent in-memory app-side lines
/// (guard/watchdog events). File read is capped (last 512 KB) so a huge
/// llama-server log never balloons memory.
fn service_log_lines(state: &ServerState, id: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let path = service_log_path(id);
    if let Ok(meta) = std::fs::metadata(&path) {
        if let Ok(mut f) = std::fs::File::open(&path) {
            use std::io::Seek;
            let cap = 512 * 1024u64;
            let start = meta.len().saturating_sub(cap);
            if f.seek(std::io::SeekFrom::Start(start)).is_ok() {
                let mut buf = String::new();
                if std::io::Read::read_to_string(&mut f, &mut buf).is_ok() {
                    let lines: Vec<String> = buf.lines().map(|l| l.to_string()).collect();
                    let take = lines.len().saturating_sub(250);
                    out.extend(lines.into_iter().skip(take));
                }
            }
        }
    }
    if let Ok(g) = state.0.lock() {
        if let Some(q) = g.logs.get(id) {
            let mem: Vec<String> = q.iter().cloned().collect();
            let take = mem.len().saturating_sub(50);
            out.extend(mem.into_iter().skip(take));
        }
    }
    if out.len() > 300 {
        let skip = out.len() - 300;
        out.drain(0..skip);
    }
    out
}

#[tauri::command]
fn get_logs(state: State<ServerState>, id: String) -> Vec<String> {
    service_log_lines(&state, &id)
}

// ---------------------------------------------------------------------------
// PERF-07/09: Optimizer commands for the window UI (Tauri IPC = trusted
// local path; the HTTP API mirrors these with RBAC for remote/dashboard).
// ---------------------------------------------------------------------------

#[tauri::command]
fn optimizer_overview(state: State<ServerState>) -> serde_json::Value {
    let snap = reconcile_runtime(&state);
    let profile = profile_for(&load_optimizer_profile_id(&state)).unwrap_or(PROFILES_DEFAULT);
    let recs = gather_recommendations(&state, &snap);
    let plans: Vec<serde_json::Value> = state
        .0
        .lock()
        .map(|g| g.plans.iter().rev().take(3).map(|p| serde_json::to_value(p).unwrap_or_default()).collect())
        .unwrap_or_default();
    let last_eviction = state.0.lock().ok().and_then(|g| g.last_eviction.clone());
    serde_json::json!({
        "profile": profile,
        "profiles": optimizer::PROFILES,
        "admission": snap.optimizer.admission,
        "residency": snap.optimizer.residency,
        "recommendations": recs,
        "plans": plans,
        "last_eviction": last_eviction,
        "system": snap.system,
        "heavy_count": heavy_services(&snap.resources).len(),
        "telemetry_age_secs": state.0.lock().map(|g| if g.telemetry_last_at > 0 { epoch_secs().saturating_sub(g.telemetry_last_at) } else { u64::MAX }).unwrap_or(u64::MAX),
    })
}

#[tauri::command]
fn optimizer_set_profile(state: State<ServerState>, id: String) -> Result<serde_json::Value, String> {
    let valid = validate_profile_id(&id)?;
    save_optimizer_profile(&state, valid)?;
    let p = profile_for(valid).unwrap_or(PROFILES_DEFAULT);
    Ok(serde_json::json!({
        "profile": p,
        "note": "preference saved; no running services or provider settings were changed",
    }))
}

#[tauri::command]
fn optimizer_dismiss_recommendation(state: State<ServerState>, id: String) -> Result<(), String> {
    if let Ok(mut g) = state.0.lock() {
        g.dismissed_recs.insert(id, epoch_secs());
    }
    Ok(())
}

#[tauri::command]
fn optimizer_plan_generate(
    state: State<ServerState>,
    scope: Vec<String>,
) -> Result<serde_json::Value, String> {
    let profile_id = load_optimizer_profile_id(&state);
    let scope = if scope.is_empty() { vec!["ollama".to_string()] } else { scope };
    let plan = gen_plan_inner(&state, &profile_id, &scope)?;
    serde_json::to_value(&plan).map_err(|e| e.to_string())
}

#[tauri::command]
fn optimizer_plan_apply(state: State<ServerState>, id: String) -> Result<serde_json::Value, String> {
    // The UI button IS the explicit approval (admin-only local IPC path).
    apply_plan_inner(&state, &id, true)
}

#[tauri::command]
fn optimizer_plan_cancel(state: State<ServerState>, id: String) -> Result<serde_json::Value, String> {
    cancel_plan_inner(&state, &id)
}

#[tauri::command]
fn optimizer_residency_pin(
    state: State<ServerState>,
    model: String,
    pin: bool,
) -> Result<serde_json::Value, String> {
    if logical_model(&model).is_none() {
        return Err(format!("unknown model '{model}'"));
    }
    if let Ok(mut g) = state.0.lock() {
        if pin {
            g.pinned.insert(model.clone());
        } else {
            g.pinned.remove(&model);
        }
        if let Some(e) = g.residency.get_mut(&model) {
            e.pinned = pin;
        }
    }
    Ok(serde_json::json!({ "model": model, "pinned": pin }))
}

// ---------------------------------------------------------------------------
// Task-based agent<->server communication (central-schema controlled).
// An agent (UI/Qoder/OpenCode/Shams/Ollama) submits a schema-valid task; the
// Controller queues it, runs it against the target local server in the
// background, and the View polls list_tasks -- Qoder-style background tasks.
// ---------------------------------------------------------------------------

fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn patch_task(state: &ServerState, id: &str, f: impl FnOnce(&mut TaskRecord)) {
    if let Ok(mut g) = state.0.lock() {
        if let Some(rec) = g.tasks.iter_mut().find(|t| t.id == id) {
            f(rec);
        }
    }
}

/// Estimated MB freed by unloading the router's currently loaded model
/// (only counted in router mode — entries carrying a `status` field).
fn router_loaded_credit_mb() -> u64 {
    let Some(v) = sync_http_get_json(ROUTER_PORT, "/models") else { return 0 };
    models_list_array(&v)
        .map(|arr| {
            arr.iter()
                .filter(|m| m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded"))
                .filter_map(|m| models_list_id(m))
                .map(|id| estimate_model_mb(&id))
                .sum()
        })
        .unwrap_or(0)
}

/// Credit for a model that is already resident (router-loaded, standalone
/// llama-server serving it, or an Ollama runner already loaded): its
/// footprint is already paid, so incremental cost is ~KV only.
fn resident_credit_mb(service: &str, model: &str, est: u64) -> u64 {
    match service {
        "llama-router" => {
            let credit = router_loaded_credit_mb();
            if credit > 0 {
                return credit;
            }
            if let Some(v) = sync_http_get_json(STANDALONE_27B_PORT, "/models") {
                if let Some(arr) = models_list_array(&v) {
                    for m in arr {
                        if let Some(id) = models_list_id(m) {
                            if estimate_model_mb(&id) == est {
                                return est;
                            }
                        }
                    }
                }
            }
            0
        }
        "qwen4-standalone" => {
            // Reusing the already-loaded standalone must not ask for another
            // 12 GB model allocation. Verify the provider's model list rather
            // than trusting process existence or config alone.
            if let Some(v) = sync_http_get_json(QWEN_PORT, "/models") {
                if let Some(arr) = models_list_array(&v) {
                    for m in arr {
                        if let Some(id) = models_list_id(m) {
                            if id == model || estimate_model_mb(&id) == est {
                                return est;
                            }
                        }
                    }
                }
            }
            0
        }
        "ollama" => {
            if let Some(v) = sync_http_get_json(11434, "/api/ps") {
                if let Some(arr) = v.get("models").and_then(|m| m.as_array()) {
                    for m in arr {
                        if m.get("name").and_then(|x| x.as_str()) == Some(model) {
                            return est;
                        }
                    }
                }
            }
            0
        }
        _ => 0,
    }
}

/// Swap-avoidance guard: refuse only under high/critical pressure when the
/// footprint doesn't fit reclaimable memory (+ resident credit). At
/// elevated pressure it warns and proceeds (macOS reclaims inactive
/// pages on demand; blocking there caused false refusals).
fn resolve_optimizer_config() -> PathBuf {
    if let Ok(p) = std::env::var("OPTIMIZER_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        home().join("local-server/config/optimizer.json"),
        PathBuf::from("config/optimizer.json"),
        PathBuf::from("../config/optimizer.json"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("config/optimizer.json"));
        }
    }
    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| home().join("local-server/config/optimizer.json"))
}

/// PERF-02: persisted profile preference (user settings ONLY — never
/// transient PID/loaded state; spec §11). Missing/invalid file falls back
/// to the documented default without failing closed (preferences are not
/// safety-critical; the guard itself is).
fn load_optimizer_profile_id(state: &ServerState) -> String {
    if let Ok(g) = state.0.lock() {
        if !g.optimizer_profile.is_empty() {
            return g.optimizer_profile.clone();
        }
    }
    let id = std::fs::read_to_string(resolve_optimizer_config())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("profile").and_then(|p| p.as_str()).map(|s| s.to_string()))
        .filter(|id| profile_for(id).is_some())
        .unwrap_or_else(|| default_profile_id().to_string());
    if let Ok(mut g) = state.0.lock() {
        g.optimizer_profile = id.clone();
    }
    id
}

fn save_optimizer_profile(state: &ServerState, id: &str) -> Result<(), String> {
    let path = resolve_optimizer_config();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::json!({ "profile": id });
    std::fs::write(&path, serde_json::to_string_pretty(&body).unwrap_or_default())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    if let Ok(mut g) = state.0.lock() {
        g.optimizer_profile = id.to_string();
    }
    Ok(())
}

const PROFILES_DEFAULT: &OptimizerProfile = &optimizer::PROFILES[0];

/// PERF-03 hysteresis clocks (shared by display + enforcement):
/// returns (below_for_secs, recovered_for_secs).
/// - below: record when we dropped below headroom; clock runs from there.
/// - below→above transition: start the recovery window at now (0s).
/// - above (stable): report time since the recovery window started,
///   bounded to the confirmation window (x4 slack to avoid stale Some).
fn advance_admission_clocks(state: &ServerState, below: bool, now: u64) -> (Option<u64>, Option<u64>) {
    let Ok(mut g) = state.0.lock() else {
        return (None, None);
    };
    match (below, g.admission_below_since.take()) {
        (true, prev) => {
            let start = prev.unwrap_or(now);
            g.admission_below_since = Some(start);
            g.admission_recovered_at = None;
            (Some(now.saturating_sub(start)), None)
        }
        (false, Some(_)) => {
            g.admission_recovered_at = Some(now);
            (None, Some(0))
        }
        (false, None) => {
            let rec = g
                .admission_recovered_at
                .map(|t| now.saturating_sub(t))
                .filter(|s| *s < ADMISSION_RECOVERY_SECS * 4);
            (None, rec)
        }
    }
}

/// PERF-03: admission decision for the CURRENT memory state (no specific
/// model — display/recommendations). Never mutates enforcement state
/// beyond the shared hysteresis clocks + last_admission cache.
fn admission_for_display(state: &ServerState, system: &SystemResources) -> AdmissionDecision {
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let now = epoch_secs();
    let below = system.free_mem_mb < profile.memory_headroom_mb;
    let (below_since, recovered_for) = advance_admission_clocks(state, below, now);
    let decision = admission_decision(system, profile, 0, 0, below_since, recovered_for);
    let prev_action = state
        .0
        .lock()
        .ok()
        .and_then(|g| g.last_admission.as_ref().map(|d| d.action.to_string()));
    if let Ok(mut g) = state.0.lock() {
        g.last_admission = Some(decision.clone());
    }
    // PERF-06 event: emit only on action TRANSITIONS (polls are 2s; the
    // ring would flood without transition gating).
    if prev_action.as_deref() != Some(decision.action) {
        add_event(
            state,
            &format!("memory.{}", decision.action),
            serde_json::json!({ "action": decision.action, "reason": decision.reason, "free_mb": system.free_mem_mb, "pressure": system.pressure }),
        );
    }
    decision
}

/// PERF-04: rebuild residency entries from provider-reported model states
/// (snapshot), preserving last-inference times + pins across refreshes.
/// Provider truth only — a model is never "loaded" from process existence.
fn refresh_residency(state: &ServerState, snap_models: &[ModelRuntime], now: u64) -> Vec<ResidencyEntry> {
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let pinned: std::collections::HashSet<String> = state
        .0
        .lock()
        .map(|g| g.pinned.clone())
        .unwrap_or_default();
    let prev: HashMap<String, ResidencyEntry> = state
        .0
        .lock()
        .map(|g| g.residency.clone())
        .unwrap_or_default();
    let mut out = Vec::new();
    for lm in LOGICAL_MODELS.iter() {
        let provider = snap_models.iter().find(|m| m.model_id == lm.id);
        let loaded = provider.map(|m| m.state == "loaded").unwrap_or(false);
        let instance_id = provider
            .map(|m| m.runtime_instance_id.clone())
            .unwrap_or_else(|| format!("{}:stopped", lm.service));
        let last = prev.get(lm.id).and_then(|e| e.last_inference_at);
        let st = residency_state_for(loaded, last, now, profile);
        // Evictability follows the ACTUAL serving instance, not the logical
        // model's canonical service: qwen4-35b (canonical: llama-router)
        // running on qwen4-standalone is NOT auto-evictable — standalone
        // servers load at startup; eviction there = explicit service stop.
        let evictable = instance_id.starts_with("llama-router:") || instance_id.starts_with("ollama:");
        out.push(ResidencyEntry {
            model_id: lm.id.to_string(),
            instance_id,
            state: st.to_string(),
            last_inference_at: last,
            pinned: pinned.contains(lm.id),
            est_mb: estimate_model_mb(lm.upstream_model),
            evictable,
        });
    }
    // PERF-06 event: residency state TRANSITIONS only (provider-verified).
    for e in &out {
        if let Some(p) = prev.get(&e.model_id) {
            if p.state != e.state {
                add_event(
                    state,
                    &format!("model.{}", e.state),
                    serde_json::json!({ "model": e.model_id, "from": p.state, "to": e.state, "instance": e.instance_id }),
                );
            }
        }
    }
    if let Ok(mut g) = state.0.lock() {
        g.residency = out.iter().map(|e| (e.model_id.clone(), e.clone())).collect();
    }
    out
}

/// PERF-04: record a successful inference (gateway proxy / task completion)
/// so residency recency + eviction freshness checks are truthful.
fn record_inference(state: &ServerState, model_id: &str) {
    if let Ok(mut g) = state.0.lock() {
        if let Some(e) = g.residency.get_mut(model_id) {
            e.last_inference_at = Some(epoch_secs());
            e.state = "active".to_string();
        }
    }
}

/// PERF-04: execute at most one idle eviction per call, through the
/// EXISTING unload paths (router /models/unload; ollama keep_alive 0),
/// then verify with the provider — a failed unload never claims memory
/// was released (spec §12.1). Standalone-loaded models are never touched.
fn run_idle_eviction(state: &ServerState, snap: &RuntimeSnapshot) -> Option<String> {
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let pressure_bad = matches!(snap.system.pressure.as_str(), "high" | "critical")
        || snap.system.free_mem_mb < profile.memory_headroom_mb;
    let heavy = heavy_services(&snap.resources).len();
    let now = epoch_secs();
    let candidates = eviction_candidates(&snap.optimizer.residency, now, profile, pressure_bad, heavy);
    let model_id = candidates.first()?.clone();
    let lm = logical_model(&model_id)?;
    let t0 = epoch_secs();
    let res: Result<(), String> = match lm.service {
        "llama-router" => {
            let ok = sync_http_post_json(
                ROUTER_PORT,
                "/models/unload",
                &serde_json::json!({ "model": lm.upstream_model }),
            );
            if ok {
                // Verify: provider must no longer report it loaded.
                std::thread::sleep(Duration::from_millis(500));
                let still = sync_http_get_json(ROUTER_PORT, "/models")
                    .and_then(|v| models_list_array(&v).cloned())
                    .unwrap_or_default()
                    .iter()
                    .any(|m| {
                        models_list_id(m).as_deref() == Some(lm.upstream_model)
                            && m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded")
                    });
                if still {
                    Err(format!("router still reports {model_id} loaded after unload"))
                } else {
                    Ok(())
                }
            } else {
                Err(format!("router rejected unload for {model_id}"))
            }
        }
        "ollama" => {
            // Documented unload: generate with keep_alive 0.
            let ok = sync_http_post_json(
                11434,
                "/api/generate",
                &serde_json::json!({ "model": lm.upstream_model, "keep_alive": 0 }),
            );
            if ok {
                std::thread::sleep(Duration::from_millis(500));
                let still = sync_http_get_json(11434, "/api/ps")
                    .and_then(|v| v.get("models").and_then(|m| m.as_array().cloned()))
                    .unwrap_or_default()
                    .iter()
                    .any(|m| m.get("name").and_then(|x| x.as_str()) == Some(lm.upstream_model));
                if still {
                    Err(format!("ollama still reports {model_id} loaded after keep_alive=0"))
                } else {
                    Ok(())
                }
            } else {
                Err(format!("ollama rejected keep_alive=0 unload for {model_id}"))
            }
        }
        _ => return None, // not evictable: never auto-stop standalone servers
    };
    if let Ok(mut g) = state.0.lock() {
        g.last_eviction = Some(format!(
            "{} {}: {}",
            if res.is_ok() { "evicted" } else { "eviction failed" },
            model_id,
            match &res {
                Ok(()) => "verified unloaded".to_string(),
                Err(e) => e.clone(),
            }
        ));
    }
    record_operation(state, "evict_idle", lm.service, &model_id, &res, t0);
    push_log(
        state,
        lm.service,
        format!(
            "idle eviction (profile {}): {} — {}",
            profile.id,
            model_id,
            match &res {
                Ok(()) => "verified unloaded".to_string(),
                Err(e) => e.clone(),
            }
        ),
    );
    match &res {
        Ok(()) => add_event(state, "model.evicted", serde_json::json!({ "model": model_id, "service": lm.service, "verified": true })),
        Err(e) => add_event(state, "optimization.failed", serde_json::json!({ "kind": "evict_idle", "model": model_id, "error": e })),
    }
    res.ok()?;
    Some(model_id)
}

fn memory_guard_check(state: &ServerState, service: &str, model: &str) -> Result<(), String> {
    let (_resources, system) = compute_resources(state, false);
    let est = estimate_model_mb(model);
    let credit = resident_credit_mb(service, model, est);
    // PERF-03: admission decision with hysteresis (spec §2.2). Enforces —
    // and never weakens — the existing refuse-at-high/critical semantics;
    // the D-039 budget ceiling and can_afford bands are mirrored inside
    // admission_decision so enforcement and display share one rule set.
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let now = epoch_secs();
    let below = system.free_mem_mb < profile.memory_headroom_mb;
    let (below_since, recovered_for) = advance_admission_clocks(state, below, now);
    let decision = admission_decision(&system, profile, est, credit, below_since, recovered_for);
    if let Ok(mut g) = state.0.lock() {
        g.last_admission = Some(decision.clone());
    }
    match decision.action {
        "deny" => Err(format!("memory guard: {} (model '{model}')", decision.reason)),
        "warn" => {
            push_log(
                state,
                service,
                format!("memory guard warning: {} (model '{model}')", decision.reason),
            );
            Ok(())
        }
        _ => Ok(()),
    }
}

fn enqueue_task(
    state: &ServerState,
    agent: String,
    service: String,
    model: String,
    prompt: String,
    profile: Option<&str>,
) -> Result<TaskRecord, String> {
    let agent = if agent.trim().is_empty() {
        "local-server UI".to_string()
    } else {
        agent
    };
    validate_task_submission(&agent, &service, &model, &prompt)?;
    // M28 permission boundary: every task submission passes the profile gate.
    let actor = authorize_agent_action(profile, "tasks:submit")?;
    if let Some(pid) = profile.map(str::trim).filter(|s| !s.is_empty()) {
        if !actor.modelPreferences.is_empty()
            && !actor.modelPreferences.iter().any(|m| m.model == model)
        {
            return Err(format!(
                "model '{model}' is not in agent profile '{}' modelPreferences",
                actor.id
            ));
        }
    }
    memory_guard_check(state, &service, &model)?;
    let now = epoch_secs();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let record = TaskRecord {
        id: format!("t-{millis}"),
        agent: agent.clone(),
        service: service.clone(),
        model: model.clone(),
        prompt: prompt.clone(),
        status: "queued".to_string(),
        result: String::new(),
        error: String::new(),
        created_at: now,
        started_at: None,
        finished_at: None,
    };
    {
        let mut g = state.0.lock().map_err(|e| e.to_string())?;
        let dup = is_duplicate_task(&g.tasks, &agent, &service, &model, &prompt, now);
        if dup {
            let existing = g
                .tasks
                .iter()
                .rev()
                .find(|t| {
                    matches!(t.status.as_str(), "queued" | "running")
                        && t.agent == agent
                        && t.service == service
                        && t.model == model
                        && t.prompt == prompt
                })
                .cloned();
            if let Some(rec) = existing {
                drop(g);
                push_log(state, &service, format!("duplicate task suppressed: returning existing {}", rec.id));
                return Ok(rec);
            }
        }
        while g.tasks.len() >= 50 {
            match g.tasks.iter().position(|t| {
                !matches!(t.status.as_str(), "queued" | "running")
            }) {
                Some(i) => {
                    g.tasks.remove(i);
                }
                None => break,
            }
        }
        g.tasks.push(record.clone());
    }

    let st = ServerState(Arc::clone(&state.0));
    let id = record.id.clone();
    tauri::async_runtime::spawn(async move {
        patch_task(&st, &id, |rec| {
            if can_transition(&rec.status, "running") {
                rec.status = "running".to_string();
                rec.started_at = Some(epoch_secs());
            }
        });
        let finish = |st: &ServerState, id: &str, status: &str, text: String| {
            patch_task(st, id, |rec| {
                if can_transition(&rec.status, status) {
                    rec.status = status.to_string();
                    rec.finished_at = Some(epoch_secs());
                    if status == "completed" {
                        rec.result = text.chars().take(20000).collect();
                    } else {
                        rec.error = text.chars().take(500).collect();
                    }
                }
            });
        };
        let (url, mut body) = match build_task_request(&service, &model, &prompt) {
            Ok(v) => v,
            Err(e) => return finish(&st, &id, "failed", e),
        };
        // Repo Agent asks are diagnostics, not long generations: cap tokens
        // + timeout so a busy single-server queue can't leave them
        // "running continuously" (duplicate submissions made this worse).
        let req_timeout = if agent == "Repo agent" {
            body["max_tokens"] = serde_json::json!(512);
            Duration::from_secs(120)
        } else {
            Duration::from_secs(300)
        };
        let client = match reqwest::Client::builder()
            .timeout(req_timeout)
            .build()
        {
            Ok(c) => c,
            Err(e) => return finish(&st, &id, "failed", format!("client: {e}")),
        };
        match client.post(&url).json(&body).send().await {
            Ok(res) if res.status().is_success() => match res.json().await {
                Ok(v) => {
                    let text = task_response_text(&service, &v);
                    finish(&st, &id, "completed", text);
                }
                Err(e) => finish(&st, &id, "failed", format!("bad response JSON: {e}")),
            },
            Ok(res) => {
                let status = res.status();
                let text = res.text().await.unwrap_or_default();
                finish(&st, &id, "failed", format!("HTTP {status}: {}", text.chars().take(300).collect::<String>()));
            }
            Err(e) => finish(&st, &id, "failed", format!("request to {url} failed: {e}")),
        }
    });
    Ok(record)
}

#[tauri::command]
async fn submit_task(
    state: State<'_, ServerState>,
    agent: String,
    service: String,
    model: String,
    prompt: String,
    profile: Option<String>,
) -> Result<TaskRecord, String> {
    enqueue_task(&state, agent, service, model, prompt, profile.as_deref())
}

#[tauri::command]
fn list_tasks(state: State<ServerState>) -> Vec<TaskRecord> {
    match state.0.lock() {
        Ok(g) => g.tasks.iter().rev().cloned().collect(),
        Err(_) => vec![],
    }
}

fn cancel_task_inner(state: &ServerState, id: &str) -> Result<(), String> {
    patch_task(state, id, |rec| {
        if can_transition(&rec.status, "cancelled") {
            rec.status = "cancelled".to_string();
            rec.finished_at = Some(epoch_secs());
        }
    });
    Ok(())
}

#[tauri::command]
fn cancel_task(state: State<ServerState>, id: String) -> Result<(), String> {
    cancel_task_inner(&state, &id)
}

#[tauri::command]
fn clear_finished_tasks(state: State<ServerState>) {
    if let Ok(mut g) = state.0.lock() {
        g.tasks
            .retain(|t| matches!(t.status.as_str(), "queued" | "running"));
    }
}

// ---------------------------------------------------------------------------
// Repo-aware debug + help agent (inbuilt). Read-only git inspection plus
// schema-validated diagnostics with fix hints. It never edits repo files:
// fixes are suggestions the user/agent applies through normal task flow.
// ---------------------------------------------------------------------------

fn resolve_repos_json() -> PathBuf {
    if let Ok(p) = std::env::var("REPOS_JSON") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut candidates: Vec<PathBuf> = vec![
        home().join("local-server/config/repos.json"),
        PathBuf::from("config/repos.json"),
        PathBuf::from("../config/repos.json"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..10 {
            if let Some(d) = &dir {
                candidates.push(d.join("config/repos.json"));
                dir = d.parent().map(|p| p.to_path_buf());
            } else {
                break;
            }
        }
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| home().join("local-server/config/repos.json"))
}

fn load_repos() -> Vec<RepoDef> {
    match load_repos_from(&resolve_repos_json()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("local-server: repos registry rejected by central schema: {e}");
            vec![]
        }
    }
}

fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

fn find_repo(id: &str) -> Result<(RepoDef, PathBuf), String> {
    let def = load_repos()
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| format!("unknown repo '{id}' (check config/repos.json)"))?;
    let path = expand_home(&def.path);
    Ok((def, path))
}

fn run_git(path: &Path, args: &[&str]) -> String {
    match Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

fn snapshot_for(def: &RepoDef, path: &Path) -> RepoSnapshot {
    let exists = path.is_dir();
    let is_git = path.join(".git").exists();
    let (branch, dirty_count, dirty_sample, last_commit) = if is_git && exists {
        let status = run_git(path, &["status", "--porcelain"]);
        let lines: Vec<String> = status.lines().map(|s| s.to_string()).collect();
        (
            run_git(path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            lines.len(),
            lines.into_iter().take(10).collect(),
            run_git(path, &["log", "-1", "--format=%h %s (%cs)"]),
        )
    } else {
        (String::new(), 0, vec![], String::new())
    };
    RepoSnapshot {
        id: def.id.clone(),
        name: def.name.clone(),
        path: path.display().to_string(),
        exists,
        is_git,
        branch,
        dirty_count,
        dirty_sample,
        last_commit,
        ports: def
            .related_ports
            .iter()
            .map(|port| PortState { port: *port, online: tcp_probe(*port) })
            .collect(),
    }
}

#[tauri::command]
fn list_repos() -> Vec<RepoInfo> {
    load_repos()
        .iter()
        .map(|d| RepoInfo {
            id: d.id.clone(),
            name: d.name.clone(),
            path: expand_home(&d.path).display().to_string(),
            description: d.description.clone(),
            related_ports: d.related_ports.clone(),
        })
        .collect()
}

#[tauri::command]
fn repo_snapshot(id: String) -> Result<RepoSnapshot, String> {
    // M28: repo filesystem reads pass the profile permission gate.
    authorize_agent_action(None, "filesystem:read")?;
    let (def, path) = find_repo(&id)?;
    Ok(snapshot_for(&def, &path))
}

#[tauri::command]
fn debug_repo(state: State<ServerState>, id: String) -> Result<DebugReport, String> {
    debug_repo_inner(&state, &id)
}

fn debug_repo_inner(state: &ServerState, id: &str) -> Result<DebugReport, String> {
    authorize_agent_action(None, "filesystem:read")?;
    let (def, path) = find_repo(id)?;
    let snap = snapshot_for(&def, &path);
    let mut checks: Vec<DebugCheck> = Vec::new();
    let mut push = |name: &str, status: &str, detail: String, fix: &str| {
        checks.push(DebugCheck {
            name: name.to_string(),
            status: status.to_string(),
            detail,
            fix: fix.to_string(),
        });
    };

    if snap.exists {
        push("path", "ok", snap.path.clone(), "");
    } else {
        push("path", "fail", format!("missing: {}", snap.path), "Fix path in config/repos.json or restore/move the repo there.");
    }
    if snap.is_git {
        push("git", "ok", format!("branch {}", snap.branch), "");
    } else {
        push("git", "warn", "not a git repository".to_string(), "Run `git init` in the repo if you want repo-aware snapshots.");
    }
    if snap.dirty_count == 0 {
        push("working tree", "ok", "clean".to_string(), "");
    } else {
        push(
            "working tree",
            "warn",
            format!("{} uncommitted change(s): {}", snap.dirty_count, snap.dirty_sample.join(", ")),
            "Review with `git -C <repo> status`, then commit or stash (repo agent never edits/commits for you).",
        );
    }
    for rel in &def.expect_paths {
        let p = path.join(rel);
        if p.exists() {
            push(&format!("expect {rel}"), "ok", "present".to_string(), "");
        } else {
            push(
                &format!("expect {rel}"),
                "fail",
                "missing".to_string(),
                "Restore/move the expected files, or update expect_paths in config/repos.json.",
            );
        }
    }
    for ps in &snap.ports {
        if ps.online {
            push(&format!("port :{}", ps.port), "ok", "listening".to_string(), "");
        } else {
            push(
                &format!("port :{}", ps.port),
                "warn",
                "offline".to_string(),
                "Start this server from the All local servers section above (or its own terminal).",
            );
        }
    }
    // Central schema + registries sanity (same for every repo).
    let schema_path = home().join("local-server/config/schema.json");
    let schema_ok = std::fs::read_to_string(&schema_path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some();
    let svc = load_services_from(&resolve_services_json());
    let repos_ok = load_repos_from(&resolve_repos_json()).is_ok();
    match (schema_ok, svc.as_ref().map(|v| v.len()), repos_ok) {
        (true, Ok(n), true) => push(
            "central schema",
            "ok",
            format!("schema.json valid; services={n}; repos valid"),
            "",
        ),
        _ => push(
            "central schema",
            "fail",
            format!("schema={schema_ok} services={svc:?} repos={repos_ok}"),
            "Fix config/schema.json, config/services.json or config/repos.json against the central schema (see README).",
        ),
    }

    // T-014: machine-level immediate handling (verified facts + fix hints)
    // so the repo agent's debug output covers the live machine, not just
    // the repo: 3s swap sample, top consumer, gateway health, wired limit.
    let (resources, system) = compute_resources(state, true);
    let swap_a = parse_vm_swapins(&run_capture("vm_stat", &[]));
    std::thread::sleep(Duration::from_secs(3));
    let swap_b = parse_vm_swapins(&run_capture("vm_stat", &[]));
    let top = resources
        .iter()
        .filter(|r| r.online)
        .max_by(|a, b| a.mem_mb.partial_cmp(&b.mem_mb).unwrap_or(std::cmp::Ordering::Equal));
    let machine = memory_checks(
        system.free_mem_mb,
        &system.pressure,
        swap_b.saturating_sub(swap_a),
        3,
        top.map(|r| r.id.as_str()).unwrap_or("none"),
        top.map(|r| r.managed).unwrap_or(false),
        top.map(|r| r.mem_mb).unwrap_or(0.0),
        sync_http_ok(8090, "/health"),
        system.wired_ok,
        &system.wired_limit_mb,
    );

    Ok(DebugReport {
        repo_id: id.to_string(),
        checks,
        machine,
    })
}

// ---------------------------------------------------------------------------
// Dynamic resource usage: one ps + one lsof snapshot per call, attributed
// per service (managed child pid, else the pid listening on its port),
// summed over the process subtree (e.g. Ollama + its model runner).
// ---------------------------------------------------------------------------

fn run_capture(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default()
}

fn compute_system_resources(wired_mb: &str, state: &ServerState) -> SystemResources {
    let total_mem_mb: u64 = run_capture("sysctl", &["-n", "hw.memsize"])
        .trim()
        .parse::<u64>()
        .map(|b| b / 1048576)
        .unwrap_or(0);
    let page_size: u64 = run_capture("sysctl", &["-n", "hw.pagesize"])
        .trim()
        .parse()
        .unwrap_or(16384);
    // used = active + wired + compressor-occupied (not quickly reclaimable)
    // available = free + inactive + speculative + purgeable (reclaimable)
    let (mut used_pages, mut avail_pages, mut compressed_pages) = (0u64, 0u64, 0u64);
    for line in run_capture("vm_stat", &[]).lines() {
        let key = line.split(':').next().unwrap_or("").trim();
        let n = line
            .split(':')
            .nth(1)
            .and_then(|v| v.trim().trim_end_matches('.').parse::<u64>().ok());
        let Some(n) = n else { continue };
        match key {
            "Pages active" | "Pages wired down" => used_pages += n,
            "Pages occupied by compressor" => {
                used_pages += n;
                compressed_pages = n;
            }
            "Pages free" | "Pages inactive" | "Pages speculative" | "Pages purgeable" => avail_pages += n,
            _ => {}
        }
    }
    let free_mem_mb = avail_pages * page_size / 1048576;
    let (_, swap_used_mb) = parse_swapusage(&run_capture("sysctl", &["vm.swapusage"]));
    let rates = state
        .0
        .lock()
        .map(|g| (g.telemetry_swap_in_per_sec, g.telemetry_swap_out_per_sec))
        .unwrap_or((0.0, 0.0));
    SystemResources {
        total_mem_mb,
        used_mem_mb: used_pages * page_size / 1048576,
        free_mem_mb,
        pressure: pressure_level(free_mem_mb).to_string(),
        wired_limit_mb: wired_mb.to_string(),
        wired_ok: wired_mb == WIRED_TARGET_MB,
        compressed_mb: compressed_pages * page_size / 1048576,
        swap_used_mb: swap_used_mb.round() as u64,
        swap_in_per_sec: rates.0,
        swap_out_per_sec: rates.1,
        gpu_metrics_available: false,
    }
}

fn footprint_mb_cached(state: &ServerState, pid: u32) -> Option<f64> {
    let now = epoch_secs();
    if let Ok(g) = state.0.lock() {
        if let Some((ts, v)) = g.footprint_cache.get(&pid) {
            if now.saturating_sub(*ts) < 10 {
                return Some(*v);
            }
        }
    }
    let text = run_capture("footprint", &[&pid.to_string()]);
    let v = parse_footprint_mb(&text)?;
    if let Ok(mut g) = state.0.lock() {
        g.footprint_cache.insert(pid, (now, v));
    }
    Some(v)
}

fn compute_resources(state: &ServerState, with_footprint: bool) -> (Vec<ResourceUsage>, SystemResources) {
    let rows = parse_ps_output(&run_capture("ps", &["-axo", "pid=,ppid=,%cpu=,rss="]));
    let port_pids = parse_lsof_port_pids(&run_capture("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"]));
    let cmdlines: std::collections::HashMap<u32, String> =
        run_capture("ps", &["-axo", "pid=,command="])
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                let (pid_s, cmd) = line.split_once(char::is_whitespace)?;
                Some((pid_s.parse::<u32>().ok()?, cmd.trim().to_string()))
            })
            .collect();
    // Supervised children count only while alive — try_wait also reaps
    // zombies, which ps still lists and which must never read as running.
    let children: std::collections::HashMap<String, u32> = match state.0.lock() {
        Ok(mut g) => g
            .children
            .iter_mut()
            .filter_map(|(id, c)| {
                if child_alive(c) {
                    Some((id.clone(), c.id()))
                } else {
                    None
                }
            })
            .collect(),
        Err(_) => std::collections::HashMap::new(),
    };
    let wired_mb = run_capture("sysctl", &["-n", "iogpu.wired_limit_mb"]);
    let system = compute_system_resources(wired_mb.trim(), state);
    let alive_pids: std::collections::HashSet<u32> = rows.iter().map(|r| r.pid).collect();
    // One pid => one service identity (D-038/D-047): a router-mode model
    // child must not also be discovered by a standalone service whose
    // marker matches the same model path.
    let mut attributed: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let recovered_map: std::collections::HashMap<String, u32> =
        state.0.lock().map(|g| g.recovered.clone()).unwrap_or_default();
    let resources = load_services()
        .iter()
        .map(|def| {
            let port_pid = port_pids.get(&def.port).copied();
            // A supervised pid counts only while alive in this ps
            // snapshot — a dead child's pid must never claim a port an
            // external process has since taken (D-038).
            let child_pid = children
                .get(&def.id)
                .copied()
                .filter(|p| alive_pids.contains(p));
            let port_identity_pid = match port_pid {
                // Identity check for agent servers: a port occupant is
                // only this service if its cmdline matches the marker
                // (else it's a sibling service on the same port, e.g.
                // standalone Bonsai on :8080 is not the router).
                Some(p) if def.agent_server => {
                    let cmd = cmdlines.get(&p).map(|s| s.as_str()).unwrap_or("");
                    if process_matches(&def.id, cmd) {
                        Some(p)
                    } else {
                        None
                    }
                }
                other => other,
            };
            let pid = match child_pid.or(port_identity_pid) {
                Some(p) => Some(p),
                // Pre-bind discovery: a starting server whose model is
                // still loading/fetching has no listening socket yet —
                // find it by cmdline identity (never pid alone), so it
                // reports running/unhealthy instead of stopped. Requires
                // the real llama-server/ollama executable: a shell whose
                // command text mentions the model path must never match.
                None if def.agent_server => {
                    let exe = expected_exe_substr(&def.id).unwrap_or("");
                    cmdlines
                        .iter()
                        .filter(|(_, cmd)| {
                            process_matches(&def.id, cmd) && cmdline_exe_matches(cmd, exe)
                        })
                        .map(|(p, _)| *p)
                        .min()
                }
                other => other,
            };
            // Router-mode launcher (--models-preset) is a token proxy with
            // no model memory; the model server is its CHILD. Attribute
            // CPU/memory to the child or the router reads as a low-residency
            // false positive while a model is actually resident (KI-030).
            let control_pid = pid;
            let pid = pid.and_then(|p| {
                let cmd = cmdlines.get(&p).map(|s| s.as_str()).unwrap_or("");
                if cmd.contains("--models-preset") {
                    Some(serving_child_of(p).unwrap_or(p))
                } else {
                    Some(p)
                }
            });
            // One pid => one service: first resolved service wins. When the
            // identity is dropped here, BOTH pids go — a stopped service must
            // never display a pid.
            let pid = pid.filter(|p| attributed.insert(*p));
            let control_pid = if pid.is_some() { control_pid } else { None };
            let (cpu, rss_kb) = pid.map(|p| subtree_usage(&rows, p)).unwrap_or((0.0, 0));
            let subtree_mb = rss_kb as f64 / 1024.0;
            // Agent servers: phys footprint via `footprint` (Metal/malloc
            // allocations invisible to ps RSS — Bonsai: RSS ~161 MB vs
            // footprint 9206 MB), root footprint replaces root RSS,
            // descendant RSS (Ollama runner) still added.
            let mem_mb = if with_footprint && def.agent_server {
                match pid {
                    Some(p) => {
                        let root_rss_mb = rows
                            .iter()
                            .find(|r| r.pid == p)
                            .map(|r| r.rss_kb as f64 / 1024.0)
                            .unwrap_or(0.0);
                        match footprint_mb_cached(state, p) {
                            Some(fp) => fp + (subtree_mb - root_rss_mb).max(0.0),
                            None => subtree_mb,
                        }
                    }
                    None => 0.0,
                }
            } else {
                subtree_mb
            };
            // App-controllable = live spawn child, or a recovered pid that
            // still matches the identity-verified process. Ollama's
            // LaunchAgent is deliberately excluded (see ResourceUsage).
            let controllable = controllable_for(
                child_pid.is_some(),
                &def.id,
                recovered_map.get(&def.id).copied(),
                pid,
                pid.map(|p| alive_pids.contains(&p)).unwrap_or(false),
            );
            ResourceUsage {
                id: def.id.clone(),
                name: def.name.clone(),
                port: def.port,
                control: def.control.clone(),
                pid,
                control_pid,
                cpu_percent: (cpu * 10.0).round() / 10.0,
                mem_mb: (mem_mb * 10.0).round() / 10.0,
                rss_mb: (subtree_mb * 10.0).round() / 10.0,
                online: pid.is_some(),
                managed: child_pid.is_some(),
                controllable,
            }
        })
        .collect();
    (resources, system)
}

// ---------------------------------------------------------------------------
// Backend API server + RBAC (loopback only). This app doubles as the hub
// backend: a separate frontend (GET / dashboard, or any static host) talks
// to it over HTTP. Roles: viewer < operator < admin (see model.rs).
// Tokens come from LOCAL_SERVER_*_TOKEN env vars; unset = loopback dev mode
// (full local admin, explicitly reported by /health and api_status).
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ApiStatus {
    running: bool,
    port: u16,
    rbac_enabled: bool,
}

fn preset_meta(id: &str) -> (u64, &'static str) {
    match id {
        "bonsai-27b" => (65536, "Ternary-Bonsai-2 27B · PQ2_0 · vision (mmproj)"),
        "bonsai-2b" => (65536, "Ternary-Bonsai-2 2B · PQ2_0 · fast"),
        "qwen4-35b" => (65536, "Qwen4 35B A3B · UD-IQ2_XS · MTP speculative"),
        _ => (0, ""),
    }
}

fn sync_http_ok(port: u16, path: &str) -> bool {
    // Ready means HTTP 200 specifically: llama-server answers 503 while
    // the model is still loading, which must not count as healthy/ready.
    for raw in [format!("{HOST}:{port}"), format!("[::1]:{port}")] {
        let Ok(addr) = raw.parse::<SocketAddr>() else { continue };
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else { continue };
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        if stream.write_all(req.as_bytes()).is_ok() {
            let mut buf = [0u8; 128];
            if let Ok(n) = stream.read(&mut buf) {
                let resp = String::from_utf8_lossy(&buf[..n]);
                if resp.starts_with("HTTP/") && resp.split_whitespace().nth(1) == Some("200") {
                    return true;
                }
            }
        }
    }
    false
}

fn openai_error(message: &str, code: &str) -> serde_json::Value {
    serde_json::json!({ "error": { "message": message, "type": "invalid_request_error", "code": code } })
}

fn decode_chunked(data: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::new();
    let mut rest = data;
    loop {
        let Some(nl) = rest.iter().position(|b| *b == b'\n') else { break };
        let size_str = String::from_utf8_lossy(&rest[..nl])
            .trim()
            .trim_end_matches('\r')
            .split(';')
            .next()
            .unwrap_or("0")
            .trim()
            .to_string();
        let Ok(size) = usize::from_str_radix(&size_str, 16) else { break };
        if size == 0 {
            break;
        }
        let start = nl + 1;
        let end = (start + size).min(rest.len());
        out.extend_from_slice(&rest[start..end]);
        let mut consumed = end;
        if rest.get(consumed) == Some(&b'\r') {
            consumed += 1;
        }
        if rest.get(consumed) == Some(&b'\n') {
            consumed += 1;
        }
        if consumed >= rest.len() {
            break;
        }
        rest = &rest[consumed..];
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Synchronous upstream POST for the gateway proxy: returns (status, body).
/// Gateway forces `stream:false` upstream and relays the complete response
/// (streaming passthrough is a Phase-4 refinement, documented honestly).
fn sync_http_post_body(port: u16, path: &str, body: &serde_json::Value) -> Result<(u16, String), String> {
    let addr: SocketAddr = format!("{HOST}:{port}")
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e: std::io::Error| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(300)))
        .map_err(|e: std::io::Error| e.to_string())?;
    let payload = serde_json::to_string(body).unwrap_or_default();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw: Vec<u8> = Vec::new();
    stream
        .take(20_000_000)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response (no header terminator)".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(502);
    let body_bytes = &raw[split + 4..];
    let body = if head.to_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked(body_bytes)
    } else {
        String::from_utf8_lossy(body_bytes).to_string()
    };
    Ok((status, body))
}

// ---------------------------------------------------------------------------
// PERF-08: inference scheduler (bounded heavy concurrency + FIFO queue) and
// gateway SSE streaming passthrough (KI-018 gap). tiny_http 0.12 streams a
// `Response::new(..., data_length: None, ...)` reader with chunked encoding,
// so SSE chunks reach the client as they are produced; client disconnect
// cancels the pump, which drops the upstream connection (llama-server then
// aborts the generation).
// ---------------------------------------------------------------------------

/// Heavy-slot guard: releases the slot on drop (any exit path).
struct SlotGuard {
    state: ServerState,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.state.0.lock() {
            g.heavy_active = g.heavy_active.saturating_sub(1);
        }
    }
}

/// Acquire a heavy inference slot: immediate when under the profile's
/// concurrency limit, otherwise a bounded FIFO wait (30s), otherwise a
/// structured 503 overload — never unbounded waiting (spec §7.3).
fn acquire_heavy_slot(state: &ServerState, cap: usize, model: &str) -> Result<SlotGuard, (u16, String)> {
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let max = profile.heavy_inference_concurrency as usize;
    let my_seq;
    {
        let mut g = state.0.lock().map_err(|_| (500u16, "state lock failed".to_string()))?;
        g.heavy_seq += 1;
        my_seq = g.heavy_seq;
        match scheduler_decision(g.heavy_active, g.heavy_queue.len(), cap, max) {
            "acquire" => {
                g.heavy_active += 1;
                return Ok(SlotGuard { state: ServerState(Arc::clone(&state.0)) });
            }
            "enqueue" => g.heavy_queue.push_back((my_seq, model.to_string())),
            _ => {
                add_event(
                    state,
                    "scheduler.overload",
                    serde_json::json!({ "model": model, "reason": "queue_full", "queued": g.heavy_queue.len() }),
                );
                return Err((
                    503,
                    format!("inference queue full ({} waiting) — retry shortly", g.heavy_queue.len()),
                ));
            }
        }
    }
    let deadline = epoch_secs() + 30;
    loop {
        std::thread::sleep(Duration::from_millis(250));
        if epoch_secs() >= deadline {
            if let Ok(mut g) = state.0.lock() {
                g.heavy_queue.retain(|(s, _)| *s != my_seq);
            }
            add_event(state, "scheduler.overload", serde_json::json!({ "model": model, "reason": "wait_timeout" }));
            return Err((
                503,
                "inference slot wait timed out (30s) — server busy; retry shortly".to_string(),
            ));
        }
        let mut g = match state.0.lock() {
            Ok(g) => g,
            Err(_) => continue,
        };
        if let Some(front) = g.heavy_queue.front() {
            if front.0 == my_seq && g.heavy_active < max {
                g.heavy_queue.pop_front();
                g.heavy_active += 1;
                return Ok(SlotGuard { state: ServerState(Arc::clone(&state.0)) });
            }
        }
    }
}

/// Pump upstream SSE bytes into the response channel until EOF or cancel
/// (client disconnect). Dropping the stream on cancel aborts generation.
/// `rewrite` = (upstream model id, logical id): complete SSE events get the
/// literal model-id replacement so upstream file paths never leak to
/// agents through streamed chunks (D-018/KI-023 extended to streaming).
fn sse_pump(
    mut upstream: TcpStream,
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    cancel: Arc<AtomicBool>,
    rewrite: Option<(String, String)>,
) {
    let mut buf = [0u8; 8192];
    let mut acc: Vec<u8> = Vec::new();
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        match upstream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                acc.extend_from_slice(&buf[..n]);
                // Emit whole events (boundary \n\n) with the model rewrite.
                while let Some(pos) = acc.windows(2).position(|w| w == b"\n\n") {
                    let event: Vec<u8> = acc.drain(..pos + 2).collect();
                    let bytes = match &rewrite {
                        Some((from, to)) => String::from_utf8_lossy(&event)
                            .replace(from.as_str(), to.as_str())
                            .into_bytes(),
                        None => event,
                    };
                    if tx.send(bytes).is_err() {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
    // Flush any trailing partial event (with rewrite applied).
    if !acc.is_empty() {
        let bytes = match &rewrite {
            Some((from, to)) => String::from_utf8_lossy(&acc)
                .replace(from.as_str(), to.as_str())
                .into_bytes(),
            None => acc,
        };
        let _ = tx.send(bytes);
    }
    let _ = tx.send(Vec::new()); // EOF sentinel
}

/// Read adapter over the pump channel; a disconnected client (recv error)
/// sets the cancel flag so the pump drops the upstream connection.
struct SseReader {
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
    cancel: Arc<AtomicBool>,
    pending: Vec<u8>,
    done: bool,
}

impl std::io::Read for SseReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.pending.is_empty() {
            match self.rx.recv() {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        self.done = true;
                        return Ok(0);
                    }
                    self.pending = chunk;
                }
                Err(_) => {
                    self.cancel.store(true, Ordering::SeqCst);
                    self.done = true;
                    return Ok(0);
                }
            }
        }
        let n = self.pending.len().min(buf.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

/// POST to an upstream and return (status, stream positioned after the
/// response headers) — the body is then streamed incrementally.
fn sync_http_post_stream(port: u16, path: &str, body: &serde_json::Value) -> Result<(u16, TcpStream), String> {
    let addr: SocketAddr = format!("{HOST}:{port}")
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e: std::io::Error| e.to_string())?;
    let payload = serde_json::to_string(body).unwrap_or_default();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut head: Vec<u8> = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 8192 {
        stream
            .read_exact(&mut byte)
            .map_err(|e: std::io::Error| e.to_string())?;
        head.push(byte[0]);
    }
    let head_s = String::from_utf8_lossy(&head).to_string();
    let status: u16 = head_s
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(502);
    Ok((status, stream))
}

// ---------------------------------------------------------------------------
// PERF-10/11/12: benchmarks, outcome ring, collective sequential runner.
// ---------------------------------------------------------------------------

fn benchmarks_path() -> PathBuf {
    home().join("Library/Application Support/local-server/benchmarks.json")
}

fn ensure_benchmarks_loaded(state: &ServerState) {
    if let Ok(g) = state.0.lock() {
        if g.benchmarks_loaded {
            return;
        }
    }
    let recs: Vec<BenchmarkRecord> = std::fs::read_to_string(benchmarks_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if let Ok(mut g) = state.0.lock() {
        if !g.benchmarks_loaded {
            g.benchmarks = recs;
            g.benchmarks_loaded = true;
        }
    }
}

fn save_benchmarks(state: &ServerState) {
    let snap = state.0.lock().map(|g| g.benchmarks.clone()).unwrap_or_default();
    let path = benchmarks_path();
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(text) = serde_json::to_string_pretty(&snap) {
        let _ = std::fs::write(&path, text);
    }
}

fn record_outcome(state: &ServerState, model: &str, ok: bool, tok_s: Option<f64>, ttft_ms: Option<u64>) {
    if let Ok(mut g) = state.0.lock() {
        g.outcomes.push_back(ModelOutcome {
            model_id: model.to_string(),
            at: epoch_secs(),
            ok,
            gen_tok_s: tok_s,
            ttft_ms,
        });
        while g.outcomes.len() > 500 {
            g.outcomes.pop_front();
        }
    }
}

/// Router mode (--models-preset) is a launcher: the model server runs as a
/// CHILD llama-server process. Return that child's pid (None if the router
/// has no model child yet — e.g. nothing loaded).
fn serving_child_of(parent: u32) -> Option<u32> {
    let rows = run_capture("ps", &["-axo", "pid=,ppid=,command="]);
    for line in rows.lines() {
        let mut it = line.split_whitespace();
        let pid_s = it.next();
        let ppid_s = it.next();
        let rest = it.collect::<Vec<_>>().join(" ");
        if ppid_s == Some(parent.to_string().as_str()) && rest.contains("llama-server") {
            if let Some(p) = pid_s.and_then(|p| p.parse::<u32>().ok()) {
                return Some(p);
            }
        }
    }
    None
}

fn serving_pid_for(port: u16) -> Option<u32> {
    if port == 11434 {
        // Ollama serves via a separate runner process (llama-server under
        // Ollama.app resources); the :11434 listener is just the API front.
        let out = run_capture("ps", &["-axo", "pid=,command="]);
        return out
            .lines()
            .find(|l| l.contains("Resources/llama-server"))
            .and_then(|l| l.split_whitespace().next())
            .and_then(|p| p.parse().ok());
    }
    let listener = port_listener_pid(port)?;
    let cmd = run_capture("ps", &["-o", "command=", "-p", &listener.to_string()]);
    if cmd.contains("--models-preset") {
        return serving_child_of(listener).or(Some(listener));
    }
    Some(listener)
}

fn peak_footprint_of(port: u16) -> Option<f64> {
    let pid = serving_pid_for(port)?;
    parse_footprint_mb(&run_capture("footprint", &[&pid.to_string()]))
}

fn peak_rss_of(port: u16) -> Option<f64> {
    let pid = serving_pid_for(port)?;
    let out = run_capture("ps", &["-o", "rss=", "-p", &pid.to_string()]);
    out.trim().parse::<f64>().ok().map(|kb| (kb / 1024.0 * 10.0).round() / 10.0)
}

/// PERF-10: one controlled benchmark run (spec §13): scheduler wait, load
/// time (router only — ollama loads inside the first request, reported
/// honestly as None), TTFT, generation tok/s, peak footprint/RSS, usage.
fn run_benchmark(state: &ServerState, model: &str, prompt: &str, max_tokens: u64) -> Result<BenchmarkRecord, String> {
    let lm = logical_model(model).ok_or_else(|| format!("404: unknown model '{model}'"))?;
    let port = gateway_port_for(lm);
    ensure_benchmarks_loaded(state);
    let heavy = estimate_model_mb(lm.upstream_model) >= 6000;
    let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
    let wait_start = std::time::Instant::now();
    let _slot = if heavy {
        match acquire_heavy_slot(state, profile.gateway_queue as usize, lm.id) {
            Ok(g) => Some(g),
            Err((code, msg)) => return Err(format!("{code}: {msg}")),
        }
    } else {
        None
    };
    let queue_wait_ms = wait_start.elapsed().as_millis() as u64;
    let is_loaded = |m_id: &str| -> bool {
        if lm.service == "ollama" {
            // Ollama: /v1/models lists everything installed; /api/ps lists
            // what is actually loaded in a runner.
            return sync_http_get_json(11434, "/api/ps")
                .and_then(|v| v.get("models").and_then(|m| m.as_array().cloned()))
                .unwrap_or_default()
                .iter()
                .any(|m| m.get("name").and_then(|x| x.as_str()) == Some(m_id));
        }
        sync_http_get_json(port, "/models")
            .and_then(|v| models_list_array(&v).cloned())
            .unwrap_or_default()
            .iter()
            .any(|m| {
                models_list_id(m).as_deref() == Some(m_id)
                    // Standalone servers list their single model without a
                    // status field: listed = loaded. Routers carry status.
                    && m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str())
                        .map(|v| v == "loaded")
                        .unwrap_or(true)
            })
    };
    let mut load_secs: Option<f64> = None;
    if !is_loaded(lm.upstream_model) && lm.service != "ollama" {
        let has_status_field = sync_http_get_json(port, "/models")
            .and_then(|v| models_list_array(&v).cloned())
            .unwrap_or_default()
            .iter()
            .any(|m| m.get("status").is_some());
        if has_status_field {
            // Router-style: explicit load endpoint.
            let lt = std::time::Instant::now();
            if !sync_http_post_json(port, "/models/load", &serde_json::json!({ "model": lm.upstream_model })) {
                return Err(format!("router refused load for {model}"));
            }
            for _ in 0..240 {
                std::thread::sleep(Duration::from_millis(500));
                if is_loaded(lm.upstream_model) {
                    load_secs = Some(lt.elapsed().as_secs_f64());
                    break;
                }
            }
            if load_secs.is_none() {
                return Err(format!("model {model} did not load within 120s"));
            }
        } else {
            return Err(format!(
                "model '{model}' is served by a standalone instance that is not serving it — start/restart the instance first"
            ));
        }
    }
    let body = serde_json::json!({
        "model": lm.upstream_model,
        "messages": [ { "role": "user", "content": prompt } ],
        "max_tokens": max_tokens,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    let (code, mut stream) = sync_http_post_stream(port, "/v1/chat/completions", &body)?;
    if code != 200 {
        let mut err_body = String::new();
        let _ = stream.read_to_string(&mut err_body);
        record_outcome(state, lm.id, false, None, None);
        return Err(format!(
            "upstream HTTP {code}: {}",
            err_body.chars().take(200).collect::<String>()
        ));
    }
    let gen_start = std::time::Instant::now();
    let mut acc = String::new();
    let mut buf = [0u8; 8192];
    let mut ttft_ms: Option<u64> = None;
    let mut peak_fp = peak_footprint_of(port);
    let mut peak_rss = peak_rss_of(port);
    let mut mid_sampled = false;
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if ttft_ms.is_none() {
                    ttft_ms = Some(gen_start.elapsed().as_millis() as u64);
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                if !mid_sampled && acc.len() > 2048 {
                    mid_sampled = true;
                    if let Some(p) = peak_footprint_of(port) {
                        peak_fp = Some(peak_fp.map(|x| x.max(p)).unwrap_or(p));
                    }
                    if let Some(r) = peak_rss_of(port) {
                        peak_rss = Some(peak_rss.map(|x| x.max(r)).unwrap_or(r));
                    }
                }
            }
            Err(_) => break,
        }
    }
    let total_secs = gen_start.elapsed().as_secs_f64();
    if let Some(p) = peak_footprint_of(port) {
        peak_fp = Some(peak_fp.map(|x| x.max(p)).unwrap_or(p));
    }
    if let Some(r) = peak_rss_of(port) {
        peak_rss = Some(peak_rss.map(|x| x.max(r)).unwrap_or(r));
    }
    let mut completion_tokens: u64 = 0;
    let mut prompt_tokens: u64 = 0;
    for line in acc.lines() {
        let payload = line.trim().strip_prefix("data: ").unwrap_or("");
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
            if let Some(u) = v.get("usage") {
                completion_tokens = u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(completion_tokens);
                prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(prompt_tokens);
            }
        }
    }
    // Ollama's OpenAI-compat stream omits usage even with stream_options:
    // one extra non-stream pass measures throughput honestly (controlled
    // sequential benchmark; correctness over saving one generation).
    let mut usage_secs: Option<f64> = None;
    if completion_tokens == 0 && lm.service == "ollama" {
        let body2 = serde_json::json!({
            "model": lm.upstream_model,
            "messages": [ { "role": "user", "content": prompt } ],
            "max_tokens": max_tokens,
            "stream": false,
        });
        let t2 = std::time::Instant::now();
        if let Ok((code2, resp2)) = sync_http_post_body(11434, "/v1/chat/completions", &body2) {
            if code2 == 200 {
                usage_secs = Some(t2.elapsed().as_secs_f64());
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&resp2) {
                    if let Some(u) = v.get("usage") {
                        completion_tokens = u.get("completion_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                        prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                    }
                }
            }
        }
    }
    let gen_secs = usage_secs
        .unwrap_or_else(|| (total_secs - ttft_ms.map(|t| t as f64 / 1000.0).unwrap_or(0.0)).max(0.001));
    let gen_tok_s = if completion_tokens > 0 {
        Some((completion_tokens as f64 / gen_secs * 10.0).round() / 10.0)
    } else {
        None
    };
    let rec = BenchmarkRecord {
        model_id: lm.id.to_string(),
        at: epoch_secs(),
        ok: true,
        load_secs,
        ttft_ms,
        gen_tok_s,
        peak_footprint_mb: peak_fp,
        peak_rss_mb: peak_rss,
        queue_wait_ms,
        prompt_tokens,
        completion_tokens,
        total_secs,
        error: String::new(),
    };
    if let Ok(mut g) = state.0.lock() {
        g.benchmarks.push(rec.clone());
        while g.benchmarks.len() > 200 {
            g.benchmarks.remove(0);
        }
    }
    save_benchmarks(state);
    record_outcome(state, lm.id, true, gen_tok_s, ttft_ms);
    add_event(
        state,
        "benchmark.completed",
        serde_json::json!({ "model": lm.id, "ttft_ms": ttft_ms, "gen_tok_s": gen_tok_s, "load_secs": load_secs }),
    );
    Ok(rec)
}

/// PERF-11: sequential collective execution (spec §7.5): plan from the
/// reconciled snapshot, unload+verify between heavy stages where the
/// provider allows, admission-gate every stage, record outcomes + events.
fn collective_run(state: &ServerState, stages: &[CollectiveStageReq], mode: &str) -> Result<serde_json::Value, String> {
    let snap = reconcile_runtime(state);
    let loaded: Vec<String> = snap
        .models
        .iter()
        .filter(|m| m.state == "loaded")
        .map(|m| m.model_id.clone())
        .collect();
    let unloadable: Vec<String> = snap
        .models
        .iter()
        .filter(|m| m.state == "loaded")
        .filter(|m| m.runtime_instance_id.starts_with("llama-router:") || m.runtime_instance_id.starts_with("ollama:"))
        .map(|m| m.model_id.clone())
        .collect();
    let plan = collective_plan(stages, mode, &loaded, &unloadable);
    let mut results = Vec::new();
    let mut prev: Option<String> = None;
    for (i, step) in plan.iter().enumerate() {
        if step.action == "reject" {
            return Err(format!("400: stage {i}: {}", step.reason));
        }
        if step.action == "run_after_unload" {
            if let Some(p) = &prev {
                let plm = logical_model(p).ok_or_else(|| format!("unknown model {p}"))?;
                let pport = gateway_port_for(plm);
                let ok = match plm.service {
                    "llama-router" => sync_http_post_json(pport, "/models/unload", &serde_json::json!({ "model": plm.upstream_model })),
                    "ollama" => sync_http_post_json(11434, "/api/generate", &serde_json::json!({ "model": plm.upstream_model, "keep_alive": 0 })),
                    _ => false, // standalone: never auto-stopped between stages
                };
                if !ok {
                    return Err(format!("500: could not unload '{p}' between stages"));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        let lm = logical_model(&step.model).ok_or_else(|| format!("unknown model {}", step.model))?;
        let (_res, system) = compute_resources(state, false);
        let est = estimate_model_mb(lm.upstream_model);
        let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
        // Admission gates NEW loads only: a stage whose model is already
        // resident needs no allocation decision (pressure must not block
        // re-using what is already paid for).
        if !loaded.contains(&step.model) {
            let credit = resident_credit_mb(lm.service, lm.id, est);
            let decision = admission_decision(&system, profile, est, credit, None, None);
            if decision.action == "deny" {
                return Err(format!("503: stage {i} blocked: {}", decision.reason));
            }
        }
        let t0 = std::time::Instant::now();
        let path = if lm.embeddings && !lm.chat { "/v1/embeddings" } else { "/v1/chat/completions" };
        let body = if lm.embeddings && !lm.chat {
            // Ollama embeddings take `prompt`, not chat messages.
            serde_json::json!({ "model": lm.upstream_model, "input": stages[i].prompt })
        } else {
            serde_json::json!({
                "model": lm.upstream_model,
                "messages": [ { "role": "user", "content": stages[i].prompt } ],
                "max_tokens": stages[i].max_tokens,
                "stream": false,
            })
        };
        let (code, resp) = sync_http_post_body(gateway_port_for(lm), path, &body)?;
        let ok = code == 200;
        let parsed_usage: Option<(f64, u64)> = if ok {
            serde_json::from_str::<serde_json::Value>(&resp)
                .ok()
                .and_then(|v| {
                    let u = v.get("usage")?;
                    let ct = u.get("completion_tokens").and_then(|x| x.as_u64())?;
                    let secs = t0.elapsed().as_secs_f64().max(0.001);
                    let tok_s = (ct as f64 / secs * 10.0).round() / 10.0;
                    Some((tok_s, ct))
                })
        } else {
            None
        };
        let (tok_s, completion) = match parsed_usage {
            Some((t, c)) => (Some(t), c),
            None => (None, 0),
        };
        record_outcome(state, lm.id, ok, tok_s, None);
        let content = if ok {
            serde_json::from_str::<serde_json::Value>(&resp)
                .ok()
                .and_then(|v| {
                    v.get("choices")?
                        .get(0)?
                        .get("message")?
                        .get("content")?
                        .as_str()
                        .map(|s| s.chars().take(4000).collect::<String>())
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        results.push(serde_json::json!({
            "stage": i,
            "model": lm.id,
            "action": step.action,
            "ok": ok,
            "http": code,
            "completion_tokens": completion,
            "gen_tok_s": tok_s,
            "secs": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0,
            "content": content,
        }));
        prev = Some(step.model.clone());
    }
    add_event(state, "collective.completed", serde_json::json!({ "stages": results.len(), "mode": mode }));
    Ok(serde_json::json!({ "mode": mode, "stages": results }))
}

/// Part 13: adaptive single-model selection — rank the pool by measured
/// outcomes + benchmarks for the task class, then take the first member
/// whose serving instance is actually running/loaded. No fixed roles.
fn task_heuristic(prompt: &str) -> &'static str {
    let p = prompt.to_lowercase();
    if ["math", "prove", "code", "implement", "design", "architecture", "algorithm", "debug"]
        .iter()
        .any(|k| p.contains(k))
    {
        "deep"
    } else {
        "fast"
    }
}

fn last_user_prompt(v: &serde_json::Value) -> String {
    v.get("messages")
        .and_then(|m| m.as_array())
        .and_then(|a| {
            a.iter()
                .rev()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
                .and_then(|m| m.get("content").and_then(|c| c.as_str()))
        })
        .unwrap_or("")
        .to_string()
}

fn loaded_logical_model_ids(state: &ServerState) -> std::collections::HashSet<String> {
    reconcile_runtime(state)
        .models
        .iter()
        .filter(|m| m.state == "loaded")
        .map(|m| m.model_id.clone())
        .collect()
}

/// Loaded chat models, in the order given, without duplicates.
fn loaded_chat_pool(
    order: impl IntoIterator<Item = &'static LogicalModel>,
    loaded: &std::collections::HashSet<String>,
) -> Vec<&'static LogicalModel> {
    let mut seen = std::collections::HashSet::new();
    order
        .into_iter()
        .filter(|lm| lm.chat && loaded.contains(&lm.id.to_string()))
        .filter(|lm| seen.insert(lm.id.to_string()))
        .collect()
}

fn pick_running_model(state: &ServerState, task: &str) -> Option<&'static LogicalModel> {
    ensure_benchmarks_loaded(state);
    let (outcomes, benchmarks) = state
        .0
        .lock()
        .map(|g| (g.outcomes.iter().cloned().collect::<Vec<_>>(), g.benchmarks.clone()))
        .unwrap_or_default();
    let ranked = rank_models_for_task(&outcomes, &benchmarks, task);
    let order = ranked
        .iter()
        .filter_map(|(id, _)| logical_model(id))
        .chain(LOGICAL_MODELS.iter());
    loaded_chat_pool(order, &loaded_logical_model_ids(state)).into_iter().next()
}

/// Unload a model from its provider and VERIFY it is gone (router status /
/// ollama runner list). Standalone-loaded models are never auto-unloaded
/// (stopping the service is an explicit user act).
fn unload_model_verified(_state: &ServerState, lm: &'static LogicalModel) -> bool {
    let port = gateway_port_for(lm);
    let ok = match lm.service {
        "llama-router" => sync_http_post_json(port, "/models/unload", &serde_json::json!({ "model": lm.upstream_model })),
        "ollama" => sync_http_post_json(11434, "/api/generate", &serde_json::json!({ "model": lm.upstream_model, "keep_alive": 0 })),
        _ => false,
    };
    if !ok {
        return false;
    }
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(500));
        let still = match lm.service {
            "llama-router" => sync_http_get_json(port, "/models")
                .and_then(|v| models_list_array(&v).cloned())
                .unwrap_or_default()
                .iter()
                .any(|m| {
                    models_list_id(m).as_deref() == Some(lm.upstream_model)
                        && m.get("status")
                            .and_then(|s| s.get("value"))
                            .and_then(|x| x.as_str())
                            == Some("loaded")
                }),
            "ollama" => sync_http_get_json(11434, "/api/ps")
                .and_then(|v| v.get("models").and_then(|m| m.as_array().cloned()))
                .unwrap_or_default()
                .iter()
                .any(|m| m.get("name").and_then(|x| x.as_str()) == Some(lm.upstream_model)),
            _ => false,
        };
        if !still {
            return true;
        }
    }
    false
}

/// Part 13: `local-collective` — sequential multi-model collaboration
/// through the SAME typed collective executor (admission-gated, unload+
/// verify between heavy stages, parallel refused). Stage 1 analyzes,
/// stage 2 synthesizes from the shared findings artifact.
fn collective_chat(state: &ServerState, req: tiny_http::Request, v: &serde_json::Value) {
    let prompt = v
        .get("messages")
        .and_then(|m| m.as_array())
        .and_then(|a| {
            a.iter()
                .rev()
                .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
                .and_then(|m| m.get("content").and_then(|c| c.as_str()))
        })
        .unwrap_or("")
        .to_string();
    let max_tokens = v.get("max_tokens").and_then(|x| x.as_u64()).unwrap_or(1024);
    ensure_benchmarks_loaded(state);
    let (outcomes, benchmarks) = state
        .0
        .lock()
        .map(|g| (g.outcomes.iter().cloned().collect::<Vec<_>>(), g.benchmarks.clone()))
        .unwrap_or_default();
    let ranked = rank_models_for_task(&outcomes, &benchmarks, "deep");
    let order = ranked
        .iter()
        .filter_map(|(id, _)| logical_model(id))
        .chain(LOGICAL_MODELS.iter());
    let running = loaded_chat_pool(order, &loaded_logical_model_ids(state));
    if running.is_empty() {
        api_json(
            req,
            503,
            &openai_error(
                "no pool member is running for local-collective — start one on the Servers screen or use a direct model ID",
                "server_busy",
            ),
        );
        return;
    }
    let snap0 = reconcile_runtime(state);
    let unloadable_ids: Vec<String> = snap0
        .models
        .iter()
        .filter(|m| m.state == "loaded")
        .filter(|m| m.runtime_instance_id.starts_with("llama-router:") || m.runtime_instance_id.starts_with("ollama:"))
        .map(|m| m.model_id.clone())
        .collect();
    let analyzer = running[0];
    let synthesizer = running.iter().find(|l| l.id != analyzer.id).copied().unwrap_or(analyzer);
    // Stage 1: analyze (shared workspace artifact = findings text).
    let first = collective_run(
        state,
        &[CollectiveStageReq {
            model: analyzer.id.to_string(),
            prompt: format!(
                "{prompt}\n\nProduce structured findings as bullets. Another model will synthesize a final answer."
            ),
            max_tokens,
        }],
        "sequential",
    );
    let findings = first
        .as_ref()
        .ok()
        .and_then(|d| {
            d.get("stages")?
                .get(0)?
                .get("content")?
                .as_str()
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    let first_stages = first
        .ok()
        .and_then(|d| d.get("stages").and_then(|s| s.as_array()).cloned())
        .unwrap_or_default();
    // Sequential contract: release the analyzer before the synthesizer
    // loads (single-heavy residency on 24 GB), verified, when the provider
    // allows. Standalone-loaded analyzers are never auto-stopped.
    if analyzer.id != synthesizer.id && unloadable_ids.contains(&analyzer.id.to_string()) {
        if !unload_model_verified(state, analyzer) {
            add_event(
                state,
                "collective.unload_failed",
                serde_json::json!({ "model": analyzer.id }),
            );
        }
    }
    // Stage 2: synthesize from the findings (unloads the analyzer when the
    // provider allows, per the sequential plan).
    let second = collective_run(
        state,
        &[CollectiveStageReq {
            model: synthesizer.id.to_string(),
            prompt: format!(
                "{prompt}\n\nFindings from the first model:\n{findings}\n\nSynthesize a single final answer."
            ),
            max_tokens,
        }],
        "sequential",
    );
    match second {
        Ok(d) => {
            let final_content = d
                .get("stages")
                .and_then(|s| s.as_array())
                .and_then(|a| a.last())
                .and_then(|s| s.get("content"))
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string();
            let second_stages = d
                .get("stages")
                .and_then(|s| s.as_array())
                .cloned()
                .unwrap_or_default();
            let mut stages = first_stages;
            stages.extend(second_stages);
            for (i, stage) in stages.iter_mut().enumerate() {
                stage["stage"] = serde_json::json!(i);
            }
            let completion: u64 = stages
                .iter()
                .filter_map(|s| s.get("completion_tokens").and_then(|x| x.as_u64()))
                .sum();
            let body = serde_json::json!({
                "id": format!("chatcmpl-local-{}", epoch_secs()),
                "object": "chat.completion",
                "created": epoch_secs(),
                "model": "local-collective",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": final_content },
                    "finish_reason": "stop",
                }],
                "usage": { "prompt_tokens": 0, "completion_tokens": completion, "total_tokens": completion },
                "x_local_collaboration": { "mode": "sequential", "analyzer": analyzer.id, "synthesizer": synthesizer.id, "stages": stages },
            });
            api_json(req, 200, &body);
        }
        Err(e) => api_json(req, 502, &openai_error(&e, "upstream_unavailable")),
    }
}

fn sync_http_get_json(port: u16, path: &str) -> Option<serde_json::Value> {
    let addr: SocketAddr = format!("{HOST}:{port}").parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(600)).ok()?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut text = String::new();
    stream.take(1_000_000).read_to_string(&mut text).ok()?;
    let body = text.split("\r\n\r\n").nth(1)?;
    serde_json::from_str(body).ok()
}

fn api_respond(req: tiny_http::Request, code: u16, ctype: &str, body: String) {
    let header = |k: &[u8], v: &[u8]| tiny_http::Header::from_bytes(k.to_vec(), v.to_vec()).expect("header");
    let resp = tiny_http::Response::from_string(body)
        .with_status_code(code)
        .with_header(header(b"Content-Type", ctype.as_bytes()))
        .with_header(header(b"Access-Control-Allow-Origin", b"*"))
        .with_header(header(b"Access-Control-Allow-Methods", b"GET, POST, OPTIONS"))
        .with_header(header(b"Access-Control-Allow-Headers", b"Authorization, Content-Type"));
    let _ = req.respond(resp);
}

fn api_json(req: tiny_http::Request, code: u16, v: &serde_json::Value) {
    api_respond(req, code, "application/json", serde_json::to_string(v).unwrap_or_default());
}

fn authorize(
    headers: &[tiny_http::Header],
    action: &str,
    tokens: &std::collections::HashMap<String, String>,
) -> Result<String, (u16, String)> {
    if tokens.is_empty() {
        return Ok("admin".to_string()); // loopback dev mode (no tokens configured)
    }
    let bearer = headers
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let role = role_for_token(tokens, &bearer)
        .ok_or_else(|| (401u16, "missing or invalid bearer token".to_string()))?;
    if !role_allows(&role, action) {
        return Err((403, format!("role '{role}' may not perform '{action}'")));
    }
    Ok(role)
}

fn qparam(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            Some(v.replace("%3A", ":").replace("%2F", "/").replace('+', " "))
        } else {
            None
        }
    })
}

fn handle_api_request(
    state: &ServerState,
    mut req: tiny_http::Request,
    tokens: &std::collections::HashMap<String, String>,
) {
    let method = req.method().as_str().to_string();
    let url = req.url().to_string();
    let (path, query) = match url.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (url.clone(), String::new()),
    };
    let headers: Vec<tiny_http::Header> = req.headers().to_vec();
    let mut body = String::new();
    if method == "POST" || method == "PUT" {
        let _ = req.as_reader().read_to_string(&mut body);
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let err = |v: &str| serde_json::json!({ "error": v });

    // Public loopback endpoints (no data).
    if method == "OPTIONS" {
        return api_respond(req, 204, "text/plain", String::new());
    }
    if method == "GET" && (path == "/" || path == "/index.html") {
        return api_respond(req, 200, "text/html; charset=utf-8", include_str!("../dashboard.html").to_string());
    }
    if method == "GET" && path == "/health" {
        return api_json(req, 200, &serde_json::json!({
            "status": "ok",
            "rbac": if tokens.is_empty() { "loopback-dev" } else { "enabled" },
        }));
    }

    let action: Option<&str> = match (method.as_str(), segments.as_slice()) {
        ("GET", ["api", "models"])
        | ("GET", ["api", "activity"])
        | ("GET", ["api", "tasks"])
        | ("GET", ["api", "resources"])
        | ("GET", ["api", "agent-servers"])
        | ("GET", ["api", "logs"])
        | ("GET", ["v1", "models"])
        | ("GET", ["v1", "models", _])
        | ("GET", ["api", "v1", "overview"])
        | ("GET", ["api", "v1", "servers"])
        | ("GET", ["api", "v1", "servers", _])
        | ("GET", ["api", "v1", "resources"])
        | ("GET", ["api", "v1", "models"])
        | ("GET", ["api", "v1", "events"])
        | ("GET", ["api", "v1", "runtime"])
        | ("GET", ["api", "v1", "operations"])
        | ("GET", ["api", "v1", "optimizer", "profile"])
        | ("GET", ["api", "v1", "optimizer", "profiles"])
        | ("GET", ["api", "v1", "optimizer", "residency"])
        | ("GET", ["api", "v1", "optimizer", "telemetry"])
        | ("GET", ["api", "v1", "optimizer", "telemetry", "history"])
        | ("GET", ["api", "v1", "optimizer", "health"])
        | ("GET", ["api", "v1", "optimizer", "events"])
        | ("GET", ["api", "v1", "optimizer", "benchmarks"])
        | ("GET", ["api", "v1", "optimizer", "capabilities"])
        | ("GET", ["api", "v1", "optimizer", "model-recommendations"])
        | ("GET", ["api", "v1", "optimizer", "recommendations"])
        | ("GET", ["api", "repos"])
        | ("GET", ["api", "repos", _, "debug"])
        | ("POST", ["api", "v1", "optimizer", "plan"])
        | ("GET", ["api", "v1", "optimizer", "plan", _]) => Some("read"),
        ("POST", ["api", "v1", "optimizer", "recommendations", _, "dismiss"]) => {
            Some("optimizer:dismiss")
        }
        ("PUT", ["api", "v1", "optimizer", "profile"]) => Some("optimizer:configure"),
        ("POST", ["api", "v1", "optimizer", "plan", _, "apply"])
        | ("POST", ["api", "v1", "optimizer", "plan", _, "cancel"])
        | ("POST", ["api", "v1", "optimizer", "plan", _, "rollback"])
        | ("POST", ["api", "v1", "optimizer", "benchmarks", "run"])
        | ("POST", ["api", "v1", "optimizer", "collective", "run"]) => Some("optimizer:configure"),
        ("POST", ["api", "v1", "optimizer", "residency", _, "pin"])
        | ("POST", ["api", "v1", "optimizer", "residency", _, "unpin"]) => Some("optimizer:pin"),
        ("GET", ["api", "v1", "missions"]) | ("GET", ["api", "v1", "missions", _]) => {
            Some("missions:read")
        }
        ("POST", ["api", "v1", "missions"])
        | ("POST", ["api", "v1", "missions", _, "plan"])
        | ("POST", ["api", "v1", "missions", _, "transition"])
        | ("POST", ["api", "v1", "missions", _, "events"])
        | ("POST", ["api", "v1", "missions", _, "artifacts"])
        | ("POST", ["api", "v1", "missions", _, "verify"]) => Some("missions:write"),
        ("POST", ["api", "v1", "missions", _, "approve"]) => Some("missions:approve"),
        ("POST", ["api", "tasks"]) => Some("tasks:submit"),
        ("POST", ["api", "tasks", _, "cancel"]) => Some("tasks:cancel"),
        ("POST", ["api", "services", _, "start"]) | ("POST", ["api", "services", _, "stop"]) => {
            Some("services:toggle")
        }
        ("POST", ["api", "wired-limit"]) => Some("wired:apply"),
        ("POST", ["api", "free-memory"]) => Some("services:toggle"),
        ("POST", ["api", "server-optimise"]) => Some("services:toggle"),
        ("POST", ["api", "watchdog", "dismiss"]) => Some("watchdog:dismiss"),
        ("POST", ["v1", "chat", "completions"]) | ("POST", ["v1", "embeddings"]) => {
            Some("tasks:submit")
        }
        ("POST", ["api", "v1", "servers", _, "actions"])
        | ("POST", ["api", "v1", "models", _, "actions"]) => Some("services:toggle"),
        ("POST", ["api", "agent-servers", _, "stop"])
        | ("POST", ["api", "agent-servers", _, "restart"])
        | ("POST", ["api", "agent-servers", _, "adopt"]) => Some("services:toggle"),
        _ => None,
    };
    let Some(action) = action else {
        return api_json(req, 404, &err("not found"));
    };
    let role = match authorize(&headers, action, tokens) {
        Ok(r) => r,
        Err((code, msg)) => return api_json(req, code, &err(&msg)),
    };

    match (method.as_str(), segments.as_slice()) {
        ("GET", ["api", "resources"]) => {
            let (resources, system) = compute_resources(state, true);
            api_json(req, 200, &serde_json::json!({
                "generated_at": epoch_secs(),
                "source": "runtime-reconciler",
                "freshness": snapshot_freshness(epoch_secs(), epoch_secs()),
                "warnings": snapshot_warnings(&system),
                "system": system,
                "resources": resources,
                "watchdog_alerts": watchdog_snapshot(state),
            }));
        }
        ("GET", ["api", "logs"]) => {
            let id = qparam(&query, "id").unwrap_or_else(|| "llama-router".to_string());
            let valid = !id.is_empty()
                && id.len() <= 64
                && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'));
            if !valid {
                return api_json(req, 400, &err("invalid log id"));
            }
            // KI-029: durable file tail + in-memory app-side lines.
            let lines = service_log_lines(state, &id);
            api_json(req, 200, &serde_json::json!({ "id": id, "lines": lines }));
        }
        ("GET", ["api", "agent-servers"]) => {
            api_json(req, 200, &serde_json::json!({ "servers": agent_servers(state) }));
        }
        ("POST", ["api", "agent-servers", id, "adopt"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("");
            match adopt_agent_server_inner(state, id, mode) {
                Ok(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
                Err(e) => {
                    let (code, msg) = if let Some(rest) = e.strip_prefix("404:") {
                        (404, rest.trim().to_string())
                    } else if let Some(rest) = e.strip_prefix("409:") {
                        (409, rest.trim().to_string())
                    } else if let Some(rest) = e.strip_prefix("502:") {
                        (502, rest.trim().to_string())
                    } else if let Some(rest) = e.strip_prefix("400:") {
                        (400, rest.trim().to_string())
                    } else {
                        (400, e)
                    };
                    api_json(req, code, &err(&msg));
                }
            }
        }
        ("POST", ["api", "agent-servers", id, "stop"]) => {
            match stop_agent_server_inner(state, id) {
                Ok(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
                Err(e) => {
                    let code = if e.starts_with("unknown agent server") { 404 } else if e.contains("not managed") { 409 } else { 400 };
                    api_json(req, code, &err(&e));
                }
            }
        }
        ("POST", ["api", "agent-servers", id, "restart"]) => {
            match restart_agent_server_inner(state, id) {
                Ok(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
                Err(e) => {
                    let code = if e.starts_with("unknown agent server") { 404 } else if e.contains("not managed") { 409 } else { 400 };
                    api_json(req, code, &err(&e));
                }
            }
        }
        // --- Universal Agent Gateway (D-012): permanent :8090/v1 proxy.
        // Agents keep this URL forever; upstream routing is internal.
        ("GET", ["v1", "models"]) => {
            let mut data: Vec<serde_json::Value> = LOGICAL_MODELS
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id, "object": "model", "created": 0, "owned_by": "local-server",
                        "description": m.description,
                        "capabilities": { "chat": m.chat, "embeddings": m.embeddings }
                    })
                })
                .collect();
            // Part 13: virtual orchestrator IDs (discoverable, not physical).
            for (id, desc) in ORCHESTRATOR_MODELS {
                data.push(serde_json::json!({
                    "id": id, "object": "model", "created": 0, "owned_by": "local-server",
                    "description": desc,
                    "capabilities": { "chat": true, "embeddings": false }
                }));
            }
            api_json(req, 200, &serde_json::json!({ "object": "list", "data": data }));
        }
        ("GET", ["v1", "models", id]) => {
            if let Some((oid, desc)) = ORCHESTRATOR_MODELS.iter().find(|(oid, _)| oid == id) {
                return api_json(req, 200, &serde_json::json!({
                    "id": oid, "object": "model", "created": 0, "owned_by": "local-server",
                    "description": desc, "service": "orchestrator", "upstream_model": oid,
                    "capabilities": { "chat": true, "embeddings": false }
                }));
            }
            match logical_model(id) {
                Some(m) => api_json(req, 200, &serde_json::json!({
                    "id": m.id, "object": "model", "created": 0, "owned_by": "local-server",
                    "description": m.description, "service": m.service, "upstream_model": m.upstream_model,
                    "capabilities": { "chat": m.chat, "embeddings": m.embeddings }
                })),
                None => api_json(req, 404, &openai_error(&format!("unknown model '{id}'"), "model_not_found")),
            }
        }
        ("POST", ["v1", "chat", "completions"]) | ("POST", ["v1", "embeddings"]) => {
            let is_embed = segments.get(1) == Some(&"embeddings");
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &openai_error("request body must be JSON", "invalid_request")),
            };
            let model_req = v.get("model").and_then(|x| x.as_str()).unwrap_or("").to_string();
            // Part 13: virtual orchestrator IDs through the permanent gateway.
            if model_req == "local-collective" {
                collective_chat(state, req, &v);
                return;
            }
            let mut resp_model = model_req.clone();
            let mut orchestrator_note: Option<serde_json::Value> = None;
            let picked: Option<&'static LogicalModel> = if model_req == "local-auto" {
                let task = task_heuristic(&last_user_prompt(&v));
                let p = pick_running_model(state, task);
                orchestrator_note = Some(serde_json::json!({
                    "orchestrator": "local-auto",
                    "task": task,
                    "resolved": p.map(|l| l.id),
                }));
                p
            } else {
                None
            };
            if model_req == "local-auto" && picked.is_none() {
                return api_json(req, 503, &openai_error("no loaded chat model for local-auto", "server_busy"));
            }
            let Some(lm) = picked.or_else(|| logical_model(&model_req)) else {
                let mut available = LOGICAL_MODELS.iter().map(|m| m.id).collect::<Vec<_>>();
                available.extend(ORCHESTRATOR_MODELS.iter().map(|(id, _)| *id));
                return api_json(req, 404, &openai_error(
                    &format!("unknown model '{model_req}' (available: {})", available.join(", ")),
                    "model_not_found",
                ));
            };
            if is_embed && !lm.embeddings {
                return api_json(req, 400, &openai_error(&format!("model '{model_req}' does not support embeddings via this gateway"), "unsupported_capability"));
            }
            if !is_embed && !lm.chat {
                return api_json(req, 400, &openai_error(&format!("model '{model_req}' does not support chat completions via this gateway"), "unsupported_capability"));
            }
            let wants_stream = !is_embed
                && v.get("stream").and_then(|x| x.as_bool()).unwrap_or(false);
            let mut upstream = v.clone();
            upstream["model"] = serde_json::json!(lm.upstream_model);
            upstream["stream"] = serde_json::json!(wants_stream);
            let path = if is_embed { "/v1/embeddings" } else { "/v1/chat/completions" };
            // PERF-08 scheduler: heavy models obey the profile concurrency
            // limit with a bounded FIFO wait; overflow is a structured 503.
            let heavy = estimate_model_mb(lm.upstream_model) >= 6000;
            let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
            let _slot = if heavy {
                match acquire_heavy_slot(state, profile.gateway_queue as usize, lm.id) {
                    Ok(guard) => Some(guard),
                    Err((code, msg)) => {
                        return api_json(req, code, &openai_error(&msg, "server_busy"));
                    }
                }
            } else {
                None
            };
            if wants_stream {
                // SSE passthrough: chunked response streamed from the pump.
                match sync_http_post_stream(gateway_port_for(lm), path, &upstream) {
                    Ok((200, stream)) => {
                        record_inference(state, lm.id);
                        let (tx, rx) = std::sync::mpsc::channel();
                        let cancel = Arc::new(AtomicBool::new(false));
                        let cancel_for_reader = Arc::clone(&cancel);
                        let rewrite = Some((lm.upstream_model.to_string(), resp_model.clone()));
                        std::thread::spawn(move || sse_pump(stream, tx, cancel, rewrite));
                        let reader = SseReader {
                            rx,
                            cancel: cancel_for_reader,
                            pending: Vec::new(),
                            done: false,
                        };
                        let resp = tiny_http::Response::new(
                            tiny_http::StatusCode::from(200u16),
                            vec![
                                tiny_http::Header::from_bytes(b"content-type".to_vec(), b"text/event-stream".to_vec()).expect("header"),
                                tiny_http::Header::from_bytes(b"cache-control".to_vec(), b"no-cache".to_vec()).expect("header"),
                            ],
                            reader,
                            None,
                            None,
                        );
                        let _ = req.respond(resp);
                    }
                    Ok((code, mut stream)) => {
                        let mut err_body = String::new();
                        let _ = stream.read_to_string(&mut err_body);
                        api_respond(req, code, "application/json", err_body);
                    }
                    Err(e) => api_json(req, 502, &serde_json::json!({
                        "error": { "message": format!("upstream {} unavailable: {e}", lm.service), "type": "server_error", "code": "upstream_unavailable" }
                    })),
                }
                return;
            }
            let buffered_t0 = std::time::Instant::now();
            match sync_http_post_body(gateway_port_for(lm), path, &upstream) {
                Ok((code, resp_body)) => {
                    // PERF-12: outcome evidence from real gateway usage.
                    if code == 200 {
                        let tok_s = serde_json::from_str::<serde_json::Value>(&resp_body)
                            .ok()
                            .and_then(|v| {
                                let u = v.get("usage")?;
                                let ct = u.get("completion_tokens").and_then(|x| x.as_u64())?;
                                let secs = buffered_t0.elapsed().as_secs_f64().max(0.001);
                                Some((ct as f64 / secs * 10.0).round() / 10.0)
                            });
                        record_outcome(state, lm.id, true, tok_s, None);
                    } else {
                        record_outcome(state, lm.id, false, None, None);
                    }
                    // Never leak upstream file paths to agents (D-018/KI-023):
                    // rewrite the response model field to the logical id.
                    let resp_body = if code == 200 {
                        // PERF-04: truthful inference recency for residency.
                        record_inference(state, lm.id);
                        match serde_json::from_str::<serde_json::Value>(&resp_body) {
                            Ok(mut v) if v.is_object() => {
                                v["model"] = serde_json::json!(resp_model);
                                if let Some(note) = &orchestrator_note {
                                    v["x_local_participation"] = note.clone();
                                }
                                v.to_string()
                            }
                            _ => resp_body,
                        }
                    } else {
                        resp_body
                    };
                    api_respond(req, code, "application/json", resp_body)
                }
                Err(e) => api_json(req, 502, &serde_json::json!({
                    "error": { "message": format!("upstream {} unavailable: {e}", lm.service), "type": "server_error", "code": "upstream_unavailable" }
                })),
            }
        }
        // --- Management API v1 (D-013): versioned aliases over the same
        // registry/lifecycle engine as the legacy routes (backward compatible).
        ("GET", ["api", "v1", "overview"]) => {
            let (_res, system) = compute_resources(state, false);
            let servers = agent_servers(state);
            let router_loaded: Vec<String> = sync_http_get_json(ROUTER_PORT, "/models")
                .and_then(|v| models_list_array(&v).cloned())
                .unwrap_or_default()
                .iter()
                .filter(|m| m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded"))
                .filter_map(|m| models_list_id(m))
                .collect();
            let mut llama_loaded: Vec<String> = llama_loaded_logical_ids().into_iter().collect();
            llama_loaded.sort();
            let ollama_loaded: Vec<String> = sync_http_get_json(11434, "/api/ps")
                .and_then(|v| v.get("models").and_then(|m| m.as_array().cloned()))
                .unwrap_or_default()
                .iter()
                .filter_map(|m| m.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .collect();
            api_json(req, 200, &serde_json::json!({
                "status": "ok",
                "gateway": { "base_url": "http://127.0.0.1:8090/v1", "online": true },
                "system": system,
                "servers": {
                    "total": servers.len(),
                    "running": servers.iter().filter(|s| s.status == "running").count()
                },
                "active_models": { "router_loaded": router_loaded, "llama_loaded": llama_loaded, "ollama_loaded": ollama_loaded },
                "watchdog_alerts": watchdog_snapshot(state),
            }));
        }
        ("GET", ["api", "v1", "servers"]) => {
            api_json(req, 200, &serde_json::json!({ "servers": agent_servers(state) }));
        }
        ("GET", ["api", "v1", "servers", id]) => match agent_server_snapshot(state, id) {
            Some(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
            None => api_json(req, 404, &err(&format!("unknown agent server '{id}'"))),
        },
        ("POST", ["api", "v1", "servers", id, "actions"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
            let code_for = |e: &str| {
                if e.starts_with("unknown agent server") { 404 } else if e.contains("not managed") { 409 } else { 400 }
            };
            match action {
                "start" => {
                    let srv = agent_server_snapshot(state, id);
                    if matches!(&srv, Some(s) if s.status == "running" && !s.managed) {
                        return api_json(req, 409, &err(&format!("{id} is running externally and is not managed by this app; start is disabled")));
                    }
                    match toggle_service_inner(state, id, true) {
                        Ok(()) => match agent_server_snapshot(state, id) {
                            Some(s) => api_json(req, 200, &serde_json::to_value(&s).unwrap_or_default()),
                            None => api_json(req, 502, &err("started but snapshot unavailable")),
                        },
                        Err(e) => api_json(req, code_for(&e), &err(&e)),
                    }
                }
                "stop" => match stop_agent_server_inner(state, id) {
                    Ok(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
                    Err(e) => api_json(req, code_for(&e), &err(&e)),
                },
                "restart" => match restart_agent_server_inner(state, id) {
                    Ok(srv) => api_json(req, 200, &serde_json::to_value(&srv).unwrap_or_default()),
                    Err(e) => api_json(req, code_for(&e), &err(&e)),
                },
                _ => api_json(req, 400, &err("action must be start|stop|restart")),
            }
        }
        ("GET", ["api", "v1", "resources"]) => {
            let (resources, system) = compute_resources(state, false);
            api_json(req, 200, &serde_json::json!({
                "generated_at": epoch_secs(),
                "source": "runtime-reconciler",
                "freshness": snapshot_freshness(epoch_secs(), epoch_secs()),
                "warnings": snapshot_warnings(&system),
                "system": system,
                "resources": resources,
                "watchdog_alerts": watchdog_snapshot(state),
            }));
        }
        ("GET", ["api", "v1", "models"]) => {
            let router_loaded: std::collections::HashSet<String> = llama_loaded_logical_ids();
            let ollama_loaded: std::collections::HashSet<String> = sync_http_get_json(11434, "/api/ps")
                .and_then(|v| v.get("models").and_then(|m| m.as_array().cloned()))
                .unwrap_or_default()
                .iter()
                .filter_map(|m| m.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .collect();
            let models: Vec<serde_json::Value> = LOGICAL_MODELS
                .iter()
                .map(|m| {
                    let loaded = if m.service == "ollama" {
                        ollama_loaded.contains(m.upstream_model)
                    } else {
                        router_loaded.contains(m.id)
                    };
                    serde_json::json!({
                        "id": m.id, "description": m.description, "service": m.service,
                        "upstream_model": m.upstream_model, "loaded": loaded,
                        "capabilities": { "chat": m.chat, "embeddings": m.embeddings }
                    })
                })
                .collect();
            api_json(req, 200, &serde_json::json!({ "models": models }));
        }
        ("POST", ["api", "v1", "models", id, "actions"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
            if action != "load" && action != "unload" {
                return api_json(req, 400, &err("action must be load|unload"));
            }
            let Some(lm) = logical_model(id) else {
                return api_json(req, 404, &err(&format!("unknown logical model '{id}'")));
            };
            if lm.service != "llama-router" {
                return api_json(req, 409, &err(&format!("model actions are only supported for router-backed models; '{id}' loads on demand via {}", lm.service)));
            }
            if action == "load" {
                if let Err(e) = memory_guard_check(state, "llama-router", lm.id) {
                    return api_json(req, 409, &err(&e));
                }
            }
            let op_t0 = epoch_secs();
            let ok = sync_http_post_json(ROUTER_PORT, &format!("/models/{action}"), &serde_json::json!({ "model": lm.upstream_model }));
            let op_res: Result<(), String> = if ok {
                Ok(())
            } else {
                Err(format!("router rejected {action} for {}", lm.upstream_model))
            };
            record_operation(state, &format!("model_{action}"), lm.service, lm.id, &op_res, op_t0);
            if ok {
                api_json(req, 200, &serde_json::json!({ "id": lm.id, "action": action, "loaded": action == "load" }))
            } else {
                api_json(req, 502, &err(&format!("router rejected {action} for {}", lm.upstream_model)))
            }
        }
        ("GET", ["api", "v1", "runtime"]) => {
            let snap = reconcile_runtime(state);
            api_json(req, 200, &serde_json::to_value(&snap).unwrap_or_default());
        }
        ("GET", ["api", "v1", "optimizer", "profile"]) => {
            let profile =
                profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
            api_json(req, 200, &serde_json::to_value(profile).unwrap_or_default());
        }
        ("GET", ["api", "v1", "optimizer", "profiles"]) => {
            api_json(req, 200, &serde_json::json!({
                "profiles": optimizer::PROFILES,
                "default": default_profile_id(),
            }));
        }
        ("PUT", ["api", "v1", "optimizer", "profile"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON {\"id\": ...}")),
            };
            let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
            match validate_profile_id(id) {
                Ok(valid) => match save_optimizer_profile(state, valid) {
                    Ok(()) => {
                        let p = profile_for(valid).unwrap_or(PROFILES_DEFAULT);
                        api_json(req, 200, &serde_json::json!({
                            "profile": p,
                            "note": "preference saved; no running services or provider settings were changed",
                        }))
                    }
                    Err(e) => api_json(req, 500, &err(&e)),
                },
                Err(e) => api_json(req, 400, &err(&e)),
            }
        }
        ("GET", ["api", "v1", "optimizer", "residency"]) => {
            let snap = reconcile_runtime(state);
            let pinned: Vec<String> = state
                .0
                .lock()
                .map(|g| g.pinned.iter().cloned().collect())
                .unwrap_or_default();
            let last_eviction = state.0.lock().ok().and_then(|g| g.last_eviction.clone());
            api_json(req, 200, &serde_json::json!({
                "profile": snap.optimizer.profile,
                "admission": snap.optimizer.admission,
                "residency": snap.optimizer.residency,
                "pinned": pinned,
                "last_eviction": last_eviction,
            }));
        }
        ("POST", ["api", "v1", "optimizer", "plan"]) => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let profile_id = v
                .get("profile")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| load_optimizer_profile_id(state));
            let mut scope: Vec<String> = v
                .get("scope")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
                .unwrap_or_else(|| vec!["ollama".to_string()]);
            if scope.is_empty() {
                scope.push("ollama".to_string());
            }
            match gen_plan_inner(state, &profile_id, &scope) {
                Ok(plan) => api_json(req, 200, &serde_json::to_value(&plan).unwrap_or_default()),
                Err(e) => api_json(req, if e.starts_with("404") { 404 } else { 400 }, &err(&e)),
            }
        }
        ("GET", ["api", "v1", "optimizer", "plan", id]) => {
            let plan = state
                .0
                .lock()
                .ok()
                .and_then(|g| g.plans.iter().find(|p| p.id == *id).cloned());
            match plan {
                Some(plan) => api_json(req, 200, &serde_json::to_value(&plan).unwrap_or_default()),
                None => api_json(req, 404, &err(&format!("unknown plan '{id}'"))),
            }
        }
        ("POST", ["api", "v1", "optimizer", "plan", id, "apply"]) => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let approve = v.get("approve").and_then(|x| x.as_bool()).unwrap_or(false);
            match apply_plan_inner(state, id, approve) {
                Ok(v) => api_json(req, 200, &v),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 }
                        else if e.starts_with("409") { 409 }
                        else if e.starts_with("400") { 400 }
                        else { 500 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("POST", ["api", "v1", "optimizer", "plan", id, "cancel"]) => {
            match cancel_plan_inner(state, id) {
                Ok(v) => api_json(req, 200, &v),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 } else if e.starts_with("409") { 409 } else { 400 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("POST", ["api", "v1", "optimizer", "plan", id, "rollback"]) => {
            match rollback_plan_inner(state, id) {
                Ok(v) => api_json(req, 200, &v),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 } else if e.starts_with("409") { 409 } else { 500 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("GET", ["api", "v1", "optimizer", "recommendations"]) => {
            let snap = reconcile_runtime(state);
            let recs = gather_recommendations(state, &snap);
            api_json(req, 200, &serde_json::json!({ "recommendations": recs }));
        }
        ("GET", ["api", "repos"]) => {
            api_json(req, 200, &serde_json::json!({ "repos": list_repos() }));
        }
        ("GET", ["api", "repos", id, "debug"]) => {
            match debug_repo_inner(state, id) {
                Ok(report) => api_json(req, 200, &serde_json::to_value(&report).unwrap_or_default()),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 } else { 500 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("GET", ["api", "v1", "optimizer", "benchmarks"]) => {
            ensure_benchmarks_loaded(state);
            let recs = state.0.lock().map(|g| g.benchmarks.clone()).unwrap_or_default();
            let mut latest = serde_json::Map::new();
            for r in &recs {
                latest.insert(r.model_id.clone(), serde_json::to_value(r).unwrap_or_default());
            }
            let recent: Vec<&BenchmarkRecord> = recs.iter().rev().take(20).collect();
            api_json(req, 200, &serde_json::json!({
                "benchmarks": recent,
                "latest_per_model": latest,
            }));
        }
        ("POST", ["api", "v1", "optimizer", "benchmarks", "run"]) => {
            let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let model = v.get("model").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let prompt = v.get("prompt").and_then(|x| x.as_str()).unwrap_or("Reply with exactly: OK").to_string();
            let max_tokens = v.get("max_tokens").and_then(|x| x.as_u64()).unwrap_or(128);
            match run_benchmark(state, &model, &prompt, max_tokens) {
                Ok(rec) => api_json(req, 200, &serde_json::to_value(&rec).unwrap_or_default()),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 } else if e.starts_with("503") { 503 } else { 500 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("GET", ["api", "v1", "optimizer", "capabilities"]) => {
            let snap = reconcile_runtime(state);
            let (heavy_active, queue) = state
                .0
                .lock()
                .map(|g| (g.heavy_active, g.heavy_queue.len()))
                .unwrap_or((0, 0));
            let profile = profile_for(&load_optimizer_profile_id(state)).unwrap_or(PROFILES_DEFAULT);
            let caps: Vec<serde_json::Value> = LOGICAL_MODELS
                .iter()
                .map(|lm| {
                    let entry = snap.models.iter().find(|m| m.model_id == lm.id);
                    let instance = entry.map(|m| m.runtime_instance_id.clone()).unwrap_or_default();
                    serde_json::json!({
                        "model": lm.id,
                        // Loaded on ANY verified instance (a model can be an
                        // unloaded router preset while loaded on a standalone).
                        "loaded": snap.models.iter().any(|m| m.model_id == lm.id && m.state == "loaded"),
                        "instance": instance,
                        "unloadable": instance.starts_with("llama-router:") || instance.starts_with("ollama:"),
                        "est_mb": estimate_model_mb(lm.upstream_model),
                        "chat": lm.chat,
                        "embeddings": lm.embeddings,
                        "concurrency_headroom": (profile.heavy_inference_concurrency as usize).saturating_sub(heavy_active),
                        "queue_depth": queue,
                    })
                })
                .collect();
            api_json(req, 200, &serde_json::json!({ "capabilities": caps, "profile": profile.id }));
        }
        ("GET", ["api", "v1", "optimizer", "model-recommendations"]) => {
            let task = qparam(&query, "task").unwrap_or_else(|| "balanced".to_string());
            ensure_benchmarks_loaded(state);
            let (outcomes, benchmarks) = state
                .0
                .lock()
                .map(|g| (g.outcomes.iter().cloned().collect::<Vec<_>>(), g.benchmarks.clone()))
                .unwrap_or_default();
            let ranked = rank_models_for_task(outcomes.as_slice(), &benchmarks, &task);
            api_json(req, 200, &serde_json::json!({ "task": task, "ranked": ranked }));
        }
        ("POST", ["api", "v1", "optimizer", "collective", "run"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON {stages:[{model,prompt,max_tokens}], mode}")),
            };
            let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("sequential").to_string();
            let stages: Vec<CollectiveStageReq> = v
                .get("stages")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            Some(CollectiveStageReq {
                                model: s.get("model").and_then(|x| x.as_str())?.to_string(),
                                prompt: s.get("prompt").and_then(|x| x.as_str())?.to_string(),
                                max_tokens: s.get("max_tokens").and_then(|x| x.as_u64()).unwrap_or(128),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if stages.is_empty() {
                return api_json(req, 400, &err("stages must be a non-empty array"));
            }
            match collective_run(state, &stages, &mode) {
                Ok(v) => api_json(req, 200, &v),
                Err(e) => {
                    let code = if e.starts_with("404") { 404 } else if e.starts_with("400") { 400 } else if e.starts_with("503") { 503 } else { 500 };
                    api_json(req, code, &err(&e))
                }
            }
        }
        ("POST", ["api", "v1", "optimizer", "recommendations", id, "dismiss"]) => {
            if let Ok(mut g) = state.0.lock() {
                g.dismissed_recs.insert(id.to_string(), epoch_secs());
            }
            add_event(state, "optimizer.recommendation.dismissed", serde_json::json!({ "id": id }));
            api_json(req, 200, &serde_json::json!({ "dismissed": id, "note": "suppressed for 60 minutes; no configuration was changed" }));
        }
        ("GET", ["api", "v1", "optimizer", "telemetry"]) => {
            let (_res, system) = compute_resources(state, false);
            let last = state.0.lock().ok().and_then(|g| g.telemetry_history.back().cloned());
            let last_at = state.0.lock().map(|g| g.telemetry_last_at).unwrap_or(0);
            api_json(req, 200, &serde_json::json!({
                "generated_at": epoch_secs(),
                "source": "runtime-reconciler",
                "system": system,
                "latest_sample": last,
                "sampler_alive": last_at > 0 && epoch_secs().saturating_sub(last_at) < 10,
            }));
        }
        ("GET", ["api", "v1", "optimizer", "telemetry", "history"]) => {
            let from = qparam(&query, "from").and_then(|v| v.parse::<u64>().ok());
            let to = qparam(&query, "to").and_then(|v| v.parse::<u64>().ok());
            let interval = qparam(&query, "interval").and_then(|v| v.parse::<u64>().ok()).unwrap_or(15).max(3);
            let all: Vec<serde_json::Value> = state
                .0
                .lock()
                .map(|g| {
                    g.telemetry_history
                        .iter()
                        .filter(|s| {
                            let at = s.get("at").and_then(|x| x.as_u64()).unwrap_or(0);
                            from.map(|f| at >= f).unwrap_or(true) && to.map(|t| at <= t).unwrap_or(true)
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            // Stride-bucket downsample to <= 240 points.
            let stride = ((all.len() as f64 / 240.0).ceil() as usize).max(1);
            let sampled: Vec<serde_json::Value> = all.iter().step_by(stride).cloned().collect();
            api_json(req, 200, &serde_json::json!({
                "interval_secs": interval,
                "points": sampled.len(),
                "samples": sampled,
            }));
        }
        ("GET", ["api", "v1", "optimizer", "health"]) => {
            let g = match state.0.lock() {
                Ok(g) => g,
                Err(_) => {
                    api_json(req, 500, &err("state lock failed"));
                    return;
                }
            };
            let now = epoch_secs();
            let loaded = g.residency.values().filter(|e| matches!(e.state.as_str(), "ready" | "active" | "idle")).count();
            let pinned = g.pinned.len();
            let age = if g.telemetry_last_at > 0 { now.saturating_sub(g.telemetry_last_at) } else { u64::MAX };
            let last_plan = g.plans.last().map(|p| serde_json::json!({ "id": p.id, "status": p.status, "profile": p.profile_id }));
            api_json(req, 200, &serde_json::json!({
                "status": "ok",
                "profile": g.optimizer_profile,
                "admission": g.last_admission,
                "residency": { "loaded_or_idle": loaded, "pinned": pinned },
                "telemetry": {
                    "samples": g.telemetry_history.len(),
                    "last_sample_age_secs": if age == u64::MAX { None } else { Some(age) },
                    "sampler_alive": age < 10,
                },
                "plans": { "total": g.plans.len(), "last": last_plan },
                "last_eviction": g.last_eviction,
                "events_seq": g.event_seq,
            }));
        }
        ("GET", ["api", "v1", "optimizer", "events"]) => {
            // Long-polling (true SSE deferred to D-019; the current server
            // is thread-per-request so a bounded wait is safe).
            let since: u64 = qparam(&query, "since").and_then(|v| v.parse().ok()).unwrap_or(0);
            let timeout: u64 = qparam(&query, "timeout").and_then(|v| v.parse().ok()).unwrap_or(20).min(30);
            let deadline = epoch_secs() + timeout;
            loop {
                let fresh: Vec<serde_json::Value> = state
                    .0
                    .lock()
                    .map(|g| {
                        g.events
                            .iter()
                            .filter(|e| e.get("id").and_then(|x| x.as_u64()).unwrap_or(0) > since)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                if !fresh.is_empty() || epoch_secs() >= deadline {
                    let last_id = state.0.lock().map(|g| g.event_seq).unwrap_or(0);
                    api_json(req, 200, &serde_json::json!({ "events": fresh, "last_id": last_id }));
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        ("POST", ["api", "v1", "optimizer", "residency", model, "pin"])
        | ("POST", ["api", "v1", "optimizer", "residency", model, "unpin"]) => {
            let pin = segments[4] == "pin";
            if logical_model(model).is_none() {
                return api_json(req, 404, &err(&format!("unknown model '{model}'")));
            }
            if let Ok(mut g) = state.0.lock() {
                if pin {
                    g.pinned.insert(model.to_string());
                } else {
                    g.pinned.remove(*model);
                }
                if let Some(e) = g.residency.get_mut(*model) {
                    e.pinned = pin;
                }
            }
            api_json(req, 200, &serde_json::json!({ "model": model, "pinned": pin }));
        }
        ("GET", ["api", "v1", "operations"]) => {
            let ops = match state.0.lock() {
                Ok(g) => g.operations.clone(),
                Err(_) => vec![],
            };
            api_json(req, 200, &serde_json::json!({ "operations": ops }));
        }
        ("GET", ["api", "v1", "events"]) => {
            api_json(req, 200, &serde_json::json!({
                "events": watchdog_snapshot(state),
                "streaming": false,
                "note": "Snapshot for MVP; SSE event stream lands with event-driven state (D-019). Poll /api/v1/overview meanwhile."
            }));
        }
        ("GET", ["api", "models"]) => {
            let (resources_all, system) = compute_resources(state, true);
            let router_res = resources_all.iter().find(|r| r.id == "llama-router").cloned();
            let mut services = Vec::new();
            for def in load_services() {
                let online = if let Some(p) = def.probe.strip_prefix("http:") {
                    sync_http_ok(def.port, p)
                } else {
                    tcp_probe(def.port)
                };
                let ru = resources_all.iter().find(|r| r.id == def.id);
                services.push(serde_json::json!({
                    "id": def.id, "name": def.name, "port": def.port, "probe": def.probe,
                    "control": def.control, "description": def.description,
                    "online": online, "managed": managed_alive(state, &def.id),
                    "pid": ru.and_then(|r| r.pid),
                    "cpu_percent": ru.map(|r| r.cpu_percent).unwrap_or(0.0),
                    "mem_mb": ru.map(|r| r.mem_mb).unwrap_or(0.0),
                    "rss_mb": ru.map(|r| r.rss_mb).unwrap_or(0.0),
                }));
            }
            let router_models: Vec<serde_json::Value> = sync_http_get_json(ROUTER_PORT, "/models")
                .and_then(|v| models_list_array(&v).cloned())
                .unwrap_or_default()
                .iter()
                .map(|m| {
                    let id = models_list_id(m).unwrap_or_default();
                    // Router: listed != loaded. Old builds carry status;
                    // master's format has none — report "unknown" honestly
                    // rather than claiming every preset is loaded.
                    let status = m
                        .get("status")
                        .and_then(|s| s.get("value"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    let (ctx, desc) = preset_meta(&id);
                    // Attribute the router process usage to the loaded model.
                    let (pid, cpu_percent, mem_mb, rss_mb) = if status == "loaded" {
                        router_res
                            .as_ref()
                            .map(|r| (r.pid, r.cpu_percent, r.mem_mb, r.rss_mb))
                            .unwrap_or((None, 0.0, 0.0, 0.0))
                    } else {
                        (None, 0.0, 0.0, 0.0)
                    };
                    serde_json::json!({ "id": id, "status": status, "ctx": ctx, "description": desc, "pid": pid, "cpu_percent": cpu_percent, "mem_mb": mem_mb, "rss_mb": rss_mb })
                })
                .collect();
            let wired_mb = Command::new("sysctl")
                .args(["-n", "iogpu.wired_limit_mb"])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_else(|_| "unknown".into());
            api_json(req, 200, &serde_json::json!({
                "wired_mb": wired_mb,
                "watchdog_alerts": watchdog_snapshot(state),
                "system": system,
                "router_online": sync_http_ok(ROUTER_PORT, "/health"),
                "router_models": router_models,
                "services": services,
            }));
        }
        ("GET", ["api", "activity"]) => {
            let to = qparam(&query, "to").and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(epoch_secs);
            let from = qparam(&query, "from")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or_else(|| to.saturating_sub(30 * 24 * 3600));
            if from >= to || to - from > 366 * 24 * 3600 {
                return api_json(req, 400, &err("invalid range: need from < to within 366 days (epoch seconds)"));
            }
            let tasks = match state.0.lock() {
                Ok(g) => g.tasks.clone(),
                Err(_) => vec![],
            };
            let report = aggregate_activity(&tasks, from, to);
            api_json(req, 200, &serde_json::to_value(&report).unwrap_or_default());
        }
        ("GET", ["api", "tasks"]) => {
            let limit: usize = qparam(&query, "limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(25)
                .clamp(1, 100);
            let mut tasks: Vec<TaskRecord> = match state.0.lock() {
                Ok(g) => g.tasks.iter().rev().take(limit).cloned().collect(),
                Err(_) => vec![],
            };
            if role == "viewer" {
                for t in &mut tasks {
                    t.prompt = String::new();
                    t.result = String::new();
                }
            }
            api_json(req, 200, &serde_json::json!({ "tasks": tasks }));
        }
        ("POST", ["api", "tasks"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let agent = {
                let a = get("agent");
                if a.is_empty() { "local-server UI".to_string() } else { a }
            };
            match enqueue_task(state, agent, get("service"), get("model"), get("prompt"), v.get("profile").and_then(|x| x.as_str())) {
                Ok(rec) => api_json(req, 201, &serde_json::to_value(&rec).unwrap_or_default()),
                Err(e) => api_json(req, 400, &err(&e)),
            }
        }
        ("POST", ["api", "tasks", id, "cancel"]) => {
            match cancel_task_inner(state, id) {
                Ok(()) => api_json(req, 200, &serde_json::json!({ "ok": true, "id": id })),
                Err(e) => api_json(req, 400, &err(&e)),
            }
        }
        ("POST", ["api", "services", id, "start"]) => match toggle_service_inner(state, id, true) {
            Ok(()) => api_json(req, 200, &serde_json::json!({ "ok": true, "id": id, "started": true })),
            Err(e) => api_json(req, 400, &err(&e)),
        },
        ("POST", ["api", "services", id, "stop"]) => match toggle_service_inner(state, id, false) {
            Ok(()) => api_json(req, 200, &serde_json::json!({ "ok": true, "id": id, "started": false })),
            Err(e) => api_json(req, 400, &err(&e)),
        },
        ("POST", ["api", "free-memory"]) => match free_memory_inner(state) {
            Ok(rep) => api_json(req, 200, &serde_json::to_value(&rep).unwrap_or_default()),
            Err(e) => api_json(req, 400, &err(&e)),
        },
        ("POST", ["api", "watchdog", "dismiss"]) => {
            dismiss_watchdog_inner(state);
            api_json(req, 200, &serde_json::json!({ "ok": true }));
        }
        ("POST", ["api", "server-optimise"]) => match server_optimise_inner(state) {
            Ok(rep) => api_json(req, 200, &serde_json::to_value(&rep).unwrap_or_default()),
            Err(e) => api_json(req, 400, &err(&e)),
        },
        ("POST", ["api", "wired-limit"]) => match apply_wired_limit() {
            Ok(out) => api_json(req, 200, &serde_json::json!({ "ok": true, "output": out })),
            Err(e) => api_json(req, 500, &err(&e)),
        },
        // --- M29 PEV Mission Engine API (RBAC: missions:read/write/approve).
        ("GET", ["api", "v1", "missions"]) => {
            ensure_missions_loaded(state);
            match list_missions_from(state) {
                Ok(missions) => {
                    api_json(req, 200, &serde_json::json!({ "missions": missions }))
                }
                Err(e) => api_json(req, 503, &err(&e)),
            }
        }
        ("GET", ["api", "v1", "missions", id]) => {
            ensure_missions_loaded(state);
            match get_mission_from(state, id) {
                Ok(Some(m)) => api_json(req, 200, &serde_json::to_value(&m).unwrap_or_default()),
                Ok(None) => api_json(req, 404, &err(&format!("unknown mission '{id}'"))),
                Err(e) => api_json(req, 503, &err(&e)),
            }
        }
        ("POST", ["api", "v1", "missions"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let criteria: Vec<String> = v
                .get("criteria")
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let description = v.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string();
            match mission_create_inner(state, title, description, criteria) {
                Ok(m) => api_json(req, 201, &serde_json::to_value(&m).unwrap_or_default()),
                Err(e) => api_json(req, 400, &err(&e)),
            }
        }
        ("POST", ["api", "v1", "missions", id, "plan"]) => {
            let plan: MissionPlan = match serde_json::from_str(&body) {
                Ok(p) => p,
                Err(e) => return api_json(req, 400, &err(&format!("invalid plan: {e}"))),
            };
            mission_api_result(req, mission_set_plan_inner(state, id, plan))
        }
        ("POST", ["api", "v1", "missions", id, "transition"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let to: MissionState = match serde_json::from_value(v.get("to").cloned().unwrap_or_default()) {
                Ok(s) => s,
                Err(_) => return api_json(req, 400, &err("to must be a mission state name")),
            };
            let note = v.get("note").and_then(|x| x.as_str()).unwrap_or("");
            mission_api_result(req, mission_transition_inner(state, id, to, note))
        }
        ("POST", ["api", "v1", "missions", id, "approve"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let by = v.get("by").and_then(|x| x.as_str()).unwrap_or(role.as_str());
            let decision = v.get("decision").and_then(|x| x.as_str()).unwrap_or("");
            let note = v.get("note").and_then(|x| x.as_str()).unwrap_or("");
            mission_api_result(req, mission_approve_inner(state, id, by, decision, note))
        }
        ("POST", ["api", "v1", "missions", id, "events"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let detail = v.get("detail").and_then(|x| x.as_str()).unwrap_or("");
            mission_api_result(req, mission_event_inner(state, id, kind, detail))
        }
        ("POST", ["api", "v1", "missions", id, "artifacts"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
            mission_api_result(
                req,
                mission_artifact_inner(state, id, get("name"), get("kind"), get("content")),
            )
        }
        ("POST", ["api", "v1", "missions", id, "verify"]) => {
            let v: serde_json::Value = match serde_json::from_str(&body) {
                Ok(v) => v,
                Err(_) => return api_json(req, 400, &err("body must be JSON")),
            };
            let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
            mission_api_result(
                req,
                mission_verify_inner(state, id, get("criterion"), get("test"), get("status"), get("evidence")),
            )
        }
        _ => api_json(req, 404, &err("not found")),
    }
}

fn mission_api_result(req: tiny_http::Request, result: Result<Mission, String>) {
    match result {
        Ok(m) => api_json(req, 200, &serde_json::to_value(&m).unwrap_or_default()),
        Err(e) => {
            let code = if e.starts_with("unknown mission") { 404 } else { 400 };
            api_json(req, code, &serde_json::json!({ "error": e }));
        }
    }
}

fn list_missions_from(state: &ServerState) -> Result<Vec<Mission>, String> {
    let g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    Ok(g.missions.clone())
}

fn get_mission_from(state: &ServerState, id: &str) -> Result<Option<Mission>, String> {
    let g = state.0.lock().map_err(|e| e.to_string())?;
    mission_state_err(&g)?;
    Ok(g.missions.iter().find(|m| m.id == id).cloned())
}

fn start_api_server_inner(state: &ServerState, port: u16) -> Result<u16, String> {
    {
        let g = state.0.lock().map_err(|e| e.to_string())?;
        if let (Some(p), Some(flag)) = (g.api_port, &g.api_stop) {
            if p == port && !flag.load(Ordering::SeqCst) {
                return Ok(port);
            }
        }
    }
    if port_in_use(port) {
        return Err(format!("port {port} already in use; backend API not started"));
    }
    let server = tiny_http::Server::http((HOST, port))
        .map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let tokens = tokens_from_env();
    let rbac_label = if tokens.is_empty() {
        "loopback-dev (no tokens configured)"
    } else {
        "enabled"
    };
    let st = ServerState(Arc::clone(&state.0));
    let flag = Arc::clone(&stop);
    std::thread::spawn(move || {
        loop {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            match server.recv_timeout(Duration::from_millis(500)) {
                // Thread-per-request: one slow handler (agent-server probes,
                // long-polling events) must not stall the whole API. Shared
                // state is Mutex-protected; ServerState/tokens clone cheaply.
                Ok(Some(req)) => {
                    let st2 = ServerState(Arc::clone(&st.0));
                    let tokens2 = tokens.clone();
                    std::thread::spawn(move || handle_api_request(&st2, req, &tokens2));
                }
                Ok(None) => continue,
                Err(_) => continue,
            }
        }
    });
    {
        let mut g = state.0.lock().map_err(|e| e.to_string())?;
        g.api_stop = Some(stop);
        g.api_port = Some(port);
    }
    push_log(
        state,
        "api",
        format!(
            "backend API listening on http://127.0.0.1:{port} (rbac: {})",
            rbac_label
        ),
    );
    Ok(port)
}

#[tauri::command]
fn start_api_server(state: State<ServerState>, port: u16) -> Result<u16, String> {
    start_api_server_inner(&state, port)
}

#[tauri::command]
fn stop_api_server(state: State<ServerState>) -> Result<(), String> {
    let mut g = state.0.lock().map_err(|e| e.to_string())?;
    if let Some(flag) = g.api_stop.take() {
        flag.store(true, Ordering::SeqCst);
    }
    g.api_port = None;
    Ok(())
}

#[tauri::command]
fn api_status(state: State<ServerState>) -> ApiStatus {
    let (running, port) = match state.0.lock() {
        Ok(g) => (
            matches!(&g.api_stop, Some(f) if !f.load(Ordering::SeqCst)) && g.api_port.is_some(),
            g.api_port.unwrap_or(0),
        ),
        Err(_) => (false, 0),
    };
    ApiStatus {
        running,
        port,
        rbac_enabled: !tokens_from_env().is_empty(),
    }
}

fn sync_http_post_json(port: u16, path: &str, body: &serde_json::Value) -> bool {
    let Ok(addr) = format!("{HOST}:{port}").parse::<SocketAddr>() else { return false };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(600)) else { return false };
    let payload = serde_json::to_string(body).unwrap_or_default();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 256];
    match stream.read(&mut buf) {
        Ok(n) => String::from_utf8_lossy(&buf[..n]).contains(" 200 "),
        Err(_) => false,
    }
}

#[derive(Serialize)]
struct FreeReport {
    steps: Vec<String>,
    freed_mb: f64,
    system: SystemResources,
}

/// Memory-optimised release: stop only app-managed spawn children and
/// unload the router's loaded model (router mode only — standalone
/// servers identified by path-id are never touched). External/brew/
/// monitor processes are left alone.
fn free_memory_inner(state: &ServerState) -> Result<FreeReport, String> {
    let (before, _sys) = compute_resources(state, false);
    let before_total: f64 = before.iter().filter(|r| r.online).map(|r| r.mem_mb).sum();
    let mut steps = Vec::new();
    let controllable_ids: Vec<String> = before
        .iter()
        .filter(|r| r.controllable)
        .map(|r| r.id.clone())
        .collect();
    for id in &controllable_ids {
        // Same lifecycle routing as Server optimise (recovered orphans
        // provenance-verified before any signal).
        toggle_service_inner(state, id, false)?;
        steps.push(format!("stopped controllable service {id}"));
    }
    if let Some(v) = sync_http_get_json(ROUTER_PORT, "/models") {
        if let Some(arr) = models_list_array(&v) {
            for m in arr {
                let loaded = m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded");
                if loaded {
                    if let Some(id) = models_list_id(m) {
                        if sync_http_post_json(ROUTER_PORT, "/models/unload", &serde_json::json!({ "model": id })) {
                            steps.push(format!("unloaded router model {id}"));
                        }
                    }
                }
            }
        }
    }
    let (after, system) = compute_resources(state, false);
    let after_total: f64 = after.iter().filter(|r| r.online).map(|r| r.mem_mb).sum();
    let freed_mb = ((before_total - after_total).max(0.0) * 10.0).round() / 10.0;
    if steps.is_empty() {
        steps.push("nothing managed to free (no app-spawned services or loaded router model)".to_string());
    }
    Ok(FreeReport { steps, freed_mb, system })
}

#[tauri::command]
fn free_memory(state: State<ServerState>) -> Result<FreeReport, String> {
    free_memory_inner(&state)
}

// ---------------------------------------------------------------------------
// Watchdog: every 15 s evaluate parallel-heavy usage, memory pressure and
// swap activity; alert (popover/dashboard + best-effort macOS notification)
// with per-code 5-minute dedupe. Server optimise applies the pure plan:
// unload the router model and/or stop managed services, never externals.
// ---------------------------------------------------------------------------

fn watchdog_snapshot(state: &ServerState) -> Vec<WatchdogAlert> {
    match state.0.lock() {
        Ok(g) => g.watchdog_alerts.clone(),
        Err(_) => vec![],
    }
}

fn record_watchdog_alert(state: &ServerState, alert: WatchdogAlert) -> bool {
    let Ok(mut g) = state.0.lock() else { return false };
    let last = g.watchdog_last.get(&alert.code).copied().unwrap_or(0);
    if alert.at.saturating_sub(last) < 300 {
        return false;
    }
    g.watchdog_last.insert(alert.code.clone(), alert.at);
    g.watchdog_alerts.push(alert);
    while g.watchdog_alerts.len() > 20 {
        g.watchdog_alerts.remove(0);
    }
    true
}

fn notify_watchdog(state: &ServerState, alert: &WatchdogAlert) {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!(
        "display notification \"{}\" with title \"Local Server Management Studio\" subtitle \"{}\"",
        esc(&alert.message),
        esc(&alert.code)
    );
    let ok = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    push_log(state, "watchdog", format!("alert[{}] {} (notification sent={ok})", alert.code, alert.message));
}

fn watchdog_loop(state: ServerState) {
    let mut prev_swap: Option<u64> = None;
    let mut prev_swapout: Option<u64> = None;
    loop {
        std::thread::sleep(Duration::from_secs(15));
        let snap = reconcile_runtime(&state);
        let (resources, system) = (snap.resources.clone(), snap.system.clone());
        let vm = run_capture("vm_stat", &[]);
        let swap = parse_vm_swapins(&vm);
        let delta = prev_swap.map(|p| swap.saturating_sub(p)).unwrap_or(0);
        prev_swap = Some(swap);
        // D-040: also track swap-OUT rate and publish both as telemetry
        // (rates, not allocations — a static swap pool is not thrash).
        let swapout = parse_vm_swapouts(&vm);
        let delta_out = prev_swapout.map(|p| swapout.saturating_sub(p)).unwrap_or(0);
        prev_swapout = Some(swapout);
        if let Ok(mut g) = state.0.lock() {
            g.telemetry_swap_in_per_sec = delta as f64 / 15.0;
            g.telemetry_swap_out_per_sec = delta_out as f64 / 15.0;
        }
        if let Ok(mut g) = state.0.lock() {
            prune_alerts(&mut g.watchdog_alerts, epoch_secs());
        }
        // Self-heal the backend API so :8090 (dashboard) always returns,
        // even if its initial bind lost a race at launch.
        let api_dead = match state.0.lock() {
            Ok(g) => g.api_stop.is_none() || g.api_port.is_none(),
            Err(_) => false,
        };
        if api_dead {
            let _ = start_api_server_inner(&state, 8090);
        }
        for alert in evaluate_watchdog(&resources, &system, delta, 15, epoch_secs()) {
            if record_watchdog_alert(&state, alert.clone()) {
                notify_watchdog(&state, &alert);
            }
        }
        // PERF-04: policy-gated idle eviction (at most one per tick;
        // provider-verified; standalone servers never auto-evicted).
        if let Some(evicted) = run_idle_eviction(&state, &snap) {
            push_log(&state, "watchdog", format!("idle eviction: {evicted}"));
        }
    }
}

fn router_loaded_model() -> Option<String> {
    let v = sync_http_get_json(ROUTER_PORT, "/models")?;
    models_list_array(&v)?.iter().find_map(|m| {
        let loaded = m.get("status").and_then(|s| s.get("value")).and_then(|x| x.as_str()) == Some("loaded");
        if loaded {
            models_list_id(m)
        } else {
            None
        }
    })
}

#[derive(Serialize)]
struct OptimiseReport {
    steps: Vec<String>,
    advice: Vec<String>,
    freed_mb: f64,
    pressure_before: String,
    system: SystemResources,
}

fn server_optimise_inner(state: &ServerState) -> Result<OptimiseReport, String> {
    let (resources, system) = compute_resources(state, false);
    let loaded = router_loaded_model();
    let plan = plan_optimise(&resources, &system, loaded.as_deref());
    let before_total: f64 = resources.iter().filter(|r| r.online).map(|r| r.mem_mb).sum();
    let mut steps = Vec::new();
    if plan.unload_router {
        if let Some(id) = &loaded {
            if sync_http_post_json(ROUTER_PORT, "/models/unload", &serde_json::json!({ "model": id })) {
                steps.push(format!("unloaded router model {id}"));
            }
        }
    }
    for id in &plan.stop_managed {
        // Route through the lifecycle engine: recovered orphans are
        // provenance-verified before any signal (D-038), spawn children
        // stop as before.
        toggle_service_inner(state, id, false)?;
        steps.push(format!("stopped controllable service {id}"));
    }
    let (after, sys_after) = compute_resources(state, false);
    let after_total: f64 = after.iter().filter(|r| r.online).map(|r| r.mem_mb).sum();
    Ok(OptimiseReport {
        steps,
        advice: plan.advice,
        freed_mb: ((before_total - after_total).max(0.0) * 10.0).round() / 10.0,
        pressure_before: system.pressure.clone(),
        system: sys_after,
    })
}

#[tauri::command]
fn server_optimise(state: State<ServerState>) -> Result<OptimiseReport, String> {
    server_optimise_inner(&state)
}

fn dismiss_watchdog_inner(state: &ServerState) {
    if let Ok(mut g) = state.0.lock() {
        g.watchdog_alerts.clear();
    }
}

#[tauri::command]
fn dismiss_watchdog_alerts(state: State<ServerState>) {
    dismiss_watchdog_inner(&state);
}

fn apply_wired_limit_value(mb: u64) -> Result<String, String> {
    // One-click Metal wired-limit toggle (18944 on / 0 macOS default);
    // prompts for admin via GUI. Only those two schema values are allowed.
    if mb != 0 && mb.to_string() != WIRED_TARGET_MB {
        return Err(format!("invalid wired limit {mb} (allowed: 0 or {WIRED_TARGET_MB})"));
    }
    let script = format!(
        "do shell script \"/usr/sbin/sysctl iogpu.wired_limit_mb={mb}\" with administrator privileges"
    );
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(
            String::from_utf8_lossy(&out.stderr).trim().to_string()
                + &String::from_utf8_lossy(&out.stdout),
        )
    }
}

#[tauri::command]
fn apply_wired_limit() -> Result<String, String> {
    apply_wired_limit_value(18944)
}

#[tauri::command]
fn set_wired_limit(mb: u64) -> Result<String, String> {
    apply_wired_limit_value(mb)
}

// ---------------------------------------------------------------------------
// Status: router HTTP API + sysctl + registry probes
// ---------------------------------------------------------------------------


#[derive(Serialize)]
struct RouterState {
    online: bool,
    wired_mb: String,
    wired_ok: bool,
    models: serde_json::Value,
    router_managed: bool,
    ollama_online: bool,
    ollama_managed: bool,
    services: Vec<ServiceStatus>,
    resources: Vec<ResourceUsage>,
    system: SystemResources,
    preset_path: String,
    llama_bin: String,
    api_running: bool,
    api_port: u16,
    api_rbac: bool,
    watchdog_alerts: Vec<WatchdogAlert>,
}

// (probe_service removed: fetch_status now derives service state from
// the reconciler snapshot — one observation source for all surfaces.)

#[tauri::command]
async fn fetch_status(state: State<'_, ServerState>) -> Result<RouterState, String> {
    let wired_mb = Command::new("sysctl")
        .args(["-n", "iogpu.wired_limit_mb"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "unknown".into());
    let wired_ok = wired_mb == WIRED_TARGET_MB;

    // One reconciled snapshot drives services, resources, models and
    // router state consistently (D-028/D-030/D-035).
    let snap = reconcile_runtime(&state);
    let defs = load_services();
    let services: Vec<ServiceStatus> = snap
        .instances
        .iter()
        .filter_map(|inst| {
            let def = defs.iter().find(|d| d.id == inst.service_id)?;
            Some(ServiceStatus {
                id: def.id.clone(),
                name: def.name.clone(),
                port: def.port,
                probe: def.probe.clone(),
                control: def.control.clone(),
                description: def.description.clone(),
                online: inst.lifecycle == "running",
                managed: inst.managed,
                runtime_ownership: inst.runtime_ownership.clone(),
            })
        })
        .collect();
    // Models panel shows the router's models when it runs (:8083),
    // else the standalone serving :8080 (standalone has no load/unload).
    let owner_llama = snap
        .instances
        .iter()
        .find(|i| i.service_id == "llama-router" && i.lifecycle == "running")
        .cloned()
        .or_else(|| {
            snap.instances
                .iter()
                .find(|i| i.port == STANDALONE_27B_PORT && i.lifecycle == "running")
                .cloned()
        });
    let online = owner_llama.is_some();
    let models = serde_json::json!({ "data": snap
        .models
        .iter()
        .filter(|m| {
            owner_llama
                .as_ref()
                .map(|o| m.runtime_instance_id == o.instance_id)
                .unwrap_or(false)
        })
        .map(|m| serde_json::json!({ "id": m.model_id, "status": { "value": m.state } }))
        .collect::<Vec<_>>() });
    let ollama_svc = services.iter().find(|s| s.id == "ollama");
    let (resources, system) = (snap.resources.clone(), snap.system.clone());
    Ok(RouterState {
        resources,
        system,
        online,
        wired_mb,
        wired_ok,
        models,
        router_managed: managed_alive(&state, "llama-router"),
        ollama_online: ollama_svc.map(|s| s.online).unwrap_or(false),
        ollama_managed: managed_alive(&state, "ollama"),
        services,
        preset_path: resolve_models_ini().display().to_string(),
        llama_bin: resolve_llama_bin(),
        watchdog_alerts: match state.0.lock() {
            Ok(g) => g.watchdog_alerts.clone(),
            Err(_) => vec![],
        },
        api_running: matches!(&state.0.lock().map(|g| g.api_stop.clone()).unwrap_or_default(), Some(f) if !f.load(Ordering::SeqCst)),
        api_port: state.0.lock().map(|g| g.api_port).unwrap_or_default().unwrap_or(0),
        api_rbac: !tokens_from_env().is_empty(),
    })
}

#[tauri::command]
async fn switch_model(
    state: State<'_, ServerState>,
    action: String,
    model: String,
) -> Result<(), String> {
    if action != "load" && action != "unload" {
        return Err(format!("invalid action: {action}"));
    }
    if action == "load" {
        memory_guard_check(&state, "llama-router", &model)?;
    }
    let url = format!("{ROUTER_BASE}/models/{action}");
    let res = reqwest::Client::new()
        .post(&url)
        .json(&serde_json::json!({ "model": model }))
        .send()
        .await
        .map_err(|e| format!("POST {url}: {e}"))?;
    if res.status().is_success() {
        Ok(())
    } else {
        let status = res.status();
        let body = res.text().await.unwrap_or_default();
        Err(format!("POST {url} -> HTTP {status}: {}", body.chars().take(300).collect::<String>()))
    }
}

// ---------------------------------------------------------------------------
// AI agent hub: which agent clients (Qoder custom models, OpenCode, Shams AI,
// Ollama clients) point at which local endpoints, and are they reachable?
// Only displayName/baseUrl/model are read from agent configs -- never keys.
// ---------------------------------------------------------------------------



fn hub_status_for(base_url: &str) -> String {
    if base_url.starts_with("https://") {
        return "cloud".to_string();
    }
    let authority = base_url
        .strip_prefix("http://")
        .unwrap_or(base_url)
        .split('/')
        .next()
        .unwrap_or("");
    let port: u16 = authority
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(80);
    // host.docker.internal / localhost both resolve to this Mac from the
    // host's perspective, so probing 127.0.0.1:[::1] port is equivalent.
    if tcp_probe(port) {
        "online".to_string()
    } else {
        "offline".to_string()
    }
}

#[tauri::command]
fn get_hub_clients() -> Vec<HubClient> {
    let h = home();
    let mut clients = Vec::new();
    let mut push = |client: &str, name: String, base_url: String, model: String| {
        clients.push(HubClient {
            client: client.to_string(),
            status: hub_status_for(&base_url),
            name,
            base_url,
            model,
        });
    };

    if let Ok(text) = std::fs::read_to_string(h.join(".qoder/settings.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            for (name, base, model) in parse_qoder_hub(&v) {
                push("Qoder", name, base, model);
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(h.join(".config/opencode/opencode.json")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            for (name, base, model) in parse_opencode_hub(&v) {
                push("OpenCode", name, base, model);
            }
        }
    }
    // Shams AI connects by URL only (verified in its .env.example and the
    // shams-public-web container env), so the Bonsai folder move cannot
    // interrupt it as long as :8080/:11434 keep serving.
    push(
        "Shams AI",
        "Rails · BONSAI2_BASE_URL".to_string(),
        "http://127.0.0.1:8080/v1".to_string(),
        "bonsai-27b (standalone) / bonsai-27b (router)".to_string(),
    );
    push(
        "Shams AI",
        "Docker · BONSAI2_BASE_URL".to_string(),
        "http://host.docker.internal:8080/v1".to_string(),
        "bonsai-27b (standalone) / bonsai-27b (router)".to_string(),
    );
    push(
        "Shams AI",
        "Docker · OLLAMA_HOST".to_string(),
        "http://localhost:11434".to_string(),
        "ollama models".to_string(),
    );
    clients
}

// ---------------------------------------------------------------------------
// App: tray icon + standard maximized main window (Dock icon, no blur-hide)
// ---------------------------------------------------------------------------

fn toggle_popover(app: &tauri::AppHandle) {
    // Tray icon toggles the main app window (standard macOS behaviour:
    // click again to hide it back to the tray; Dock icon also works).
    if let Some(w) = app.get_webview_window("main") {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
        } else {
            let _ = w.unminimize();
            let _ = w.maximize();
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

fn open_big_window_inner(app: &tauri::AppHandle) -> Result<(), String> {
    // The main window IS the big maximized app window now; "open big
    // window" simply brings it to front, maximized.
    let w = app
        .get_webview_window("main")
        .ok_or_else(|| "main window not found".to_string())?;
    let _ = w.unminimize();
    let _ = w.maximize();
    w.show().map_err(|e| e.to_string())?;
    let _ = w.set_focus();
    Ok(())
}

#[tauri::command]
fn open_big_window(app: tauri::AppHandle) -> Result<(), String> {
    open_big_window_inner(&app)
}

pub fn run() {
    tauri::Builder::default()
        .manage(ServerState::default())
        .invoke_handler(tauri::generate_handler![
            fetch_status,
            toggle_service,
            toggle_router,
            toggle_ollama,
            switch_model,
            get_logs,
            get_hub_clients,
            submit_task,
            list_tasks,
            cancel_task,
            clear_finished_tasks,
            list_repos,
            repo_snapshot,
            debug_repo,
            start_api_server,
            stop_api_server,
            api_status,
            free_memory,
            server_optimise,
            dismiss_watchdog_alerts,
            get_agent_servers,
            stop_agent_server,
            restart_agent_server,
            adopt_agent_server,
            load_agent_profiles,
            save_agent_profile,
            delete_agent_profile,
            import_agent_profiles,
            export_agent_profiles,
            create_mission,
            set_mission_plan,
            transition_mission,
            approve_mission,
            record_mission_event,
            add_mission_artifact,
            verify_mission,
            list_missions,
            get_mission,
            open_big_window,
            apply_wired_limit,
            set_wired_limit,
            optimizer_overview,
            optimizer_set_profile,
            optimizer_dismiss_recommendation,
            optimizer_plan_generate,
            optimizer_plan_apply,
            optimizer_plan_cancel,
            optimizer_residency_pin
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Regular);

            let window = app.get_webview_window("main").expect("main window");
            #[cfg(target_os = "macos")]
            {
                use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};
                if let Err(e) = apply_vibrancy(
                    &window,
                    NSVisualEffectMaterial::Popover,
                    Some(NSVisualEffectState::Active),
                    None,
                ) {
                    eprintln!("local-server: vibrancy unavailable: {e}");
                }
            }
            // No hide-on-blur: this is a standard app window now; it stays
            // open when the user switches to other apps (Dock/tray toggles it).
            let state = app.state::<ServerState>();
            let state_for_tray = ServerState(Arc::clone(&state.0));
            // Native macOS menu bar (macos-design-guidelines §1). Menu build
            // failures are logged, never fatal to app startup.
            if let Err(e) = install_native_menu(app) {
                eprintln!("local-server: native menu unavailable: {e}");
            }
            let menu = MenuBuilder::new(app)
                .item(&MenuItemBuilder::with_id("open", "Open Local Server Management Studio").build(app)?)
                .item(&MenuItemBuilder::with_id("open_big", "Open big window").build(app)?)
                .item(&MenuItemBuilder::with_id("start_router", "Start router (:8083)").build(app)?)
                .item(&MenuItemBuilder::with_id("stop_router", "Stop router").build(app)?)
                .item(&MenuItemBuilder::with_id("start_ollama", "Start Ollama (:11434)").build(app)?)
                .item(&MenuItemBuilder::with_id("stop_ollama", "Stop Ollama").build(app)?)
                .item(&MenuItemBuilder::with_id("apply_limit", "Apply Metal limit 18944 MB").build(app)?)
                .separator()
                .item(&MenuItemBuilder::with_id("quit", "Quit Local Server Management Studio").build(app)?)
                .build()?;

            let mut tray = TrayIconBuilder::with_id("main-tray")
                .tooltip("Local Server Management Studio")
                .menu(&menu)
                .on_menu_event(move |app, event| {
                    let st = ServerState(Arc::clone(&state_for_tray.0));
                    match event.id().as_ref() {
                        "open" => {
                            let _ = open_big_window_inner(app);
                        }
                        "open_big" => {
                            let _ = open_big_window_inner(app);
                        }
                        "quit" => {
                            stop_all_spawned(&st);
                            app.exit(0);
                        }
                        "start_router" => {
                            std::thread::spawn(move || {
                                if let Err(e) = toggle_service_inner(&st, "llama-router", true) {
                                    push_log(&st, "llama-router", format!("start failed: {e}"));
                                }
                            });
                        }
                        "stop_router" => {
                            std::thread::spawn(move || {
                                let _ = toggle_service_inner(&st, "llama-router", false);
                            });
                        }
                        "start_ollama" => {
                            std::thread::spawn(move || {
                                if let Err(e) = toggle_service_inner(&st, "ollama", true) {
                                    push_log(&st, "ollama", format!("start failed: {e}"));
                                }
                            });
                        }
                        "stop_ollama" => {
                            std::thread::spawn(move || {
                                let _ = toggle_service_inner(&st, "ollama", false);
                            });
                        }
                        "apply_limit" => {
                            std::thread::spawn(move || {
                                let _ = apply_wired_limit();
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_popover(tray.app_handle());
                    }
                });
            // Dedicated monochrome template glyph (bars) so the tray icon is
            // always visible in light/dark menu bars; colour app icon as fallback.
            if let Ok(icon) = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png")) {
                tray = tray.icon(icon.clone()).icon_templated(icon);
            } else if let Some(icon) = app.default_window_icon().cloned() {
                tray = tray.icon(icon.clone()).icon_templated(icon);
            }
            tray.build(app)?;

            // Show the popover once on launch: a menu-bar-only app with a
            // hidden window otherwise looks like it "won't start" (there is
            // no Dock icon). It still auto-hides when focus is lost.
            let _ = window.maximize();
            let _ = window.show();
            let _ = window.set_focus();

            // Backend API auto-start (loopback :8090, RBAC via env tokens;
            // failure is logged, never blocks the menu-bar app itself).
            let api_state = ServerState(Arc::clone(&state.0));
            std::thread::spawn(move || {
                // Retry briefly: at relaunch the previous instance may
                // still hold :8090 for a moment (bind race left the
                // dashboard dead with no retry in the first version).
                for attempt in 0..6 {
                    match start_api_server_inner(&api_state, 8090) {
                        Ok(_) => break,
                        Err(e) => {
                            push_log(&api_state, "api", format!("backend API auto-start attempt {} failed: {e}", attempt + 1));
                            std::thread::sleep(Duration::from_secs(2));
                        }
                    }
                }
            });

            // Watchdog: parallel-heavy / pressure / swap alerts every 15 s.
            let wd_state = ServerState(Arc::clone(&state.0));
            std::thread::spawn(move || watchdog_loop(wd_state));

            // PERF-06 telemetry sampler: 3s system samples (spec §4.3),
            // ~2h ring capacity, feeds /optimizer/telemetry/history.
            let tel_state = ServerState(Arc::clone(&state.0));
            std::thread::spawn(move || telemetry_loop(tel_state));

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running local-server");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        can_afford_model, gateway_upstream_port, validate_repo_def, validate_service_def,
    };

    #[test]
    fn services_registry_parses() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/services.json");
        let defs = load_services_from(&path).expect("services.json must parse");
        let ids: Vec<&str> = defs.iter().map(|d| d.id.as_str()).collect();
        for want in ["llama-router", "qwen4-standalone", "ollama", "postgresql@18", "redis", "minio"] {
            assert!(ids.contains(&want), "missing service {want}");
        }
        assert!(defs.iter().all(|d| d.port != 0));
        let agent_ids: Vec<&str> = defs
            .iter()
            .filter(|d| d.agent_server)
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(agent_ids.len(), 6, "agent_server flags: {agent_ids:?}");
        assert!(process_matches("bonsai-27b-standalone", "/x/llama-server -m /m/bonsai2-gguf/27B/model.gguf"));
        assert!(!process_matches("llama-router", "/x/llama-server -m /m/bonsai2-gguf/27B/model.gguf"));
        assert!(process_matches("llama-router", "/x/llama-server --models-preset /m.ini"));
        assert!(process_matches("ollama", "/Applications/Ollama.app/Contents/Resources/ollama serve"));
        assert!(!process_matches("ollama", "/Applications/Ollama.app/Contents/MacOS/Ollama"));
        assert!(process_matches("twil-8b", "/x/llama-server -m /m/TwIL-8B-Q4_K_M-balanced.gguf --alias twil-8b"));
        assert!(!process_matches("twil-8b", "/x/llama-server -m /m/other.gguf"));
        assert_eq!(expected_exe_substr("twil-8b"), Some("llama-server"));
        // Controllable regression: offline services must never be
        // controllable (the None==None bug made optimise churn no-op
        // stops across stopped services); ollama excluded even running.
        assert!(!controllable_for(false, "minio", None, None, false));
        assert!(!controllable_for(false, "llama-router", None, None, false));
        assert!(controllable_for(true, "twil-8b", None, Some(9), true));
        assert!(controllable_for(false, "qwen4-standalone", Some(67418), Some(67418), true));
        assert!(!controllable_for(false, "qwen4-standalone", Some(67418), Some(999), true));
        assert!(!controllable_for(false, "qwen4-standalone", Some(67418), Some(67418), false));
        assert!(!controllable_for(false, "ollama", Some(5), Some(5), true));
    }

    #[test]
    fn placeholders_substituted() {
        let out = subst(
            "{home}/x/{llama_bin}/{ollama_bin}/{preset}",
            "/bin/llama",
            "/bin/ollama",
            Path::new("/tmp/models.ini"),
            Path::new("/home/u"),
        );
        assert_eq!(out, "/home/u/x//bin/llama//bin/ollama//tmp/models.ini");
    }

    #[test]
    fn lazy_mode_filtered_only_when_unsupported() {
        let args: Vec<String> = ["--load-mode", "mmap", "--lazy-mode", "on", "-c", "1"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            filter_lazy_mode(&args, false),
            vec!["--load-mode", "mmap", "-c", "1"]
        );
        assert_eq!(filter_lazy_mode(&args, true), args);
    }

    #[test]
    fn hub_parsers_extract_endpoints_without_secrets() {
        let qoder: serde_json::Value = serde_json::json!({
            "providers": {
                "p1": {
                    "displayName": "Bonsai 2 27B (local)",
                    "baseUrl": "http://127.0.0.1:8080/v1",
                    "apiKey": "DO-NOT-LEAK",
                    "model": "/some/model.gguf"
                }
            }
        });
        let got = parse_qoder_hub(&qoder);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, "http://127.0.0.1:8080/v1");
        assert!(!format!("{got:?}").contains("DO-NOT-LEAK"));

        let oc: serde_json::Value = serde_json::json!({
            "provider": {
                "ollama": {
                    "options": { "baseURL": "http://localhost:11434/v1", "apiKey": "DO-NOT-LEAK" },
                    "models": { "qwen3-coder:30b": {}, "deepseek-r1:8b": {} }
                }
            }
        });
        let got = parse_opencode_hub(&oc);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "ollama");
        assert!(got[0].2.contains("qwen3-coder:30b"));
        assert!(!format!("{got:?}").contains("DO-NOT-LEAK"));
        assert_eq!(hub_status_for("https://opencode.ai/zen/v1"), "cloud");
    }

    #[test]
    fn central_schema_and_task_rules() {
        // config/schema.json is the contract: it must define the enums the
        // Model layer enforces, and services.json must validate against them.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/schema.json");
        let text = std::fs::read_to_string(&path).expect("schema.json must exist");
        let schema: serde_json::Value = serde_json::from_str(&text).expect("schema must parse");
        for needle in ["\"spawn\"", "\"brew\"", "\"monitor\"", "\"queued\"", "\"running\"", "\"llama-router\""] {
            assert!(text.contains(needle), "schema missing {needle}");
        }
        assert!(schema.get("$defs").is_some());

        // Validator rejects schema-invalid services.
        let bad: ServiceDef = serde_json::from_value(serde_json::json!({
            "id": "Bad ID!", "name": "x", "port": 0, "probe": "nope", "control": "explode"
        }))
        .expect("shape parses");
        assert!(validate_service_def(&bad).is_err());

        // Task state machine (central schema transitions).
        assert!(can_transition("queued", "running"));
        assert!(can_transition("running", "completed"));
        assert!(!can_transition("completed", "running"));
        assert!(!can_transition("cancelled", "running"));

        // Task requests route per service; bad submissions are rejected.
        let (url, body) = build_task_request("llama-router", "qwen4-35b", "hi").unwrap();
        assert!(url.ends_with("/v1/chat/completions"));
        assert_eq!(body["model"], "qwen4-35b");
        let (url, body) = build_task_request("ollama", "deepseek-r1:8b", "hi").unwrap();
        assert!(url.ends_with("/api/chat"));
        assert_eq!(body["model"], "deepseek-r1:8b");
        assert_eq!(body["options"]["num_ctx"], 8192);
        let (url, body) = build_task_request("qwen4-standalone", "qwen4-35b", "hi").unwrap();
        assert_eq!(url, "http://127.0.0.1:8081/v1/chat/completions");
        assert_eq!(body["model"], "qwen4-35b");
        assert!(validate_task_submission("Repo agent", "qwen4-standalone", "qwen4-35b", "hi").is_ok());
        assert!(validate_task_submission("Qoder", "llama-router", "m", "   ").is_err());
        assert!(validate_task_submission("Nobody", "llama-router", "m", "hi").is_err());
        assert!(validate_task_submission("Qoder", "llama-router", "m", "hi").is_ok());
        assert!(validate_task_submission("Repo agent", "llama-router", "m", "hi").is_ok());

        // Gateway catalogue: stable logical IDs + capabilities (D-012/D-018).
        let ids: Vec<&str> = LOGICAL_MODELS.iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            vec!["bonsai-27b", "bonsai-2b", "qwen4-35b", "deepseek-r1-8b", "nomic-embed-text", "twil-8b"]
        );
        let emb = logical_model("nomic-embed-text").expect("embeddings model");
        assert!(emb.embeddings && !emb.chat);
        assert_eq!(gateway_upstream_port("ollama"), 11434);
        assert_eq!(gateway_upstream_port("llama-router"), 8083);
        assert_eq!(gateway_upstream_port("bonsai-27b-standalone"), 8080);
        assert_eq!(gateway_upstream_port("twil-8b"), 8084);
        assert!(logical_model("no-such-model").is_none());
    }

    #[test]
    fn repos_registry_parses_and_validates() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/repos.json");
        let repos = load_repos_from(&path).expect("repos.json must validate against the central schema");
        let ids: Vec<&str> = repos.iter().map(|r| r.id.as_str()).collect();
        for want in ["local-server", "bonsai227b", "shams-ai"] {
            assert!(ids.contains(&want), "missing repo {want}");
        }
        let bad: RepoDef = serde_json::from_value(serde_json::json!({
            "id": "ok-id", "name": "x", "path": "relative/path"
        }))
        .expect("shape parses");
        assert!(validate_repo_def(&bad).is_err(), "relative repo paths must be rejected");
    }

    #[test]
    fn rbac_matrix_and_tokens() {
        let tokens: std::collections::HashMap<String, String> = [
            ("admintok".to_string(), "admin".to_string()),
            ("optok".to_string(), "operator".to_string()),
            ("viewtok".to_string(), "viewer".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(role_for_token(&tokens, "optok").as_deref(), Some("operator"));
        assert_eq!(role_for_token(&tokens, "wrong"), None);
        assert_eq!(role_for_token(&tokens, ""), None);
        assert!(role_allows("viewer", "read"));
        assert!(!role_allows("viewer", "tasks:submit"));
        assert!(role_allows("operator", "tasks:submit"));
        assert!(role_allows("operator", "tasks:cancel"));
        assert!(!role_allows("operator", "services:toggle"));
        assert!(role_allows("admin", "services:toggle"));
        assert!(role_allows("admin", "wired:apply"));
        assert!(!role_allows("admin", "bogus:action"));
    }

    #[test]
    fn activity_aggregation_buckets() {
        let mk = |created_at: u64, status: &str, model: &str, prompt: &str, result: &str| TaskRecord {
            id: format!("t-{created_at}"),
            agent: "Qoder".to_string(),
            service: "llama-router".to_string(),
            model: model.to_string(),
            prompt: prompt.to_string(),
            status: status.to_string(),
            result: result.to_string(),
            error: String::new(),
            created_at,
            started_at: None,
            finished_at: None,
        };
        let tasks = vec![
            mk(1000, "completed", "bonsai-2b", "hello", "world!"),
            mk(1000 + 3700, "failed", "bonsai-2b", "again please", ""),
            mk(1000 + 7200, "completed", "qwen4-35b", "q", "answer"),
            mk(500, "completed", "bonsai-2b", "out of range", "x"),
        ];
        let report = aggregate_activity(&tasks, 1000, 1000 + 48 * 3600);
        assert_eq!(report.bucket_secs, 3600);
        assert_eq!(report.buckets.len(), 48);
        assert_eq!(report.buckets[0].tasks, 1);
        assert_eq!(report.buckets[0].result_chars, 6);
        assert_eq!(report.buckets[1].failed, 1);
        assert_eq!(report.totals.tasks, 3);
        assert_eq!(report.totals.completed, 2);
        assert_eq!(report.per_model.len(), 2);
        assert_eq!(report.per_model[0].model, "bonsai-2b");
        assert_eq!(report.per_model[0].tasks, 2);
    }

    #[test]
    fn ps_and_lsof_parsing_with_subtree() {
        let rows = parse_ps_output(
            "    1     0   0.1  2048\n  100     1  12.5 102400\n  101   100   3.0  51200\n  200     1   1.0 10240\nbad line\n",
        );
        assert_eq!(rows.len(), 4);
        let (cpu, rss) = subtree_usage(&rows, 100);
        assert!((cpu - 15.5).abs() < 0.01);
        assert_eq!(rss, 153600);
        assert_eq!(subtree_usage(&rows, 999), (0.0, 0));

        let lsof = "COMMAND     PID     USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME\n\
                    ollama    4269    sham4    4u  IPv6 0x12345678      0t0  TCP *:11434 (LISTEN)\n\
                    llama-ser 4273    sham4    5u  IPv4 0x87654321      0t0  TCP 127.0.0.1:8080 (LISTEN)\n";
        let map = parse_lsof_port_pids(lsof);
        assert_eq!(map.get(&11434), Some(&4269));
        assert_eq!(map.get(&8080), Some(&4273));
    }

    #[test]
    fn memory_guard_estimates_and_pressure() {
        assert_eq!(pressure_level(6144), "ok");
        assert_eq!(pressure_level(6143), "elevated");
        assert_eq!(pressure_level(2048), "elevated");
        assert_eq!(pressure_level(2047), "high");
        assert_eq!(pressure_level(1024), "high");
        assert_eq!(pressure_level(1023), "critical");
        assert_eq!(estimate_model_mb("/x/Ternary-Bonsai-2-27B-PQ2_0.gguf"), 7500);
        assert_eq!(estimate_model_mb("unsloth/Qwen4-35B-A3B"), 12000);
        assert_eq!(estimate_model_mb("deepseek-r1:8b"), 6000);
        assert!(can_afford_model(8500, 7500, 0));
        assert!(!can_afford_model(2000, 12000, 0));
        assert!(can_afford_model(8500, 12000, 7500)); // router switch credit
        assert!(!can_afford_model(8500, 12000, 0));

        // Duplicate-task detection (anti stuck-retry): identical queued/
        // running task within 60s counts as duplicate; older/other-agent don't.
        let mk = |created_at: u64, prompt: &str| TaskRecord {
            id: format!("t-{created_at}"),
            agent: "Repo agent".to_string(),
            service: "llama-router".to_string(),
            model: "bonsai-2b".to_string(),
            prompt: prompt.to_string(),
            status: "running".to_string(),
            result: String::new(),
            error: String::new(),
            created_at,
            started_at: Some(created_at),
            finished_at: None,
        };
        let tasks = vec![mk(1000, "q")];
        assert!(is_duplicate_task(&tasks, "Repo agent", "llama-router", "bonsai-2b", "q", 1030));
        assert!(!is_duplicate_task(&tasks, "Repo agent", "llama-router", "bonsai-2b", "q", 2000));
        assert!(!is_duplicate_task(&tasks, "Qoder", "llama-router", "bonsai-2b", "q", 1030));

        // Runtime reconciler pure rules: endpoint conflicts + logical mapping.
        let mk_inst = |service_id: &str, lifecycle: &str, pid: Option<u32>| RuntimeInstance {
            instance_id: format!("{service_id}:x"),
            service_id: service_id.to_string(),
            pid,
            process_ids: pid.map(|p| vec![p]).unwrap_or_default(),
            endpoint: None,
            lifecycle: lifecycle.to_string(),
            health: "healthy".to_string(),
            readiness: "ready".to_string(),
            port: 8080,
            ownership: "external".to_string(),
            adoption: "none".to_string(),
            endpoint_conflict: String::new(),
            conflict_owner_pid: None,
            conflict_owner_service_id: String::new(),
            conflict_owner_ownership: String::new(),
            runtime_ownership: if lifecycle == "running" { "supervised".to_string() } else { "none".to_string() },
            configured_manager: "spawn".to_string(),
            cpu_percent: 0.0,
            mem_mb: 9000.0,
            rss_mb: 9000.0,
            managed: false,
            last_error: String::new(),
        };
        let mut insts = vec![
            mk_inst("llama-router", "stopped", None),
            mk_inst("bonsai-27b-standalone", "running", Some(4273)),
        ];
        apply_endpoint_conflicts(&mut insts);
        assert!(insts[0].endpoint_conflict.contains("bonsai-27b-standalone"));
        assert!(insts[0].endpoint_conflict.contains("4273"));
        assert!(insts[1].endpoint_conflict.is_empty());
        // Structured conflict records the ACTUAL owner + verified ownership.
        assert_eq!(insts[0].conflict_owner_pid, Some(4273));
        assert_eq!(insts[0].conflict_owner_service_id, "bonsai-27b-standalone");
        assert_eq!(insts[0].conflict_owner_ownership, "supervised");
        assert_eq!(
            logical_for_upstream("llama-router", "/m/bonsai2-gguf/27B/model.gguf").map(|m| m.id),
            Some("bonsai-27b")
        );
        assert_eq!(
            logical_for_upstream("ollama", "deepseek-r1:8b").map(|m| m.id),
            Some("deepseek-r1-8b")
        );
        assert!(logical_for_upstream("ollama", "unknown:latest").is_none());

        // Generic LaunchAgent plist: label, spec mirroring, XML escaping.
        let plist = launchagent_plist(
            "com.sham4.local-server.bonsai-27b-standalone",
            "/bin/llama-server",
            &["-m".to_string(), "/tmp/a&b.gguf".to_string()],
            "/tmp/out.log",
            "/tmp/err.log",
        );
        assert!(plist.contains("com.sham4.local-server.bonsai-27b-standalone"));
        assert!(plist.contains("/bin/llama-server"));
        assert!(plist.contains("/tmp/a&amp;b.gguf"));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(!plist.contains("/tmp/a&b.gguf"));
    }

    #[test]
    fn verified_ownership_regression() {
        use crate::model::{
            adoption_state, brew_service_started, can_load_concurrently, capabilities_for_runtime,
            cmdline_exe_matches, configured_manager_for, expected_exe_substr, legacy_ownership,
            model_budget_mb, parse_lstart_epoch, parse_utc_offset_secs, provenance_matches,
            runtime_ownership_for, LaunchProvenance,
        };
        // Apple Silicon budget: 24 GB total, 18944 wired → 16896 budget.
        assert_eq!(model_budget_mb(24576, 18944), 16896);
        assert_eq!(model_budget_mb(24576, 0), 22528);
        assert!(can_load_concurrently(true, 0.0, 11500, 16896));
        assert!(!can_load_concurrently(true, 9000.0, 11500, 16896));
        assert!(can_load_concurrently(false, 2000.0, 8000, 16896));
        assert!(!can_load_concurrently(false, 12000.0, 8000, 16896));
        // Adoption: pending only while an unmanaged process is RUNNING;
        // stopped + manager configured reads adopted, never pending.
        assert_eq!(adoption_state(true, true, true), "adopted");
        assert_eq!(adoption_state(false, true, true), "pending");
        assert_eq!(adoption_state(false, false, true), "adopted");
        assert_eq!(adoption_state(false, false, false), "none");
        assert_eq!(adoption_state(false, true, false), "none");
        // Supervised child → supervised (never "external").
        assert_eq!(
            runtime_ownership_for("spawn", true, false, false, false, false, true),
            "supervised"
        );
        // Provenance-only (previous app instance) → orphaned, NOT supervised.
        assert_eq!(
            runtime_ownership_for("spawn", false, false, true, false, false, true),
            "app_orphaned"
        );
        // Recovered orphan → recovered (controllable after re-verification).
        assert_eq!(
            runtime_ownership_for("spawn", false, true, true, false, false, true),
            "recovered"
        );
        // LaunchAgent pid-verified; GUI-displaced serve → external.
        assert_eq!(
            runtime_ownership_for("spawn", false, false, false, true, false, true),
            "launchagent"
        );
        assert_eq!(
            runtime_ownership_for("spawn", false, false, false, false, false, true),
            "external"
        );
        // Homebrew requires brew-verified started; monitor stays monitor.
        assert_eq!(
            runtime_ownership_for("brew", false, false, false, false, true, true),
            "homebrew"
        );
        assert_eq!(
            runtime_ownership_for("brew", false, false, false, false, false, true),
            "external"
        );
        assert_eq!(
            runtime_ownership_for("monitor", false, false, false, false, false, true),
            "monitor"
        );
        assert_eq!(
            runtime_ownership_for("spawn", true, false, false, false, false, false),
            "none"
        );
        // Capabilities follow verified control only.
        let orphan = capabilities_for_runtime("app_orphaned", "spawn", true, false);
        assert!(!orphan.stop && !orphan.restart && !orphan.start);
        let supervised = capabilities_for_runtime("supervised", "spawn", true, false);
        assert!(supervised.stop && supervised.restart);
        let recovered = capabilities_for_runtime("recovered", "spawn", true, false);
        assert!(recovered.stop && recovered.restart);
        let external = capabilities_for_runtime("external", "spawn", true, false);
        assert!(!external.stop && !external.restart && !external.start);
        // Start re-enables once nothing confirmed/conflicts (port free).
        let stopped = capabilities_for_runtime("none", "spawn", false, false);
        assert!(stopped.start && stopped.restart && !stopped.stop);
        let conflicted = capabilities_for_runtime("none", "spawn", false, true);
        assert!(!conflicted.start && !conflicted.restart);
        // Legacy projection derives from runtime ownership.
        assert_eq!(legacy_ownership("supervised", "external"), "app_spawn");
        assert_eq!(legacy_ownership("app_orphaned", "app_spawn"), "external");
        assert_eq!(legacy_ownership("none", "app_spawn"), "app_spawn");
        // Configured manager is intent only.
        assert_eq!(configured_manager_for("ollama", "spawn", false), "launchagent");
        assert_eq!(configured_manager_for("bonsai-27b-standalone", "spawn", true), "launchagent");
        assert_eq!(configured_manager_for("bonsai-27b-standalone", "spawn", false), "spawn");
        assert_eq!(configured_manager_for("redis", "brew", false), "homebrew");
        // Provenance: service + pid + start-time window (pid-reuse guard).
        let recs = vec![LaunchProvenance {
            service_id: "bonsai-27b-standalone".to_string(),
            pid: 2512,
            started_at: 1_797_344_000,
            pgid: Some(2512),
        }];
        assert!(provenance_matches(&recs, "bonsai-27b-standalone", 2512, 1_797_344_005));
        assert!(!provenance_matches(&recs, "bonsai-27b-standalone", 2512, 1_797_344_060));
        assert!(!provenance_matches(&recs, "bonsai-27b-standalone", 9999, 1_797_344_000));
        assert!(!provenance_matches(&recs, "llama-router", 2512, 1_797_344_000));
        // lstart + offset parsing (2026-12-15 19:45:06 at +05:30).
        assert_eq!(parse_utc_offset_secs("+0530"), Some(19800));
        assert_eq!(parse_utc_offset_secs("-0400"), Some(-14400));
        assert_eq!(
            parse_lstart_epoch("Tue Dec 15 19:45:06 2026", 19800),
            Some(1797344106)
        );
        assert_eq!(parse_lstart_epoch("garbage", 0), None);
        // brew services list parsing.
        let brew = "Name Status User File\nredis started sham4 ~/redis.plist\nmongodb stopped sham4 ~/m.plist\n";
        assert!(brew_service_started(brew, "redis"));
        assert!(!brew_service_started(brew, "mongodb"));
        assert!(!brew_service_started(brew, "postgresql@18"));
        // Discovery exe guard: shells mentioning the model path must not
        // match; only the real server executable does.
        assert_eq!(expected_exe_substr("qwen4-standalone"), Some("llama-server"));
        assert_eq!(expected_exe_substr("ollama"), Some("ollama"));
        assert!(cmdline_exe_matches(
            "/Users/sham4/local-server/bonsai227b/bin/mac/llama-server -hf unsloth/Qwen4-35B-A3B-GGUF:UD-IQ2_XS",
            "llama-server"
        ));
        assert!(!cmdline_exe_matches(
            "/bin/zsh -c ls ~/.cache/huggingface/hub/models--unsloth--Qwen4-35B-A3B-GGUF",
            "llama-server"
        ));
        assert!(cmdline_exe_matches(
            "/Applications/Ollama.app/Contents/Resources/ollama serve",
            "ollama"
        ));
        assert!(!cmdline_exe_matches("", "llama-server"));
        // Low-residency watchdog: CPU-active but ~no resident model.
        let mk_res = |cpu: f64, mem: f64, rss: f64| ResourceUsage {
            id: "qwen4-standalone".to_string(),
            name: "Qwen4 35B standalone".to_string(),
            port: 8081,
            control: "spawn".to_string(),
            pid: Some(62085),
            control_pid: Some(62085),
            cpu_percent: cpu,
            mem_mb: mem,
            rss_mb: rss,
            online: true,
            managed: true,
            controllable: true,
        };
        let sys = SystemResources {
            total_mem_mb: 24576,
            used_mem_mb: 12000,
            free_mem_mb: 8000,
            pressure: "ok".to_string(),
            wired_limit_mb: "18944".to_string(),
            wired_ok: true,
            compressed_mb: 0,
            swap_used_mb: 0,
            swap_in_per_sec: 0.0,
            swap_out_per_sec: 0.0,
            gpu_metrics_available: false,
        };
        let alerts = evaluate_watchdog(&[mk_res(40.0, 39.0, 16.5)], &sys, 0, 15, 1000);
        assert!(alerts.iter().any(|a| a.code == "low_residency_active"));
        // Resident model (large RSS) must not alert even when busy.
        let alerts2 = evaluate_watchdog(&[mk_res(40.0, 3000.0, 9300.0)], &sys, 0, 15, 1000);
        assert!(!alerts2.iter().any(|a| a.code == "low_residency_active"));
        // Idle small process must not alert.
        let alerts3 = evaluate_watchdog(&[mk_res(0.5, 39.0, 16.5)], &sys, 0, 15, 1000);
        assert!(!alerts3.iter().any(|a| a.code == "low_residency_active"));
    }

    #[test]
    fn watchdog_and_optimise_rules() {
        let res = |id: &str, mem_mb: f64, managed: bool| ResourceUsage {
            id: id.to_string(),
            name: id.to_string(),
            port: 1,
            control: "spawn".to_string(),
            pid: Some(match id {
                "a" => 1,
                "b" => 2,
                _ => 3,
            }),
            control_pid: Some(match id {
                "a" => 1,
                "b" => 2,
                _ => 3,
            }),
            cpu_percent: 0.0,
            mem_mb,
            rss_mb: mem_mb,
            online: true,
            managed,
            // Fixture semantics: managed == controllable. The runtime
            // ollama exclusion lives in compute_resources, not the plan.
            controllable: managed,
        };
        let sys = |free: u64| SystemResources {
            total_mem_mb: 24576,
            used_mem_mb: 24576 - free,
            free_mem_mb: free,
            pressure: pressure_level(free).to_string(),
            wired_limit_mb: "18944".to_string(),
            wired_ok: true,
            compressed_mb: 0,
            swap_used_mb: 0,
            swap_in_per_sec: 0.0,
            swap_out_per_sec: 0.0,
            gpu_metrics_available: false,
        };
        // Parallel heavy usage alerts; single heavy does not.
        let alerts = evaluate_watchdog(
            &[res("a", 8000.0, false), res("b", 9000.0, false)],
            &sys(8000),
            0,
            15,
            100,
        );
        assert!(alerts.iter().any(|a| a.code == "parallel_heavy"));
        // Same pid listed twice must not double-count as parallel heavy.
        let dup_alerts = evaluate_watchdog(
            &[res("a", 9000.0, false), res("a", 9000.0, false)],
            &sys(8000),
            0,
            15,
            100,
        );
        assert!(!dup_alerts.iter().any(|a| a.code == "parallel_heavy"));
        let alerts = evaluate_watchdog(&[res("a", 8000.0, false)], &sys(8000), 0, 15, 100);
        assert!(alerts.is_empty(), "single heavy + healthy RAM must not alert: {alerts:?}");
        // Pressure + swap thrash.
        let alerts = evaluate_watchdog(&[], &sys(1000), 3000, 15, 100);
        assert!(alerts.iter().any(|a| a.code == "pressure_critical"));
        assert!(alerts.iter().any(|a| a.code == "swap_thrash"));
        assert_eq!(parse_vm_swapins("Pages free: 1.\nSwapins: 4242.\n"), 4242);

        // Optimise plan: critical pressure unloads router + stops managed.
        let plan = plan_optimise(
            &[res("llama-router", 7000.0, false), res("ollama", 300.0, true)],
            &sys(1000),
            Some("bonsai-27b"),
        );
        assert!(plan.unload_router);
        assert_eq!(plan.stop_managed, vec!["ollama".to_string()]);
        assert!(plan.advice.iter().any(|s| s.contains("external heavy")));
        // Healthy single-heavy: no destructive action.
        let plan = plan_optimise(&[res("llama-router", 7000.0, true)], &sys(9000), Some("bonsai-27b"));
        assert!(!plan.unload_router && plan.stop_managed.is_empty());
        assert!(plan.advice.iter().any(|s| s.contains("already optimal")));
        // Recovered (controllable) services are stopped under pressure;
        // non-controllable externals are only advised on — never signalled.
        let plan = plan_optimise(
            &[res("bonsai-27b-standalone", 9000.0, false), res("qwen4-standalone", 1000.0, true)],
            &sys(1000),
            None,
        );
        assert_eq!(plan.stop_managed, vec!["qwen4-standalone".to_string()]);
        assert!(plan.advice.iter().any(|s| s.contains("external heavy")));
    }

    #[test]
    fn perf10_11_12_pure_rules() {
        use crate::model::{
            collective_plan, rank_models_for_task, BenchmarkRecord, CollectiveStageReq, ModelOutcome,
        };
        let outcomes = vec![
            ModelOutcome { model_id: "bonsai-2b".to_string(), at: 100, ok: true, gen_tok_s: Some(40.0), ttft_ms: Some(300) },
            ModelOutcome { model_id: "qwen4-35b".to_string(), at: 100, ok: true, gen_tok_s: Some(12.0), ttft_ms: Some(2000) },
            ModelOutcome { model_id: "qwen4-35b".to_string(), at: 90, ok: false, gen_tok_s: None, ttft_ms: None },
        ];
        // fast prefers the lightweight, successful, fast model.
        let fast = rank_models_for_task(&outcomes, &[], "fast");
        assert_eq!(fast[0].0, "bonsai-2b");
        // deep still ranks the heavy model (it has evidence).
        let deep = rank_models_for_task(&outcomes, &[], "deep");
        assert!(deep.iter().any(|(m, _)| m == "qwen4-35b"));
        // no evidence => not ranked (honest, not guessed).
        assert!(!rank_models_for_task(&[], &[], "balanced").iter().any(|(m, _)| m == "twil-8b"));
        // benchmark baselines feed the ranking.
        let bench = vec![BenchmarkRecord {
            model_id: "deepseek-r1-8b".to_string(), at: 10, ok: true, load_secs: None,
            ttft_ms: Some(500), gen_tok_s: Some(30.0), peak_footprint_mb: None, peak_rss_mb: None,
            queue_wait_ms: 0, prompt_tokens: 0, completion_tokens: 0, total_secs: 0.0, error: String::new(),
        }];
        let r = rank_models_for_task(&[], &bench, "balanced");
        assert_eq!(r[0].0, "deepseek-r1-8b");
        // sequential plan: loaded stage runs; next heavy stage unloads first.
        let stages = vec![
            CollectiveStageReq { model: "bonsai-2b".to_string(), prompt: "a".to_string(), max_tokens: 64 },
            CollectiveStageReq { model: "qwen4-35b".to_string(), prompt: "b".to_string(), max_tokens: 64 },
        ];
        let loaded = vec!["bonsai-2b".to_string()];
        let unloadable = vec!["bonsai-2b".to_string(), "qwen4-35b".to_string()];
        let plan = collective_plan(&stages, "sequential", &loaded, &unloadable);
        assert_eq!(plan[0].action, "run");
        assert_eq!(plan[1].action, "run_after_unload");
        assert!(plan[1].reason.contains("bonsai-2b"));
        // parallel mode refused on this machine class.
        let par = collective_plan(&stages, "parallel", &loaded, &unloadable);
        assert!(par.iter().all(|s| s.action == "reject"));
    }

    #[test]
    fn t014_memory_checks() {
        use crate::model::memory_checks;
        // Healthy machine: swap ok, wired ok → no fix hints on those.
        let checks = memory_checks(9000, "ok", 0, 3, "qwen4-standalone", true, 1400.0, true, true, "18944");
        assert_eq!(checks.len(), 5);
        assert!(checks.iter().all(|c| c.status == "ok" || !c.fix_hint.is_empty()));
        // Swap thrash (3000 pages/s) → fail + hint.
        let c = memory_checks(9000, "ok", 9000, 3, "a", true, 10.0, true, true, "18944");
        assert!(c.iter().any(|x| x.label.contains("swap") && x.status == "fail" && !x.fix_hint.is_empty()));
        // Wired reset → warn + user-run sudo hint (never auto-privileged).
        let c2 = memory_checks(9000, "ok", 0, 3, "a", true, 10.0, true, false, "0");
        assert!(c2.iter().any(|x| x.label.contains("wired") && x.status == "warn" && x.fix_hint.contains("sudo")));
        // Top consumer fix hint follows managed/external classification.
        let c3 = memory_checks(9000, "ok", 0, 3, "ollama", false, 10.0, true, true, "18944");
        assert!(c3.iter().any(|x| x.label.contains("top memory consumer") && x.fix_hint.contains("ollama")));
        // Gateway offline → fail.
        let c4 = memory_checks(9000, "ok", 0, 3, "a", true, 10.0, false, true, "18944");
        assert!(c4.iter().any(|x| x.label.contains("gateway") && x.status == "fail"));
        // High pressure → fail with recovery hint.
        let c5 = memory_checks(1500, "high", 0, 3, "a", true, 10.0, true, true, "18944");
        assert!(c5.iter().any(|x| x.label.contains("available") && x.status == "fail"));
    }

    #[test]
    fn perf08_scheduler_rules() {
        use crate::model::scheduler_decision;
        // Under the concurrency limit: acquire immediately.
        assert_eq!(scheduler_decision(0, 0, 8, 1), "acquire");
        assert_eq!(scheduler_decision(0, 3, 8, 1), "acquire");
        // At the limit with room in the queue: enqueue (bounded FIFO).
        assert_eq!(scheduler_decision(1, 0, 8, 1), "enqueue");
        assert_eq!(scheduler_decision(1, 7, 8, 1), "enqueue");
        // Limit reached AND queue full: structured reject.
        assert_eq!(scheduler_decision(1, 8, 8, 1), "reject");
        assert_eq!(scheduler_decision(2, 9, 8, 2), "reject");
        // Higher concurrency profiles allow more in flight.
        assert_eq!(scheduler_decision(1, 0, 8, 2), "acquire");
        assert_eq!(scheduler_decision(2, 0, 8, 2), "enqueue");
    }

    #[test]
    fn perf09_recommendation_rules() {
        use crate::model::{generate_recommendations, RecInputs, SystemResources};
        let base = SystemResources {
            total_mem_mb: 24576,
            used_mem_mb: 14000,
            free_mem_mb: 9000,
            pressure: "ok".to_string(),
            wired_limit_mb: "18944".to_string(),
            wired_ok: true,
            compressed_mb: 0,
            swap_used_mb: 500,
            swap_in_per_sec: 0.0,
            swap_out_per_sec: 0.0,
            gpu_metrics_available: false,
        };
        let no_dismissed: Vec<String> = vec![];
        let healthy = RecInputs {
            system: &base,
            admission_action: "allow",
            admission_reason: "healthy",
            ollama_ownership: "launchagent",
            ollama_running: true,
            heavy_count: 1,
            disk_free_mb: 50_000,
            dismissed: &no_dismissed,
        };
        // All-healthy => no recommendations.
        assert!(generate_recommendations(&healthy).is_empty());
        // Wired reset.
        let mut wired_reset = base.clone();
        wired_reset.wired_ok = false;
        wired_reset.wired_limit_mb = "0".to_string();
        let i = RecInputs { system: &wired_reset, ..healthy };
        let recs = generate_recommendations(&i);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].id, "wired-limit-reset");
        assert_eq!(recs[0].fix.as_deref(), Some("user-sudo:wired-limit"));
        // Pressure critical.
        let mut pressured = base.clone();
        pressured.free_mem_mb = 900;
        pressured.pressure = "critical".to_string();
        let i = RecInputs { system: &pressured, ..healthy };
        let recs = generate_recommendations(&i);
        assert!(recs.iter().any(|r| r.id == "memory-pressure" && r.severity == "critical"));
        // Swap thrash: rate-gated (static pool alone is silent).
        let mut thrash = base.clone();
        thrash.swap_used_mb = 8000;
        thrash.swap_in_per_sec = 50.0;
        let i = RecInputs { system: &thrash, ..healthy };
        assert!(!generate_recommendations(&i).iter().any(|r| r.id == "swap-thrash"));
        let mut thrash2 = base.clone();
        thrash2.swap_used_mb = 8000;
        thrash2.swap_in_per_sec = 400.0;
        let i = RecInputs { system: &thrash2, ..healthy };
        assert!(generate_recommendations(&i).iter().any(|r| r.id == "swap-thrash"));
        // Admission denied.
        let i = RecInputs { admission_action: "deny", admission_reason: "high pressure", ..healthy };
        assert!(generate_recommendations(&i).iter().any(|r| r.id == "admission-blocked"));
        // Ollama GUI displacement.
        let i = RecInputs { ollama_ownership: "external", ..healthy };
        let recs = generate_recommendations(&i);
        assert!(recs.iter().any(|r| r.id == "ollama-gui-displaced"));
        // Disk low.
        let i = RecInputs { disk_free_mb: 5_000, ..healthy };
        assert!(generate_recommendations(&i).iter().any(|r| r.id == "disk-low"));
        // Parallel heavy.
        let i = RecInputs { heavy_count: 2, ..healthy };
        assert!(generate_recommendations(&i).iter().any(|r| r.id == "parallel-heavy" && r.severity == "critical"));
        // Dismissal suppresses (and only that id).
        let dismissed: Vec<String> = vec!["disk-low".to_string()];
        let i = RecInputs { disk_free_mb: 5_000, dismissed: &dismissed, ..healthy };
        let recs = generate_recommendations(&i);
        assert!(!recs.iter().any(|r| r.id == "disk-low"));
        assert!(recs.iter().any(|r| r.id == "disk-low") == false);
    }

    #[test]
    fn perf01_telemetry_extension() {
        use crate::model::{
            parse_swapusage, parse_vm_swapouts, snapshot_freshness, snapshot_warnings,
            SystemResources,
        };
        // swapusage parsing.
        let (total, used) = parse_swapusage("total = 9216.00M used = 8025.19M free = 1190.81M");
        assert!((total - 9216.0).abs() < 0.01);
        assert!((used - 8025.19).abs() < 0.01);
        assert_eq!(parse_swapusage(""), (0.0, 0.0));
        // swapouts counter.
        assert_eq!(parse_vm_swapouts("Pages free: 1.\nSwapouts: 777.\n"), 777);
        assert_eq!(parse_vm_swapouts("nothing here"), 0);
        let base = SystemResources {
            total_mem_mb: 24576,
            used_mem_mb: 16000,
            free_mem_mb: 1900,
            pressure: "high".to_string(),
            wired_limit_mb: "18944".to_string(),
            wired_ok: true,
            compressed_mb: 1200,
            swap_used_mb: 7800,
            swap_in_per_sec: 5.0,
            swap_out_per_sec: 0.0,
            gpu_metrics_available: false,
        };
        // High static swap + LOW rate => historical note, never "thrash".
        let w = snapshot_warnings(&base);
        assert!(w.iter().any(|s| s.contains("historical allocation")));
        assert!(!w.iter().any(|s| s.contains("Active swap thrash")));
        // High swap + HIGH rate => active thrash warning.
        let mut active = base.clone();
        active.swap_in_per_sec = 400.0;
        assert!(snapshot_warnings(&active).iter().any(|s| s.contains("Active swap thrash")));
        // Pressure warning present.
        assert!(w.iter().any(|s| s.contains("Memory pressure is high")));
        // Wired reset warning (user-run sudo guidance, never auto-privileged).
        let mut reset = base.clone();
        reset.wired_ok = false;
        reset.wired_limit_mb = "0".to_string();
        assert!(snapshot_warnings(&reset).iter().any(|s| s.contains("sudo sysctl iogpu.wired_limit_mb=18944")));
        // Healthy + low swap => no warnings.
        let mut ok = base.clone();
        ok.swap_used_mb = 100;
        ok.swap_in_per_sec = 0.0;
        ok.pressure = "ok".to_string();
        ok.free_mem_mb = 9000;
        assert!(snapshot_warnings(&ok).is_empty());
        // Freshness window.
        assert_eq!(snapshot_freshness(1000, 1005), "live");
        assert_eq!(snapshot_freshness(1000, 1011), "stale");
    }

    #[test]
    fn watchdog_alerts_expire_after_ten_minutes() {
        let mk = |at: u64| WatchdogAlert {
            code: "pressure_high".to_string(),
            level: "warn".to_string(),
            message: "m".to_string(),
            action: "a".to_string(),
            at,
        };
        let mut alerts = vec![mk(1000), mk(1600), mk(2199), mk(2200)];
        prune_alerts(&mut alerts, 2800);
        // cutoff = 2200: 1000/1600/2199 expire, 2200 (exactly 10 min old) retained
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].at, 2200);
    }

    #[test]
    fn m29_mission_engine_flow_and_profile_gate() {
        use model::{MissionState as St, MissionStep};
        // M28 permission gate: planner may submit tasks, tester may not.
        assert!(authorize_agent_action(Some("planner-1"), "tasks:submit").is_ok());
        assert!(authorize_agent_action(Some("tester-1"), "tasks:submit").is_err());
        assert!(authorize_agent_action(Some("nobody"), "tasks:submit").is_err());
        assert!(authorize_agent_action(None, "filesystem:read").is_ok());

        // RBAC additions for missions.
        assert!(role_allows("viewer", "missions:read"));
        assert!(!role_allows("viewer", "missions:write"));
        assert!(role_allows("operator", "missions:write"));
        assert!(!role_allows("operator", "missions:approve"));
        assert!(role_allows("admin", "missions:approve"));

        let path = std::env::temp_dir().join(format!("lsms-missions-flow-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::env::set_var("MISSIONS_JSON", &path);
        let state = ServerState::default();
        let m = mission_create_inner(
            &state,
            "Ship M29".into(),
            "PEV".into(),
            vec!["cargo test passes".into()],
        )
        .unwrap();
        assert_eq!(m.state, St::Created);
        let id = m.id.clone();

        // Gate: cannot skip planning.
        assert!(mission_transition_inner(&state, &id, St::Executing, "").is_err());
        let plan = MissionPlan {
            summary: "plan".into(),
            steps: vec![MissionStep {
                id: "s1".into(),
                title: "Implement".into(),
                profile: "coder-1".into(),
                model: "qwen4-35b".into(),
                service: "llama-router".into(),
                prompt: "code".into(),
                acceptance: vec!["cargo test passes".into()],
                status: "pending".into(),
            }],
        };
        let m = mission_set_plan_inner(&state, &id, plan.clone()).unwrap();
        assert_eq!(m.state, St::Planning);
        assert_eq!(m.assignments, vec!["coder-1".to_string()]);

        // Unknown profile in plan rejected without changing the mission.
        let mut bad = plan.clone();
        bad.steps[0].profile = "ghost".into();
        assert!(mission_set_plan_inner(&state, &id, bad).is_err());

        let m = mission_transition_inner(&state, &id, St::AwaitingApproval, "ready").unwrap();
        assert_eq!(m.state, St::AwaitingApproval);
        assert!(mission_transition_inner(&state, &id, St::Executing, "").is_err());
        let m = mission_approve_inner(&state, &id, "release-agent-1", "approved", "ok").unwrap();
        assert_eq!(m.approvals.len(), 1);

        mission_event_inner(&state, &id, "agent", "agent 200 OK").unwrap();
        mission_artifact_inner(&state, &id, "diff.txt", "text", "+ fix").unwrap();
        mission_transition_inner(&state, &id, St::Executing, "go").unwrap();
        mission_transition_inner(&state, &id, St::Verifying, "verify").unwrap();

        // Completion gate: a successful agent response is not verification.
        assert!(mission_transition_inner(&state, &id, St::Completed, "").is_err());
        assert!(mission_verify_inner(&state, &id, "some other criterion", "t", "passed", "e").is_err());
        mission_verify_inner(
            &state,
            &id,
            "cargo test passes",
            "cargo test",
            "passed",
            "32 passed",
        )
        .unwrap();
        let done = mission_transition_inner(&state, &id, St::Completed, "verified").unwrap();
        assert_eq!(done.state, St::Completed);
        assert_eq!(done.verifications.len(), 1);
        assert_eq!(done.artifacts.len(), 1);
        assert!(done.events.len() >= 7);

        // Terminal: no further events or verifications.
        assert!(mission_event_inner(&state, &id, "agent", "late").is_err());
        assert!(mission_verify_inner(&state, &id, "cargo test passes", "cargo test", "failed", "x").is_err());

        // Persisted on disk and reloads intact.
        let stored = model::load_missions_store(&path).unwrap();
        assert_eq!(stored.missions.len(), 1);
        assert_eq!(stored.missions[0].state, St::Completed);
        assert_eq!(stored.missions[0].artifacts[0].content, "+ fix");

        std::env::remove_var("MISSIONS_JSON");
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn pool_has_only_loaded_chat_models_once() {
        let target = LOGICAL_MODELS.iter().find(|m| m.chat).unwrap();
        let loaded = std::collections::HashSet::from([target.id.to_string()]);
        let order = LOGICAL_MODELS.iter().chain(LOGICAL_MODELS.iter());
        let pool = loaded_chat_pool(order, &loaded);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0].id, target.id);
        assert!(loaded_chat_pool(LOGICAL_MODELS.iter(), &Default::default()).is_empty());
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;

    #[test]
    fn only_explicit_loaded_counts_for_router() {
        assert_eq!(llama_model_state("llama-router", Some("loaded")), "loaded");
        assert_eq!(llama_model_state("llama-router", None), "unloaded");
        assert_eq!(llama_model_state("llama-router", Some("failed")), "unloaded");
        assert_eq!(llama_model_state("standalone", None), "loaded");
    }
}
