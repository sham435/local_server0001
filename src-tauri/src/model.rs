//! MVC — Model layer for local-server.
//!
//! The data definitions and pure parsers of the hub connector:
//! the service registry (`config/services.json`), its placeholder/flag
//! transforms, the AI-agent hub client model, and the parsers that read
//! agent configs (Qoder, OpenCode) extracting endpoints/models only.
//!
//! View  = the WebView popover (`index.html`, `src/main.ts`, `src/styles.css`)
//! Controller = `lib.rs` (Tauri commands, tray, process/probe control)
//! connecting View <-> Model <-> the local servers themselves.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ServiceDef {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) port: u16,
    pub(crate) probe: String,
    pub(crate) control: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) brew_name: Option<String>,
    #[serde(default)]
    pub(crate) program: Option<String>,
    #[serde(default)]
    pub(crate) args: Vec<String>,
    #[serde(default)]
    pub(crate) agent_server: bool,
}

#[derive(Debug, Deserialize)]
struct ServicesFile {
    pub(crate) services: Vec<ServiceDef>,
}

pub(crate) fn load_services_from(path: &Path) -> Result<Vec<ServiceDef>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let f: ServicesFile = serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    for def in &f.services {
        validate_service_def(def)?;
    }
    Ok(f.services)
}

pub(crate) fn subst(s: &str, llama: &str, ollama: &str, preset: &Path, home: &Path) -> String {
    s.replace("{llama_bin}", llama)
        .replace("{ollama_bin}", ollama)
        .replace("{preset}", &preset.display().to_string())
        .replace("{home}", &home.display().to_string())
}

/// Managed agent-server snapshot (GET /api/agent-servers contract).
/// `status`: running|stopped|starting|stopping|failed
/// `health`: healthy|unhealthy|unknown
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentCapabilities {
    pub(crate) start: bool,
    pub(crate) stop: bool,
    pub(crate) restart: bool,
    pub(crate) health_check: bool,
    pub(crate) resource_monitoring: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentServer {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) status: String,
    pub(crate) health: String,
    pub(crate) base_url: String,
    pub(crate) managed: bool,
    pub(crate) ownership: String,
    pub(crate) capabilities: AgentCapabilities,
    pub(crate) adoption: String,
    pub(crate) endpoint_conflict: String,
    pub(crate) conflict_owner_pid: Option<u32>,
    pub(crate) conflict_owner_service_id: String,
    pub(crate) conflict_owner_ownership: String,
    pub(crate) runtime_ownership: String,
    pub(crate) configured_manager: String,
    pub(crate) readiness: String,
    pub(crate) model_state: String,
    pub(crate) port: u16,
    pub(crate) pid: Option<u32>,
    pub(crate) cpu_percent: f64,
    pub(crate) mem_mb: f64,
    pub(crate) rss_mb: f64,
    pub(crate) last_error: String,
}

/// Lifecycle ownership classification (D-026): who may signal this process.
pub(crate) fn ownership_for(id: &str, control: &str, managed: bool, confirmed: bool, agent_loaded: bool) -> String {
    match control {
        "brew" => "homebrew".to_string(),
        _ if id == "ollama" => {
            if confirmed && !agent_loaded {
                "external".to_string()
            } else {
                "launchagent".to_string()
            }
        }
        "spawn" => {
            if managed {
                "app_spawn".to_string()
            } else if confirmed {
                "external".to_string()
            } else {
                "app_spawn".to_string()
            }
        }
        _ => "monitor".to_string(),
    }
}

/// --- Verified runtime ownership (D-038) ---------------------------------
/// The configured manager in services.json proves nothing about a running
/// process. Ownership below is derived only from verified relationships:
/// a live Child handle (supervised), persisted launch provenance
/// (app_orphaned → recoverable), a launchd label whose pid IS the
/// listener (launchagent), or `brew services` reporting started
/// (homebrew). Anything else identity-confirmed is external.

/// Persisted proof that this app (some instance) spawned a pid at a time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LaunchProvenance {
    pub(crate) service_id: String,
    pub(crate) pid: u32,
    pub(crate) started_at: u64,
    /// Process-group id when the spawn owned its group (process_group(0)
    /// ⇒ pgid == pid). None for records written before group spawning.
    #[serde(default)]
    pub(crate) pgid: Option<u32>,
}

/// Provenance verifies when service + pid match and the process's actual
/// start time is within 10s of the recorded spawn time (pid-reuse guard).
pub(crate) fn provenance_matches(
    records: &[LaunchProvenance],
    service_id: &str,
    pid: u32,
    actual_started_at: u64,
) -> bool {
    records.iter().any(|r| {
        r.service_id == service_id
            && r.pid == pid
            && r.started_at.abs_diff(actual_started_at) <= 10
    })
}

/// Configured manager (registry intent) — display only, never authority.
pub(crate) fn configured_manager_for(id: &str, control: &str, generic_la_configured: bool) -> &'static str {
    if id == "ollama" || generic_la_configured {
        return "launchagent";
    }
    match control {
        "brew" => "homebrew",
        "monitor" => "monitor",
        _ => "spawn",
    }
}

/// Verified runtime ownership for a confirmed process (D-038).
/// Returns "none" when nothing is running.
#[allow(clippy::too_many_arguments)]
pub(crate) fn runtime_ownership_for(
    control: &str,
    supervised: bool,
    recovered: bool,
    provenance: bool,
    launchagent_verified: bool,
    brew_verified: bool,
    confirmed: bool,
) -> &'static str {
    if !confirmed {
        return "none";
    }
    match control {
        "monitor" => "monitor",
        "brew" => {
            if brew_verified {
                "homebrew"
            } else {
                "external"
            }
        }
        _ => {
            if supervised {
                "supervised"
            } else if recovered {
                "recovered"
            } else if launchagent_verified {
                "launchagent"
            } else if provenance {
                "app_orphaned"
            } else {
                "external"
            }
        }
    }
}

/// Stop/Restart exist only with a verified lifecycle controller (D-038).
pub(crate) fn capabilities_for_runtime(
    runtime_ownership: &str,
    configured_manager: &str,
    confirmed: bool,
    conflict: bool,
) -> AgentCapabilities {
    let controllable = matches!(
        runtime_ownership,
        "supervised" | "recovered" | "launchagent" | "homebrew"
    );
    let startable = matches!(configured_manager, "spawn" | "launchagent" | "homebrew");
    AgentCapabilities {
        start: !confirmed && !conflict && startable,
        stop: controllable,
        restart: controllable || (!confirmed && !conflict && startable),
        health_check: true,
        resource_monitoring: confirmed,
    }
}

/// Adoption state (D-038): "pending" means an *unmanaged process is
/// running* awaiting manual stop / recovery — never a stopped service.
/// A stopped service whose manager was adopted reads "adopted".
pub(crate) fn adoption_state(managed: bool, confirmed: bool, adopted_contains: bool) -> &'static str {
    if managed {
        "adopted"
    } else if confirmed && adopted_contains {
        "pending"
    } else if adopted_contains {
        "adopted"
    } else {
        "none"
    }
}

/// Legacy `ownership` projection for older consumers: derived FROM the
/// verified runtime ownership, never from configuration alone. `fallback`
/// (ownership_for result) is used only when nothing is running.
pub(crate) fn legacy_ownership(runtime_ownership: &str, fallback: &str) -> String {
    match runtime_ownership {
        "supervised" | "recovered" => "app_spawn".to_string(),
        "launchagent" => "launchagent".to_string(),
        "homebrew" => "homebrew".to_string(),
        "monitor" => "monitor".to_string(),
        "app_orphaned" | "external" => "external".to_string(),
        _ => fallback.to_string(),
    }
}

/// Parse `brew services list` output: true when `<name>` row status is
/// "started". Rows look like: `postgresql@18 started sham4 ~/...plist`.
pub(crate) fn brew_service_started(list_output: &str, name: &str) -> bool {
    list_output.lines().any(|l| {
        let mut it = l.split_whitespace();
        it.next() == Some(name) && it.next() == Some("started")
    })
}

/// Parse a `date +%z` offset ("+0530"/"-0400") into seconds east of UTC.
pub(crate) fn parse_utc_offset_secs(s: &str) -> Option<i64> {
    let s = s.trim();
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => (-1i64, r),
        None => (1i64, s.strip_prefix('+')?),
    };
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = rest[..2].parse().ok()?;
    let m: i64 = rest[2..].parse().ok()?;
    Some(sign * (h * 3600 + m * 60))
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Howard Hinnant's days-from-civil (days since 1970-01-01).
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as i64;
    let mp = ((m + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse `ps -o lstart=` output ("Tue Dec 15 19:45:06 2026", local time)
/// into epoch seconds using the local UTC offset.
pub(crate) fn parse_lstart_epoch(s: &str, utc_offset_secs: i64) -> Option<u64> {
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 5 {
        return None;
    }
    let month = match parts[1] {
        "Jan" => 1, "Feb" => 2, "Mar" => 3, "Apr" => 4, "May" => 5, "Jun" => 6,
        "Jul" => 7, "Aug" => 8, "Sep" => 9, "Oct" => 10, "Nov" => 11, "Dec" => 12,
        _ => return None,
    };
    let day: u32 = parts[2].parse().ok()?;
    let year: i64 = parts[4].parse().ok()?;
    let mut t = parts[3].split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: i64 = t.next()?.parse().ok()?;
    let secs = days_from_civil(year, month, day) * 86400 + hh * 3600 + mm * 60 + ss - utc_offset_secs;
    if secs < 0 {
        None
    } else {
        Some(secs as u64)
    }
}

/// One verified runtime instance (D-027/D-028): what actually exists now,
/// reconciled from registry + process/port/health observations. Transient
/// state lives here only — never in config files.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RuntimeInstance {
    pub(crate) instance_id: String,
    pub(crate) service_id: String,
    pub(crate) pid: Option<u32>,
    pub(crate) process_ids: Vec<u32>,
    pub(crate) endpoint: Option<String>,
    pub(crate) lifecycle: String,
    pub(crate) health: String,
    pub(crate) readiness: String,
    pub(crate) port: u16,
    pub(crate) ownership: String,
    pub(crate) adoption: String,
    pub(crate) endpoint_conflict: String,
    pub(crate) conflict_owner_pid: Option<u32>,
    pub(crate) conflict_owner_service_id: String,
    pub(crate) conflict_owner_ownership: String,
    pub(crate) runtime_ownership: String,
    pub(crate) configured_manager: String,
    pub(crate) cpu_percent: f64,
    pub(crate) mem_mb: f64,
    pub(crate) rss_mb: f64,
    pub(crate) managed: bool,
    pub(crate) last_error: String,
}

/// A logical model's state on one verified runtime instance (D-027).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelRuntime {
    pub(crate) model_id: String,
    pub(crate) runtime_instance_id: String,
    pub(crate) state: String, // loaded|unloaded|loading|unloading|failed
}

/// One timestamped snapshot consumed by every UI surface (D-030/D-035).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RuntimeSnapshot {
    pub(crate) observed_at: u64,
    pub(crate) stale: bool,
    /// D-040: provenance + freshness + warnings (additive; `observed_at`
    /// stays epoch seconds for wire compatibility).
    pub(crate) source: String,
    pub(crate) freshness: String,
    pub(crate) warnings: Vec<String>,
    /// PERF-02/03/04: profile + admission + residency derived from this
    /// snapshot (D-035: every surface consumes the same snapshot).
    pub(crate) optimizer: crate::optimizer::OptimizerView,
    pub(crate) instances: Vec<RuntimeInstance>,
    pub(crate) models: Vec<ModelRuntime>,
    pub(crate) connections: Vec<HubClient>,
    pub(crate) resources: Vec<ResourceUsage>,
    pub(crate) system: SystemResources,
}

/// One typed lifecycle operation (D-032), in-memory history (cap 100).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct OperationRecord {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) service_id: String,
    pub(crate) detail: String,
    pub(crate) status: String, // completed|failed
    pub(crate) started_at: u64,
    pub(crate) finished_at: Option<u64>,
    pub(crate) error: String,
}

/// Mark stopped instances whose port is owned by a different running
/// service as endpoint conflicts (D-029) — never silently startable.
/// The conflict records the ACTUAL owner (pid, service, verified
/// runtime ownership) from the same reconciled snapshot (D-038), so the
/// card, runtime inventory and detector can never disagree.
pub(crate) fn apply_endpoint_conflicts(instances: &mut Vec<RuntimeInstance>) {
    let owners: Vec<(String, u16, Option<u32>, String)> = instances
        .iter()
        .filter(|i| i.lifecycle == "running")
        .map(|i| (i.service_id.clone(), i.port, i.pid, i.runtime_ownership.clone()))
        .collect();
    for inst in instances.iter_mut() {
        if inst.lifecycle == "running" {
            continue;
        }
        if let Some((oid, _, opid, oown)) = owners
            .iter()
            .find(|(oid, port, _, _)| *port == inst.port && *oid != inst.service_id)
        {
            inst.endpoint_conflict = format!(
                "port {} owned by {} (pid {})",
                inst.port,
                oid,
                opid.map(|p| p.to_string()).unwrap_or_else(|| "?".to_string())
            );
            inst.conflict_owner_pid = *opid;
            inst.conflict_owner_service_id = oid.clone();
            inst.conflict_owner_ownership = oown.clone();
        }
    }
}

/// Map an upstream/provider model identifier to the stable logical model.
pub(crate) fn logical_for_upstream(service: &str, upstream_id: &str) -> Option<&'static LogicalModel> {
    if let Some(m) = LOGICAL_MODELS
        .iter()
        .find(|m| m.service == service && m.upstream_model == upstream_id)
    {
        return Some(m);
    }
    // Exact upstream match across services: standalone aliases equal the
    // logical id (e.g. qwen4-standalone serves --alias qwen4-35b).
    if let Some(m) = LOGICAL_MODELS
        .iter()
        .find(|m| m.upstream_model == upstream_id)
    {
        return Some(m);
    }
    if service == "ollama" {
        return None;
    }
    let lower = upstream_id.to_lowercase();
    if lower.contains("27b") {
        logical_model("bonsai-27b")
    } else if lower.contains("qwen4") {
        logical_model("qwen4-35b")
    } else if lower.contains("2b") {
        logical_model("bonsai-2b")
    } else {
        None
    }
}

/// `/v1/models` payload differs by llama.cpp build: old builds return
/// OpenAI-shaped `{"data":[{id,status}]}`; current master returns
/// `{"models":[{name,model}]}`. Normalize both.
pub(crate) fn models_list_array(v: &serde_json::Value) -> Option<&Vec<serde_json::Value>> {
    v.get("data")
        .and_then(|d| d.as_array())
        .or_else(|| v.get("models").and_then(|m| m.as_array()))
}

pub(crate) fn models_list_id(m: &serde_json::Value) -> Option<String> {
    m.get("id")
        .or_else(|| m.get("name"))
        .or_else(|| m.get("model"))
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
}

/// Parse `footprint <pid>` header ("Footprint: 9206 MB") into MB.
pub(crate) fn parse_footprint_mb(text: &str) -> Option<f64> {
    for line in text.lines() {
        if let Some(rest) = line.split("Footprint:").nth(1) {
            let mut it = rest.split_whitespace();
            let num: f64 = it.next()?.parse().ok()?;
            return match it.next() {
                Some("GB") => Some(num * 1024.0),
                Some("KB") => Some(num / 1024.0),
                _ => Some(num),
            };
        }
    }
    None
}

/// Command-line marker proving a pid really is the registered service
/// (port occupancy alone never proves lifecycle identity).
pub(crate) fn expected_cmd_marker(id: &str) -> Option<&'static str> {
    match id {
        "llama-router" => Some("--models-preset"),
        "bonsai-27b-standalone" => Some("bonsai2-gguf/27B"),
        "bonsai-2b-standalone" => Some("bonsai2-gguf/2B"),
        "qwen4-standalone" => Some("Qwen4-35B"),
        "twil-8b" => Some("TwIL-8B-Q4_K_M-balanced.gguf"),
        "ollama" => Some("ollama serve"),
        _ => None,
    }
}

pub(crate) fn process_matches(id: &str, cmdline: &str) -> bool {
    match expected_cmd_marker(id) {
        Some(marker) => cmdline.contains(marker),
        None => false,
    }
}

/// Executable basename a service's process must actually run. Marker
/// substrings alone match any shell whose command text merely mentions
/// the model path (diagnostic shells produced false pids) — discovery
/// requires BOTH the marker and the real executable (D-038).
pub(crate) fn expected_exe_substr(id: &str) -> Option<&'static str> {
    match id {
        "ollama" => Some("ollama"),
        "llama-router" | "bonsai-27b-standalone" | "bonsai-2b-standalone" | "qwen4-standalone"
        | "twil-8b" => Some("llama-server"),
        _ => None,
    }
}

pub(crate) fn cmdline_exe_matches(cmdline: &str, exe_substr: &str) -> bool {
    let first = cmdline.split_whitespace().next().unwrap_or("");
    let base = first.rsplit('/').next().unwrap_or(first);
    !exe_substr.is_empty() && base.contains(exe_substr)
}


fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Render a dedicated LaunchAgent plist for one registered service: the
/// same program/args the Spawn manager would run, under launchd instead.
/// RunAtLoad=true so `launchctl bootstrap` starts it; the app only ever
/// bootstrap/bootouts this label — it never signals the PID directly.
pub(crate) fn launchagent_plist(label: &str, program: &str, args: &[String], stdout_path: &str, stderr_path: &str) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>Label</key><string>",
    );
    out.push_str(&xml_escape(label));
    out.push_str("</string>\n\t<key>ProgramArguments</key>\n\t<array>\n");
    out.push_str(&format!("\t\t<string>{}</string>\n", xml_escape(program)));
    for a in args {
        out.push_str(&format!("\t\t<string>{}</string>\n", xml_escape(a)));
    }
    out.push_str(&format!(
        "\t</array>\n\t<key>RunAtLoad</key><true/>\n\t<key>StandardOutPath</key><string>{}</string>\n\t<key>StandardErrorPath</key><string>{}</string>\n</dict>\n</plist>\n",
        xml_escape(stdout_path),
        xml_escape(stderr_path)
    ));
    out
}

/// Drop `--lazy-mode <v>` when this llama-server build does not support it
/// (e.g. the Bonsai-bundled build 10787, whose --help has no --lazy-mode).
pub(crate) fn filter_lazy_mode(args: &[String], supported: bool) -> Vec<String> {
    if supported {
        return args.to_vec();
    }
    let mut out = Vec::with_capacity(args.len());
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if a == "--lazy-mode" {
            it.next(); // swallow its value ("on")
            continue;
        }
        out.push(a.clone());
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct HubClient {
    pub(crate) client: String,
    pub(crate) name: String,
    pub(crate) base_url: String,
    pub(crate) model: String,
    pub(crate) status: String, // "online" | "offline" | "cloud"
}

/// (name, base_url, model) per Qoder custom provider in ~/.qoder/settings.json
pub(crate) fn parse_qoder_hub(v: &serde_json::Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    if let Some(providers) = v.get("providers").and_then(|p| p.as_object()) {
        for prov in providers.values() {
            let base = prov.get("baseUrl").and_then(|x| x.as_str()).unwrap_or("");
            let model = prov.get("model").and_then(|x| x.as_str()).unwrap_or("");
            let name = prov
                .get("displayName")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(model);
            if !base.is_empty() {
                out.push((name.to_string(), base.to_string(), model.to_string()));
            }
        }
    }
    out
}

/// (name, base_url, models-summary) per provider in ~/.config/opencode/opencode.json
pub(crate) fn parse_opencode_hub(v: &serde_json::Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    if let Some(providers) = v.get("provider").and_then(|p| p.as_object()) {
        for (id, prov) in providers {
            let base = prov
                .get("options")
                .and_then(|o| o.get("baseURL").or_else(|| o.get("baseUrl")))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if base.is_empty() {
                continue;
            }
            let mut models: Vec<String> = prov
                .get("models")
                .and_then(|m| m.as_object())
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            models.sort();
            let summary = if models.len() > 3 {
                format!("{}, +{} more", models[..3].join(", "), models.len() - 3)
            } else {
                models.join(", ")
            };
            out.push((id.clone(), base.to_string(), summary));
        }
    }
    out
}

#[derive(Serialize)]
pub(crate) struct ServiceStatus {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) port: u16,
    pub(crate) probe: String,
    pub(crate) control: String,
    pub(crate) description: String,
    pub(crate) online: bool,
    pub(crate) managed: bool,
    pub(crate) runtime_ownership: String,
}

// ---------------------------------------------------------------------------
// Central schema enforcement (config/schema.json) + task model.
// Every agent<->hub<->server boundary validates against these rules.
// ---------------------------------------------------------------------------


// Agent profiles for Mission Control (M28+)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ModelHarnessPref {
    pub(crate) model: String,
    pub(crate) harness: String,
    #[serde(default)]
    pub(crate) maxTokens: u64,
    #[serde(default)]
    pub(crate) temperature: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileFilesystem {
    #[serde(default)]
    pub(crate) basePath: String,
    #[serde(default)]
    pub(crate) readOnly: bool,
    #[serde(default)]
    pub(crate) allowedPatterns: Vec<String>,
    #[serde(default)]
    pub(crate) deniedPatterns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileTools {
    #[serde(default)]
    pub(crate) allowed: Vec<String>,
    #[serde(default)]
    pub(crate) denied: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileExecution {
    #[serde(default)]
    pub(crate) maxConcurrent: u64,
    #[serde(default)]
    pub(crate) timeoutSeconds: u64,
    #[serde(default)]
    pub(crate) maxTokenBudget: u64,
    #[serde(default)]
    pub(crate) maxFanOut: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfilePermissions {
    pub(crate) filesystem: ProfileFilesystem,
    pub(crate) tools: ProfileTools,
    pub(crate) execution: ProfileExecution,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileContextPolicy {
    #[serde(default)]
    pub(crate) isolateHistory: bool,
    #[serde(default)]
    pub(crate) maxHistoryTurns: u64,
    #[serde(default)]
    pub(crate) forgetOnComplete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileLifecycle {
    #[serde(default)]
    pub(crate) approvalRequired: bool,
    #[serde(default)]
    pub(crate) autoStart: bool,
    #[serde(default)]
    pub(crate) maxRetries: u64,
    #[serde(default)]
    pub(crate) retryBackoffSeconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProfileAuditIdentity {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
}

/// Agent profile with role, permissions, context policy and execution limits.
/// Used by Mission Control to classify agents and enforce governance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentProfile {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) modelPreferences: Vec<ModelHarnessPref>,
    pub(crate) permissions: ProfilePermissions,
    pub(crate) contextPolicy: ProfileContextPolicy,
    pub(crate) lifecycle: ProfileLifecycle,
    pub(crate) auditIdentity: ProfileAuditIdentity,
    pub(crate) createdAt: String,
    pub(crate) updatedAt: String,
}

// Agent profile validation
fn profile_role_is_valid(role: &str) -> bool {
    matches! {
        role,
        "planner" | "coder" | "tester" | "reviewer" | "release-agent"
    }
}

fn profile_harness_is_valid(harness: &str) -> bool {
    matches! {
        harness,
        "llama-router" | "ollama" | "qwen4-standalone" | "openrouter"
    }
}

/// Validate an AgentProfile against schema constraints.
pub(crate) fn validate_agent_profile(profile: &AgentProfile) -> Result<(), String> {
    if profile.id.is_empty() {
        return Err("agent profile id must not be empty".to_string());
    }
    if profile.id.len() > 64 {
        return Err(format!(
            "agent profile id '{}' exceeds 64 char limit",
            profile.id
        ));
    }
    if !profile_role_is_valid(&profile.role) {
        return Err(format!(
            "agent profile role '{}' is not valid",
            profile.role
        ));
    }
    for pref in &profile.modelPreferences {
        if !profile_harness_is_valid(&pref.harness) {
            return Err(format!(
                "agent profile harness '{}' is not valid",
                pref.harness
            ));
        }
        if pref.model.is_empty() || pref.model.len() > 200 {
            return Err(format!(
                "agent profile model '{}' must be 1..200 chars",
                pref.model
            ));
        }
    }
    // Enforce least-privilege: read-only filesystem unless profile is planner/reviewer
    if profile.role != "planner" && profile.role != "reviewer" {
        if profile.permissions.filesystem.readOnly {
            // OK — read-only enforced
        } else {
            // Non-readonly allowed but must have basePath
            if profile.permissions.filesystem.basePath.is_empty() {
                return Err(
                    "non-readonly profile must specify basePath".to_string()
                );
            }
        }
    }
    // Enforce timeout > 0
    if profile.permissions.execution.timeoutSeconds < 1 {
        return Err("profile timeoutSeconds must be >= 1".to_string());
    }
    Ok(())
}

/// Embedded fallback so the packaged app (where the process CWD is not the
/// repository root) can still load the default profiles. A read failure of
/// the caller-supplied path falls back to this bundled copy; a parse failure
/// is always surfaced (never silently swallowed).
const EMBEDDED_AGENT_PROFILES: &str = include_str!("../../config/agent-profiles.json");

/// Load and validate all agent profiles from config.
pub(crate) fn load_agent_profiles(path: &Path) -> Result<Vec<AgentProfile>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => EMBEDDED_AGENT_PROFILES.to_string(),
    };
    let f = parse_profiles_file(&text, &path.display().to_string())?;
    Ok(f.profiles)
}

/// Full agent-profiles.json container.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentProfilesFile {
    #[serde(default = "default_profiles_version")]
    pub(crate) version: String,
    pub(crate) profiles: Vec<AgentProfile>,
}

fn default_profiles_version() -> String {
    "1.0.0".to_string()
}

/// Validate a profile set: every profile passes schema validation and ids
/// are unique (a duplicate id would make permission lookups ambiguous).
pub(crate) fn validate_agent_profile_set(profiles: &[AgentProfile]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for p in profiles {
        validate_agent_profile(p)?;
        if !seen.insert(p.id.as_str()) {
            return Err(format!("duplicate agent profile id '{}'", p.id));
        }
    }
    Ok(())
}

fn parse_profiles_file(text: &str, origin: &str) -> Result<AgentProfilesFile, String> {
    let f: AgentProfilesFile =
        serde_json::from_str(text).map_err(|e| format!("parse {origin}: {e}"))?;
    validate_agent_profile_set(&f.profiles)?;
    Ok(f)
}

/// Atomic write: temp file in the same directory, fsync, rename over target.
/// A crash can never leave a half-written registry or mission store.
pub(crate) fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| format!("no parent directory for {}", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let attempt = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()
    };
    if let Err(e) = attempt() {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename {} -> {}: {e}", tmp.display(), path.display())
    })
}

/// Load the raw container from an existing file. Write paths use this so a
/// corrupt registry is surfaced and never silently replaced by defaults.
pub(crate) fn read_agent_profiles_file(path: &Path) -> Result<AgentProfilesFile, String> {
    let text =
        std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_profiles_file(&text, &path.display().to_string())
}

fn write_agent_profiles_file(path: &Path, f: &AgentProfilesFile) -> Result<(), String> {
    validate_agent_profile_set(&f.profiles)?;
    let json = serde_json::to_string_pretty(f).map_err(|e| format!("serialize profiles: {e}"))?;
    write_atomic(path, &format!("{json}\n"))
}

/// Create or update a profile by id (upsert). A corrupt existing registry is
/// refused rather than overwritten.
pub(crate) fn save_agent_profile_to(
    path: &Path,
    profile: AgentProfile,
) -> Result<Vec<AgentProfile>, String> {
    validate_agent_profile(&profile)?;
    let mut f = if path.exists() {
        read_agent_profiles_file(path)?
    } else {
        AgentProfilesFile {
            version: default_profiles_version(),
            profiles: Vec::new(),
        }
    };
    match f.profiles.iter_mut().find(|p| p.id == profile.id) {
        Some(existing) => *existing = profile,
        None => f.profiles.push(profile),
    }
    write_agent_profiles_file(path, &f)?;
    Ok(f.profiles)
}

pub(crate) fn delete_agent_profile_from(
    path: &Path,
    id: &str,
) -> Result<Vec<AgentProfile>, String> {
    if id.is_empty() {
        return Err("profile id must not be empty".to_string());
    }
    let mut f = read_agent_profiles_file(path)?;
    let before = f.profiles.len();
    f.profiles.retain(|p| p.id != id);
    if f.profiles.len() == before {
        return Err(format!("unknown agent profile '{id}'"));
    }
    write_agent_profiles_file(path, &f)?;
    Ok(f.profiles)
}

/// Replace the registry from imported JSON (full container or bare array of
/// profiles). The whole set is validated before anything is written.
pub(crate) fn import_agent_profiles_to(
    path: &Path,
    json: &str,
) -> Result<Vec<AgentProfile>, String> {
    let text = json.trim();
    let f = if text.starts_with('[') {
        let profiles: Vec<AgentProfile> =
            serde_json::from_str(text).map_err(|e| format!("parse import: {e}"))?;
        AgentProfilesFile {
            version: default_profiles_version(),
            profiles,
        }
    } else {
        parse_profiles_file(text, "import")?
    };
    if f.profiles.is_empty() {
        return Err("import must contain at least one profile".to_string());
    }
    validate_agent_profile_set(&f.profiles)?;
    write_agent_profiles_file(path, &f)?;
    Ok(f.profiles)
}

/// Pretty JSON container for export; falls back to the bundled embedded
/// default set when no registry file exists yet.
pub(crate) fn export_agent_profiles_from(path: &Path) -> Result<String, String> {
    let f = if path.exists() {
        read_agent_profiles_file(path)?
    } else {
        parse_profiles_file(EMBEDDED_AGENT_PROFILES, "embedded")?
    };
    serde_json::to_string_pretty(&f).map_err(|e| format!("serialize profiles: {e}"))
}

/// Register a task against a profile's permission gate. Deny-by-default:
/// an action passes only when the profile's role or allowlist explicitly
/// authorizes it and the deny list does not veto it.
pub(crate) fn profile_allows_action(
    profile: &AgentProfile,
    action: &str,
) -> bool {
    let allowed = &profile.permissions.tools.allowed;
    let denied = &profile.permissions.tools.denied;
    match action {
        "filesystem:read" => {
            !profile.permissions.filesystem.basePath.is_empty()
                || !profile.permissions.filesystem.readOnly
        }
        "filesystem:write" => {
            !profile.permissions.filesystem.readOnly
                && !profile.permissions.filesystem.basePath.is_empty()
        }
        "tools:execute" => {
            !denied.iter().any(|d| d == "execute")
                && allowed.iter().any(|a| a == "execute")
        }
        "tasks:submit" => matches!(profile.role.as_str(), "coder" | "planner"),
        "tasks:approve" => profile.role == "release-agent",
        other => match other.strip_prefix("tool:") {
            Some(tool) => {
                !tool.is_empty()
                    && !denied.iter().any(|d| d == tool)
                    && allowed.iter().any(|a| a == tool)
            }
            None => false,
        },
    }
}

// ---------------------------------------------------------------------------
// M29 PEV (Plan → Execute → Verify) Mission Engine (D-061) — durable state
// machine. A mission retains its plan, acceptance criteria, agent assignments,
// events, artifacts, approvals and verification evidence. Completion is gated
// on passing acceptance verifications: a successful agent response alone is
// never evidence that a mission is done.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub(crate) enum MissionState {
    Created,
    Planning,
    AwaitingApproval,
    Executing,
    Verifying,
    Completed,
    Failed,
    Blocked,
    Cancelled,
    RetryPending,
}

impl MissionState {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            MissionState::Created => "CREATED",
            MissionState::Planning => "PLANNING",
            MissionState::AwaitingApproval => "AWAITING_APPROVAL",
            MissionState::Executing => "EXECUTING",
            MissionState::Verifying => "VERIFYING",
            MissionState::Completed => "COMPLETED",
            MissionState::Failed => "FAILED",
            MissionState::Blocked => "BLOCKED",
            MissionState::Cancelled => "CANCELLED",
            MissionState::RetryPending => "RETRY_PENDING",
        }
    }

    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self, MissionState::Completed | MissionState::Cancelled)
    }
}

fn mission_step_pending() -> String {
    "pending".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionStep {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) profile: String,
    #[serde(default)]
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) service: String,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) acceptance: Vec<String>,
    #[serde(default = "mission_step_pending")]
    pub(crate) status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionPlan {
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) steps: Vec<MissionStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionEvent {
    pub(crate) at: u64,
    pub(crate) kind: String,
    pub(crate) detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionArtifact {
    pub(crate) at: u64,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionApproval {
    pub(crate) at: u64,
    pub(crate) by: String,
    pub(crate) decision: String,
    #[serde(default)]
    pub(crate) note: String,
    pub(crate) plan_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct MissionVerification {
    pub(crate) at: u64,
    pub(crate) criterion: String,
    pub(crate) test: String,
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) evidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct Mission {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) state: MissionState,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    #[serde(default)]
    pub(crate) plan: Option<MissionPlan>,
    #[serde(default)]
    pub(crate) acceptance_criteria: Vec<String>,
    /// Agent profile ids assigned to this mission.
    #[serde(default)]
    pub(crate) assignments: Vec<String>,
    #[serde(default)]
    pub(crate) events: Vec<MissionEvent>,
    #[serde(default)]
    pub(crate) artifacts: Vec<MissionArtifact>,
    #[serde(default)]
    pub(crate) approvals: Vec<MissionApproval>,
    #[serde(default)]
    pub(crate) verifications: Vec<MissionVerification>,
    #[serde(default)]
    pub(crate) last_error: String,
}

const MAX_MISSION_EVENTS: usize = 2000;
const MAX_MISSION_ARTIFACTS: usize = 500;
const MAX_MISSION_VERIFICATIONS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MissionStore {
    #[serde(default = "default_profiles_version")]
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) missions: Vec<Mission>,
}

pub(crate) fn missions_store_default() -> MissionStore {
    MissionStore {
        version: default_profiles_version(),
        missions: Vec::new(),
    }
}

/// Deterministic hash of the canonical plan serialization. An approval is
/// only valid for the exact plan that was reviewed: editing the plan
/// invalidates prior approvals.
pub(crate) fn mission_plan_hash(plan: &MissionPlan) -> String {
    let canonical = serde_json::to_string(plan).unwrap_or_default();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in canonical.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub(crate) fn mission_transition_allowed(from: MissionState, to: MissionState) -> bool {
    use MissionState::*;
    matches!(
        (from, to),
        (Created, Planning)
            | (Created, Cancelled)
            | (Planning, AwaitingApproval)
            | (Planning, Failed)
            | (Planning, Cancelled)
            | (AwaitingApproval, Executing)
            | (AwaitingApproval, Planning)
            | (AwaitingApproval, Blocked)
            | (AwaitingApproval, Cancelled)
            | (Executing, Verifying)
            | (Executing, Failed)
            | (Executing, Blocked)
            | (Executing, RetryPending)
            | (Executing, Cancelled)
            | (Verifying, Completed)
            | (Verifying, Failed)
            | (Verifying, Blocked)
            | (Verifying, RetryPending)
            | (RetryPending, Executing)
            | (RetryPending, Failed)
            | (RetryPending, Cancelled)
            | (Failed, RetryPending)
            | (Failed, Cancelled)
            | (Blocked, RetryPending)
            | (Blocked, Cancelled)
    )
}

/// Completion gate: every acceptance criterion must have verification
/// evidence whose latest result is `passed`.
pub(crate) fn mission_completion_gate(mission: &Mission) -> Result<(), String> {
    if mission.acceptance_criteria.is_empty() {
        return Err("mission has no acceptance criteria".to_string());
    }
    for criterion in &mission.acceptance_criteria {
        let latest = mission
            .verifications
            .iter()
            .rev()
            .find(|v| &v.criterion == criterion);
        match latest {
            None => {
                return Err(format!(
                    "acceptance criterion '{criterion}' has no verification evidence"
                ))
            }
            Some(v) if v.status != "passed" => {
                return Err(format!(
                    "acceptance criterion '{criterion}' latest verification is '{}' (requires 'passed')",
                    v.status
                ))
            }
            Some(v) if v.test.trim().is_empty() => {
                return Err(format!(
                    "acceptance criterion '{criterion}' passed without naming the test executed"
                ))
            }
            Some(_) => {}
        }
    }
    if let Some(plan) = &mission.plan {
        for step in &plan.steps {
            if step.status == "failed" {
                return Err(format!("plan step '{}' is failed", step.id));
            }
        }
    }
    Ok(())
}

/// Gate a transition against mission context (state machine + approval hash
/// + verification evidence). Pure function; returns the event note suffix.
pub(crate) fn mission_validate_transition(mission: &Mission, to: MissionState) -> Result<(), String> {
    let from = mission.state;
    if from == to {
        return Err(format!("mission is already {}", to.as_str()));
    }
    if !mission_transition_allowed(from, to) {
        return Err(format!(
            "invalid mission transition {} -> {}",
            from.as_str(),
            to.as_str()
        ));
    }
    match (from, to) {
        (MissionState::Planning, MissionState::AwaitingApproval) => {
            let plan = mission
                .plan
                .as_ref()
                .ok_or_else(|| "cannot await approval without a plan".to_string())?;
            if plan.steps.is_empty() {
                return Err("plan must contain at least one step".to_string());
            }
            if mission.acceptance_criteria.is_empty() {
                return Err("mission must define acceptance criteria".to_string());
            }
            for s in &plan.steps {
                if s.id.trim().is_empty() || s.title.trim().is_empty() {
                    return Err("every plan step needs an id and title".to_string());
                }
            }
        }
        (MissionState::AwaitingApproval, MissionState::Executing)
        | (MissionState::RetryPending, MissionState::Executing) => {
            let plan = mission
                .plan
                .as_ref()
                .ok_or_else(|| "cannot execute without a plan".to_string())?;
            let hash = mission_plan_hash(plan);
            let approved = mission
                .approvals
                .iter()
                .rev()
                .any(|a| a.decision == "approved" && a.plan_hash == hash);
            if !approved {
                return Err(format!(
                    "executing requires an approval matching plan hash {hash}"
                ));
            }
        }
        (MissionState::Verifying, MissionState::Completed) => {
            mission_completion_gate(mission)?;
        }
        _ => {}
    }
    Ok(())
}

/// Apply a validated transition, updating timestamps and appending an event.
pub(crate) fn mission_apply_transition(
    mission: &mut Mission,
    to: MissionState,
    at: u64,
    note: &str,
) -> Result<(), String> {
    mission_validate_transition(mission, to)?;
    let from = mission.state;
    mission.state = to;
    mission.updated_at = at;
    if to == MissionState::Failed || to == MissionState::Blocked {
        mission.last_error = note.to_string();
    } else if to == MissionState::Completed || to == MissionState::Cancelled {
        mission.last_error.clear();
    }
    let detail = if note.trim().is_empty() {
        format!("{} -> {}", from.as_str(), to.as_str())
    } else {
        format!("{} -> {}: {}", from.as_str(), to.as_str(), note.trim())
    };
    mission_push_event(mission, at, "transition", detail)?;
    Ok(())
}

pub(crate) fn mission_push_event(
    mission: &mut Mission,
    at: u64,
    kind: &str,
    detail: String,
) -> Result<(), String> {
    if kind.trim().is_empty() {
        return Err("mission event kind must not be empty".to_string());
    }
    if mission.events.len() >= MAX_MISSION_EVENTS {
        return Err(format!(
            "mission {} event log is full ({MAX_MISSION_EVENTS})",
            mission.id
        ));
    }
    mission.events.push(MissionEvent {
        at,
        kind: kind.to_string(),
        detail,
    });
    mission.updated_at = at;
    Ok(())
}

pub(crate) fn mission_record_verification(
    mission: &mut Mission,
    verification: MissionVerification,
) -> Result<(), String> {
    if !matches!(verification.status.as_str(), "passed" | "failed" | "blocked") {
        return Err(format!(
            "verification status '{}' must be passed|failed|blocked",
            verification.status
        ));
    }
    if verification.criterion.trim().is_empty() || verification.test.trim().is_empty() {
        return Err("verification requires a non-empty criterion and test name".to_string());
    }
    if mission.verifications.len() >= MAX_MISSION_VERIFICATIONS {
        return Err(format!(
            "mission {} verification log is full ({MAX_MISSION_VERIFICATIONS})",
            mission.id
        ));
    }
    let outcome = verification.status.clone();
    let criterion = verification.criterion.clone();
    let test = verification.test.clone();
    let at = verification.at;
    mission.verifications.push(verification);
    mission.updated_at = at;
    mission_push_event(
        mission,
        at,
        "verification",
        format!("[{outcome}] {criterion} — {test}"),
    )
}

pub(crate) fn mission_record_approval(
    mission: &mut Mission,
    at: u64,
    by: &str,
    decision: &str,
    note: &str,
) -> Result<(), String> {
    if mission.state != MissionState::AwaitingApproval {
        return Err(format!(
            "approvals are only accepted in AWAITING_APPROVAL (mission is {})",
            mission.state.as_str()
        ));
    }
    if !matches!(decision, "approved" | "rejected") {
        return Err("approval decision must be 'approved' or 'rejected'".to_string());
    }
    if by.trim().is_empty() {
        return Err("approval requires an approver identity".to_string());
    }
    let plan = mission
        .plan
        .as_ref()
        .ok_or_else(|| "cannot approve a mission without a plan".to_string())?;
    let hash = mission_plan_hash(plan);
    mission.approvals.push(MissionApproval {
        at,
        by: by.to_string(),
        decision: decision.to_string(),
        note: note.to_string(),
        plan_hash: hash.clone(),
    });
    mission.updated_at = at;
    mission_push_event(
        mission,
        at,
        "approval",
        format!("{decision} by {by} (plan {hash}){}", if note.trim().is_empty() { String::new() } else { format!(": {}", note.trim()) }),
    )
}

/// Load a mission store; a missing file starts empty, any parse/schema
/// failure is surfaced (fail closed — corrupt evidence is never clobbered).
pub(crate) fn load_missions_store(path: &Path) -> Result<MissionStore, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => parse_missions_store(&t, &path.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(missions_store_default()),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

pub(crate) fn parse_missions_store(text: &str, origin: &str) -> Result<MissionStore, String> {
    let store: MissionStore =
        serde_json::from_str(text).map_err(|e| format!("parse {origin}: {e}"))?;
    let mut ids = std::collections::HashSet::new();
    for m in &store.missions {
        if m.id.trim().is_empty() || !ids.insert(m.id.as_str()) {
            return Err(format!("invalid or duplicate mission id '{}'", m.id));
        }
        if m.acceptance_criteria.iter().any(|c| c.trim().is_empty()) {
            return Err(format!("mission {} has an empty acceptance criterion", m.id));
        }
    }
    Ok(store)
}

pub(crate) fn save_missions_store(path: &Path, store: &MissionStore) -> Result<(), String> {
    let json = serde_json::to_string_pretty(store).map_err(|e| format!("serialize missions: {e}"))?;
    write_atomic(path, &format!("{json}\n"))
}

// ---------------------------------------------------------------------------
// Performance & Optimizer (PERF-07): profile, residency, recommendations,
// plan preview/apply/cancel — all through Tauri IPC (optimizer_overview).
// ---------------------------------------------------------------------------
pub(crate) fn validate_service_def(def: &ServiceDef) -> Result<(), String> {
    let id_ok = !def.id.is_empty()
        && def.id.len() <= 64
        && def.id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && def
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'));
    if !id_ok {
        return Err(format!("invalid service id '{}'", def.id));
    }
    if def.name.is_empty() || def.name.len() > 80 {
        return Err(format!("service {}: name must be 1..80 chars", def.id));
    }
    if def.port == 0 {
        return Err(format!("service {}: port must be 1..65535", def.id));
    }
    let probe_ok = def.probe == "tcp"
        || (def.probe.starts_with("http:/") && !def.probe.chars().any(char::is_whitespace));
    if !probe_ok {
        return Err(format!("service {}: probe must be 'tcp' or 'http:/<path>'", def.id));
    }
    match def.control.as_str() {
        "spawn" => {
            if def.program.as_deref().unwrap_or("").is_empty() {
                return Err(format!("service {}: control=spawn requires program", def.id));
            }
        }
        "brew" => {
            if def.brew_name.as_deref().unwrap_or("").is_empty() {
                return Err(format!("service {}: control=brew requires brew_name", def.id));
            }
        }
        "monitor" => {}
        other => return Err(format!("service {}: invalid control '{other}'", def.id)),
    }
    if def.args.len() > 64 || def.args.iter().any(|a| a.len() > 512) {
        return Err(format!("service {}: args exceed schema limits", def.id));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct TaskRecord {
    pub(crate) id: String,
    pub(crate) agent: String,
    pub(crate) service: String,
    pub(crate) model: String,
    pub(crate) prompt: String,
    pub(crate) status: String,
    pub(crate) result: String,
    pub(crate) error: String,
    pub(crate) created_at: u64,
    pub(crate) started_at: Option<u64>,
    pub(crate) finished_at: Option<u64>,
}

/// True when an identical task is already queued/running (anti-duplicate:
/// ^same agent+service+model+prompt within 60s returns the existing task).
pub(crate) fn is_duplicate_task(
    tasks: &[TaskRecord],
    agent: &str,
    service: &str,
    model: &str,
    prompt: &str,
    now: u64,
) -> bool {
    tasks.iter().rev().any(|t| {
        matches!(t.status.as_str(), "queued" | "running")
            && t.agent == agent
            && t.service == service
            && t.model == model
            && t.prompt == prompt
            && now.saturating_sub(t.created_at) < 60
    })
}

pub(crate) fn can_transition(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("queued", "running")
            | ("queued", "cancelled")
            | ("running", "completed")
            | ("running", "failed")
            | ("running", "cancelled")
    )
}

pub(crate) const TASK_AGENTS: [&str; 6] =
    ["local-server UI", "Qoder", "OpenCode", "Shams AI", "Ollama", "Repo agent"];
pub(crate) const TASK_SERVICES: [&str; 3] = ["llama-router", "ollama", "qwen4-standalone"];

pub(crate) fn validate_task_submission(
    agent: &str,
    service: &str,
    model: &str,
    prompt: &str,
) -> Result<(), String> {
    if !TASK_AGENTS.contains(&agent) {
        return Err(format!("invalid agent '{agent}' (schema enum)"));
    }
    if !TASK_SERVICES.contains(&service) {
        return Err(format!("invalid service '{service}' (schema enum)"));
    }
    if model.is_empty() || model.len() > 200 {
        return Err("model must be 1..200 chars (schema)".to_string());
    }
    let p = prompt.trim();
    if p.is_empty() || p.chars().count() > 8000 {
        return Err("prompt must be 1..8000 chars (schema)".to_string());
    }
    Ok(())
}

/// (url, JSON body) for one schema-valid task, per target service.
pub(crate) fn build_task_request(
    service: &str,
    model: &str,
    prompt: &str,
) -> Result<(String, serde_json::Value), String> {
    let messages = serde_json::json!([{ "role": "user", "content": prompt }]);
    match service {
        "llama-router" => Ok((
            "http://127.0.0.1:8083/v1/chat/completions".to_string(),
            serde_json::json!({
                "model": model,
                "messages": messages,
                "max_tokens": 512,
                "stream": false
            }),
        )),
        "qwen4-standalone" => Ok((
            "http://127.0.0.1:8081/v1/chat/completions".to_string(),
            serde_json::json!({
                "model": model,
                "messages": messages,
                "max_tokens": 512,
                "stream": false
            }),
        )),
        "ollama" => Ok((
            "http://127.0.0.1:11434/api/chat".to_string(),
            serde_json::json!({
                "model": model,
                "messages": messages,
                "stream": false,
                // Memory-optimised: cap KV context (server default loaded
                // 64K ctx ≈14 GB runner; 8K keeps our tasks lean).
                "options": { "num_ctx": 8192 }
            }),
        )),
        other => Err(format!("invalid service '{other}' (schema enum)")),
    }
}

/// Extract assistant text from a task response (llama-router or Ollama shape).
pub(crate) fn task_response_text(service: &str, v: &serde_json::Value) -> String {
    match service {
        "ollama" => v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string(),
        _ => v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string(),
    }
}

// ---------------------------------------------------------------------------
// Repo-aware debug/help agent model (config/repos.json, central schema).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RepoDef {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) related_ports: Vec<u16>,
    #[serde(default)]
    pub(crate) expect_paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ReposFile {
    repos: Vec<RepoDef>,
}

pub(crate) fn validate_repo_def(def: &RepoDef) -> Result<(), String> {
    let id_ok = !def.id.is_empty()
        && def.id.len() <= 64
        && def.id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && def
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'));
    if !id_ok {
        return Err(format!("invalid repo id '{}'", def.id));
    }
    if def.name.is_empty() || def.name.len() > 80 {
        return Err(format!("repo {}: name must be 1..80 chars", def.id));
    }
    if !(def.path.starts_with("~/") || def.path.starts_with('/')) || def.path.len() > 512 {
        return Err(format!("repo {}: path must be ~/… or /… (<=512 chars)", def.id));
    }
    if def.related_ports.len() > 16 || def.related_ports.iter().any(|p| *p == 0) {
        return Err(format!("repo {}: related_ports invalid", def.id));
    }
    if def.expect_paths.len() > 32 || def.expect_paths.iter().any(|p| p.is_empty() || p.len() > 512) {
        return Err(format!("repo {}: expect_paths invalid", def.id));
    }
    Ok(())
}

pub(crate) fn load_repos_from(path: &Path) -> Result<Vec<RepoDef>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let f: ReposFile = serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    for def in &f.repos {
        validate_repo_def(def)?;
    }
    Ok(f.repos)
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RepoInfo {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) description: String,
    pub(crate) related_ports: Vec<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PortState {
    pub(crate) port: u16,
    pub(crate) online: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RepoSnapshot {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) exists: bool,
    pub(crate) is_git: bool,
    pub(crate) branch: String,
    pub(crate) dirty_count: usize,
    pub(crate) dirty_sample: Vec<String>,
    pub(crate) last_commit: String,
    pub(crate) ports: Vec<PortState>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DebugCheck {
    pub(crate) name: String,
    pub(crate) status: String, // "ok" | "warn" | "fail"
    pub(crate) detail: String,
    pub(crate) fix: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct DebugReport {
    pub(crate) repo_id: String,
    pub(crate) checks: Vec<DebugCheck>,
    /// T-014: machine-level verified facts (RAM/swap/top consumer/gateway/
    /// wired limit) with fix hints — the "immediate handling" the Repo
    /// agent needs before proposing repo fixes.
    pub(crate) machine: Vec<MemoryCheck>,
}

// ---------------------------------------------------------------------------
// Backend API + RBAC + activity aggregation (central schema controlled).
// Roles: viewer (read) < operator (read + submit/cancel tasks) < admin (+
// service toggles, wired-limit). Tokens come from the environment only
// (LOCAL_SERVER_ADMIN_TOKEN / _OPERATOR_TOKEN / _VIEWER_TOKEN); with no
// tokens configured the loopback API runs in explicit dev mode (admin).
// ---------------------------------------------------------------------------

pub(crate) fn role_for_token(tokens: &std::collections::HashMap<String, String>, token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    tokens.get(token).cloned()
}

pub(crate) fn role_allows(role: &str, action: &str) -> bool {
    match action {
        "read" => matches!(role, "viewer" | "operator" | "admin"),
        "missions:read" => matches!(role, "viewer" | "operator" | "admin"),
        "missions:write" => matches!(role, "operator" | "admin"),
        "missions:approve" => role == "admin",
        "tasks:submit" | "tasks:cancel" => matches!(role, "operator" | "admin"),
        "watchdog:dismiss" => matches!(role, "operator" | "admin"),
        "services:toggle" | "wired:apply" | "optimizer:configure" => role == "admin",
        "optimizer:pin" | "optimizer:dismiss" => matches!(role, "operator" | "admin"),
        _ => false,
    }
}

pub(crate) fn tokens_from_env() -> std::collections::HashMap<String, String> {
    let mut m = std::collections::HashMap::new();
    for (var, role) in [
        ("LOCAL_SERVER_ADMIN_TOKEN", "admin"),
        ("LOCAL_SERVER_OPERATOR_TOKEN", "operator"),
        ("LOCAL_SERVER_VIEWER_TOKEN", "viewer"),
    ] {
        if let Ok(t) = std::env::var(var) {
            let t = t.trim();
            if !t.is_empty() {
                m.insert(t.to_string(), role.to_string());
            }
        }
    }
    m
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ActivityBucket {
    pub(crate) start: u64,
    pub(crate) tasks: usize,
    pub(crate) completed: usize,
    pub(crate) failed: usize,
    pub(crate) prompt_chars: usize,
    pub(crate) result_chars: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelActivity {
    pub(crate) model: String,
    pub(crate) service: String,
    pub(crate) tasks: usize,
    pub(crate) completed: usize,
    pub(crate) failed: usize,
    pub(crate) prompt_chars: usize,
    pub(crate) result_chars: usize,
    pub(crate) last_at: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ActivityReport {
    pub(crate) from: u64,
    pub(crate) to: u64,
    pub(crate) bucket_secs: u64,
    pub(crate) buckets: Vec<ActivityBucket>,
    pub(crate) per_model: Vec<ModelActivity>,
    pub(crate) totals: ModelActivity,
}

pub(crate) fn aggregate_activity(tasks: &[TaskRecord], from: u64, to: u64) -> ActivityReport {
    let span = to.saturating_sub(from).max(1);
    let bucket_secs = if span <= 48 * 3600 {
        3600
    } else if span <= 62 * 24 * 3600 {
        24 * 3600
    } else {
        7 * 24 * 3600
    };
    let n_buckets = ((span + bucket_secs - 1) / bucket_secs).max(1) as usize;
    let mut buckets: Vec<ActivityBucket> = (0..n_buckets)
        .map(|i| ActivityBucket {
            start: from + (i as u64) * bucket_secs,
            tasks: 0,
            completed: 0,
            failed: 0,
            prompt_chars: 0,
            result_chars: 0,
        })
        .collect();
    let mut per_model_map: std::collections::HashMap<String, ModelActivity> = std::collections::HashMap::new();
    let mut totals = ModelActivity {
        model: "all".to_string(),
        service: "all".to_string(),
        tasks: 0,
        completed: 0,
        failed: 0,
        prompt_chars: 0,
        result_chars: 0,
        last_at: 0,
    };
    let bump = |m: &mut ModelActivity, t: &TaskRecord| {
        m.tasks += 1;
        if t.status == "completed" {
            m.completed += 1;
        }
        if t.status == "failed" {
            m.failed += 1;
        }
        m.prompt_chars += t.prompt.chars().count();
        m.result_chars += t.result.chars().count();
        if t.created_at > m.last_at {
            m.last_at = t.created_at;
        }
    };
    for t in tasks.iter().filter(|t| t.created_at >= from && t.created_at < to) {
        let idx = (((t.created_at - from) / bucket_secs) as usize).min(n_buckets - 1);
        let b = &mut buckets[idx];
        b.tasks += 1;
        if t.status == "completed" {
            b.completed += 1;
        }
        if t.status == "failed" {
            b.failed += 1;
        }
        b.prompt_chars += t.prompt.chars().count();
        b.result_chars += t.result.chars().count();
        bump(&mut totals, t);
        let key = format!("{}|{}", t.service, t.model);
        let e = per_model_map.entry(key).or_insert_with(|| ModelActivity {
            model: t.model.clone(),
            service: t.service.clone(),
            tasks: 0,
            completed: 0,
            failed: 0,
            prompt_chars: 0,
            result_chars: 0,
            last_at: 0,
        });
        bump(e, t);
    }
    let mut per_model: Vec<ModelActivity> = per_model_map.into_values().collect();
    per_model.sort_by_key(|m| std::cmp::Reverse(m.tasks));
    ActivityReport { from, to, bucket_secs, buckets, per_model, totals }
}

// ---------------------------------------------------------------------------
// Dynamic resource usage (per-process CPU/memory via ps + lsof snapshots).
// GPU per-process accounting isn't available via public macOS APIs, so we
// report CPU/RSS per service process subtree + system memory totals.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResourceUsage {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) port: u16,
    pub(crate) control: String,
    pub(crate) pid: Option<u32>,
    /// The service's OWN process (launcher for router mode, serve process
    /// otherwise). `pid` may point at a router-mode model CHILD; ownership,
    /// provenance and supervision are judged against `control_pid` (the pid
    /// the manager spawned / launchd reports), while `pid` drives metrics.
    pub(crate) control_pid: Option<u32>,
    pub(crate) cpu_percent: f64,
    /// Physical footprint (pressure-relevant; for agent servers this
    /// replaces root RSS — Metal/malloc allocations RSS cannot see).
    pub(crate) mem_mb: f64,
    /// Subtree RSS from `ps` (includes mmap'd clean file-backed pages,
    /// e.g. GGUF weights — large for llama-server even when footprint
    /// is much smaller). Reported alongside footprint, never mixed.
    pub(crate) rss_mb: f64,
    pub(crate) online: bool,
    pub(crate) managed: bool,
    /// This app can safely stop the process (live spawn child, or
    /// provenance-verified recovered pid). Ollama's LaunchAgent is
    /// excluded: tiny footprint, always-on for clients — stopping it
    /// under pressure buys nothing and breaks them.
    pub(crate) controllable: bool,
}

/// Pure controllable rule (extracted for regression testing): a service
/// is app-controllable only with a LIVE identity-verified pid — a live
/// spawn child, or a recovered pid that matches the resolved process.
/// Offline services (pid None) are never controllable: `None == None`
/// once marked every stopped service stoppable, and optimise then churned
/// no-op stops across the whole registry. Ollama is excluded even when
/// running (see ResourceUsage.controllable).
pub(crate) fn controllable_for(
    child_alive: bool,
    service_id: &str,
    recovered_pid: Option<u32>,
    resolved_pid: Option<u32>,
    resolved_pid_alive: bool,
) -> bool {
    if child_alive {
        return true;
    }
    if service_id == "ollama" {
        return false;
    }
    match (recovered_pid, resolved_pid) {
        (Some(rp), Some(pp)) if rp == pp && resolved_pid_alive => true,
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct SystemResources {
    pub(crate) total_mem_mb: u64,
    pub(crate) used_mem_mb: u64,
    /// Reclaimable memory (free + inactive + speculative + purgeable pages):
    /// what a new model can actually use without hitting swap.
    pub(crate) free_mem_mb: u64,
    pub(crate) pressure: String,
    pub(crate) wired_limit_mb: String,
    pub(crate) wired_ok: bool,
    /// D-040/PERF-01 telemetry extension (additive; epoch-seconds wire
    /// format kept). Compressor-occupied memory, current swap allocation,
    /// and swap-in/out RATES (not allocations — a large static swap pool
    /// is not thrash; the rate is the signal, per spec §3).
    pub(crate) compressed_mb: u64,
    pub(crate) swap_used_mb: u64,
    pub(crate) swap_in_per_sec: f64,
    pub(crate) swap_out_per_sec: f64,
    /// macOS public APIs expose no per-process GPU/Metal accounting
    /// (M11); the flag makes the gap explicit instead of silently absent.
    pub(crate) gpu_metrics_available: bool,
}

/// Snapshot freshness: snapshots are generated on demand, so consumers
/// treat anything older than the staleness window as stale rather than
/// current (spec §4.2 req. 8).
pub(crate) fn snapshot_freshness(observed_at: u64, now: u64) -> &'static str {
    if now.saturating_sub(observed_at) <= 10 {
        "live"
    } else {
        "stale"
    }
}

/// Pure warning rules for a snapshot (D-040). Warnings are informational
/// strings for the UI/assistant — they never gate lifecycle decisions
/// (that is the memory guard's job) and never alert on a large static
/// swap allocation by itself.
pub(crate) fn snapshot_warnings(system: &SystemResources) -> Vec<String> {
    let mut out = Vec::new();
    if !system.wired_ok {
        out.push(format!(
            "Metal wired limit is {} MB (target 18944) — reapply with a user-run `sudo sysctl iogpu.wired_limit_mb=18944` (once per reboot)",
            system.wired_limit_mb
        ));
    }
    if system.swap_used_mb > 4096 {
        if system.swap_in_per_sec > 150.0 {
            out.push(format!(
                "Active swap thrash: {:.0} swap-in pages/s with {} MB swap allocated — free memory before loading more models",
                system.swap_in_per_sec, system.swap_used_mb
            ));
        } else {
            out.push(format!(
                "Swap allocation is high ({} MB) but swap-in rate is low ({:.0}/s) — historical allocation, not active thrash; no action required",
                system.swap_used_mb, system.swap_in_per_sec
            ));
        }
    }
    if matches!(system.pressure.as_str(), "high" | "critical") {
        out.push(format!(
            "Memory pressure is {} (available {} MB) — heavy model loads are refused until recovery",
            system.pressure, system.free_mem_mb
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// PERF-10/11/12 — benchmark records, outcome ring, ranking and collective
// planning (pure; IO stays in the Controller).
// ---------------------------------------------------------------------------

/// One benchmark run's measured profile (spec §13). `None` = not
/// measurable for this model class (e.g. ollama load happens inside the
/// first request, so load_secs stays None rather than lying).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BenchmarkRecord {
    pub(crate) model_id: String,
    pub(crate) at: u64,
    pub(crate) ok: bool,
    pub(crate) load_secs: Option<f64>,
    pub(crate) ttft_ms: Option<u64>,
    pub(crate) gen_tok_s: Option<f64>,
    pub(crate) peak_footprint_mb: Option<f64>,
    pub(crate) peak_rss_mb: Option<f64>,
    pub(crate) queue_wait_ms: u64,
    pub(crate) prompt_tokens: u64,
    pub(crate) completion_tokens: u64,
    pub(crate) total_secs: f64,
    pub(crate) error: String,
}

/// One observed inference outcome (gateway chat / collective stage).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModelOutcome {
    pub(crate) model_id: String,
    pub(crate) at: u64,
    pub(crate) ok: bool,
    pub(crate) gen_tok_s: Option<f64>,
    pub(crate) ttft_ms: Option<u64>,
}

/// PERF-12: rank models for a task profile from observed outcomes +
/// benchmark baselines. `task`: "fast" (lightweight preferred), "deep"
/// (heavy reasoning preferred), "balanced" (no size preference). Score =
/// success rate, then generation throughput, then latency; ties broken by
/// recency. Pure and testable.
pub(crate) fn rank_models_for_task(
    outcomes: &[ModelOutcome],
    benchmarks: &[BenchmarkRecord],
    task: &str,
) -> Vec<(String, f64)> {
    let mut ids: Vec<String> = Vec::new();
    for o in outcomes {
        if !ids.contains(&o.model_id) {
            ids.push(o.model_id.clone());
        }
    }
    for b in benchmarks {
        if !ids.contains(&b.model_id) {
            ids.push(b.model_id.clone());
        }
    }
    let mut scored: Vec<(String, f64)> = Vec::new();
    for id in ids {
        let est = estimate_model_mb(&id);
        // Task-class preference: fast avoids heavy, deep prefers heavy.
        let class_ok = match task {
            "fast" => est < 6000,
            "deep" => est >= 6000,
            _ => true,
        };
        let obs: Vec<&ModelOutcome> = outcomes.iter().filter(|o| o.model_id == id).collect();
        let bench: Vec<&BenchmarkRecord> = benchmarks.iter().filter(|b| b.model_id == id).collect();
        let total = obs.len() + bench.len();
        if total == 0 {
            continue; // no evidence: not ranked (honest, not guessed)
        }
        let successes = obs.iter().filter(|o| o.ok).count() + bench.iter().filter(|b| b.ok).count();
        let success_rate = successes as f64 / total as f64;
        let tok_s: Vec<f64> = obs
            .iter()
            .filter_map(|o| o.gen_tok_s)
            .chain(bench.iter().filter_map(|b| b.gen_tok_s))
            .collect();
        let avg_tok_s = if tok_s.is_empty() {
            0.0
        } else {
            tok_s.iter().sum::<f64>() / tok_s.len() as f64
        };
        let ttfts: Vec<u64> = obs
            .iter()
            .filter_map(|o| o.ttft_ms)
            .chain(bench.iter().filter_map(|b| b.ttft_ms))
            .collect();
        let avg_ttft = if ttfts.is_empty() {
            10_000u64
        } else {
            ttfts.iter().sum::<u64>() / ttfts.len() as u64
        };
        let last_at = obs.iter().map(|o| o.at).max().unwrap_or(0).max(bench.iter().map(|b| b.at).max().unwrap_or(0));
        let mut score = success_rate * 100.0 + avg_tok_s.min(60.0) - (avg_ttft as f64 / 1000.0).min(10.0);
        if class_ok {
            score += 25.0; // preferred class for the task
        }
        score += (last_at % 1000) as f64 / 1000.0; // recency tiebreak
        scored.push((id, (score * 1000.0).round() / 1000.0));
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored
}

/// PERF-11: one sequential-collective stage plan step.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CollectivePlanStep {
    pub(crate) model: String,
    /// run | run_after_unload | reject
    pub(crate) action: &'static str,
    pub(crate) reason: String,
}

/// PERF-11 pure sequential plan (spec §7.5): stages run one at a time; a
/// heavy stage following a loaded unloadable model plans an explicit
/// unload+verify between them (single-heavy residency). Parallel mode is
/// rejected outright on this machine class (24 GB, single-heavy policy) —
/// the orchestration engine may request it, the resource layer refuses.
pub(crate) fn collective_plan(
    stages: &[CollectiveStageReq],
    mode: &str,
    loaded: &[String],
    unloadable: &[String],
) -> Vec<CollectivePlanStep> {
    if mode != "sequential" {
        return stages
            .iter()
            .map(|s| CollectivePlanStep {
                model: s.model.clone(),
                action: "reject",
                reason: format!("mode '{mode}' not supported: single-heavy-model policy on 24 GB; use 'sequential'"),
            })
            .collect();
    }
    let mut out = Vec::new();
    let mut prev_loaded_unloadable: Option<String> = None;
    for s in stages {
        if loaded.contains(&s.model) {
            out.push(CollectivePlanStep {
                model: s.model.clone(),
                action: "run",
                reason: "already loaded — route directly".to_string(),
            });
            prev_loaded_unloadable = if unloadable.contains(&s.model) {
                Some(s.model.clone())
            } else {
                None
            };
            continue;
        }
        match &prev_loaded_unloadable {
            Some(prev) if !prev_loaded_unloadable.as_deref().map(|p| p == &s.model).unwrap_or(false) => {
                out.push(CollectivePlanStep {
                    model: s.model.clone(),
                    action: "run_after_unload",
                    reason: format!("unload+verify '{prev}' first (single-heavy residency)"),
                });
            }
            _ => {
                out.push(CollectivePlanStep {
                    model: s.model.clone(),
                    action: "run",
                    reason: "nothing unloadable resident — admission gate decides load".to_string(),
                });
            }
        }
        prev_loaded_unloadable = if unloadable.contains(&s.model) {
            Some(s.model.clone())
        } else {
            None
        };
    }
    out
}

#[derive(Debug, Clone)]
pub(crate) struct CollectiveStageReq {
    pub(crate) model: String,
    pub(crate) prompt: String,
    pub(crate) max_tokens: u64,
}

/// PERF-08 pure scheduling rule: acquire a heavy slot, join the bounded
/// FIFO queue, or reject with a structured overload (spec §7.3).
pub(crate) fn scheduler_decision(active: usize, queued: usize, cap: usize, max: usize) -> &'static str {
    if active < max {
        "acquire"
    } else if queued < cap {
        "enqueue"
    } else {
        "reject"
    }
}

/// PERF-09: evidence-backed recommendation (spec §9.4). Pure data; the
/// Controller supplies observed facts and handles dismissal (dismissal
/// never changes configuration). `fix` names the safest follow-through:
/// `plan:<scope>` (optimizer plan), `user-sudo:<thing>` (the user runs a
/// privileged command — the app never does), `manual:<thing>` (human
/// action), or none.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Recommendation {
    /// Stable source key — dismissal and dedupe key across refreshes.
    pub(crate) id: &'static str,
    /// info | warning | critical
    pub(crate) severity: &'static str,
    /// memory | config | residency | service | disk
    pub(crate) category: &'static str,
    pub(crate) title: String,
    pub(crate) evidence: Vec<String>,
    pub(crate) suggested_actions: Vec<String>,
    pub(crate) requires_approval: bool,
    pub(crate) fix: Option<String>,
}

/// Inputs gathered by the Controller from the reconciled snapshot +
/// environment observations (one call, no second inventory).
pub(crate) struct RecInputs<'a> {
    pub(crate) system: &'a SystemResources,
    /// Admission action for the current state (allow|warn|deny).
    pub(crate) admission_action: &'a str,
    pub(crate) admission_reason: &'a str,
    /// Ollama listener ownership: "launchagent" (capped agent) or
    /// "external" (Ollama.app GUI serve displaced it — KI-016).
    pub(crate) ollama_ownership: &'a str,
    pub(crate) ollama_running: bool,
    /// Heavy services resident (footprint > 6 GB, pid-deduped).
    pub(crate) heavy_count: usize,
    /// Free disk MB on the data volume (0 = unknown).
    pub(crate) disk_free_mb: u64,
    /// Already-dismissed recommendation ids (suppressed until expiry).
    pub(crate) dismissed: &'a [String],
}

/// Pure recommendation rules (PERF-09). Every recommendation carries
/// evidence and the safest action; nothing here mutates state.
pub(crate) fn generate_recommendations(input: &RecInputs) -> Vec<Recommendation> {
    let mut out = Vec::new();
    let s = input.system;
    // 1. Metal wired limit reset (once-per-boot; user-run sudo only).
    if !s.wired_ok {
        out.push(Recommendation {
            id: "wired-limit-reset",
            severity: "warning",
            category: "config",
            title: format!(
                "Metal wired limit is {} MB (target 18944) — large models may fail to allocate",
                s.wired_limit_mb
            ),
            evidence: vec![format!("iogpu.wired_limit_mb = {}", s.wired_limit_mb)],
            suggested_actions: vec![
                "Reapply once per reboot: run `sudo sysctl iogpu.wired_limit_mb=18944` yourself (this app never runs privileged commands)".to_string(),
            ],
            requires_approval: false,
            fix: Some("user-sudo:wired-limit".to_string()),
        });
    }
    // 2. Memory pressure.
    if matches!(s.pressure.as_str(), "high" | "critical") {
        out.push(Recommendation {
            id: "memory-pressure",
            severity: if s.pressure == "critical" { "critical" } else { "warning" },
            category: "memory",
            title: format!("Memory pressure is {} — heavy model loads are refused", s.pressure),
            evidence: vec![
                format!("available {} MB", s.free_mem_mb),
                format!("pressure band: {}", s.pressure),
            ],
            suggested_actions: vec![
                "Run Server optimise / Free memory (stops app-controllable services)".to_string(),
                "Unload or stop a resident heavy model before loading another".to_string(),
            ],
            requires_approval: false,
            fix: None,
        });
    }
    // 3. Active swap thrash (rate-gated; a static swap pool is NOT thrash).
    if s.swap_in_per_sec > 150.0 && s.swap_used_mb > 4096 {
        out.push(Recommendation {
            id: "swap-thrash",
            severity: "warning",
            category: "memory",
            title: "Active swap thrash — memory is spilling to disk".to_string(),
            evidence: vec![
                format!("swap-in {:.0} pages/s", s.swap_in_per_sec),
                format!("swap allocated {} MB", s.swap_used_mb),
                format!("available {} MB", s.free_mem_mb),
            ],
            suggested_actions: vec![
                "Free memory (Server optimise) before loading more models".to_string(),
            ],
            requires_approval: false,
            fix: None,
        });
    }
    // 4. Admission blocked.
    if input.admission_action == "deny" {
        out.push(Recommendation {
            id: "admission-blocked",
            severity: "warning",
            category: "residency",
            title: "Heavy model admission blocked by the memory guard".to_string(),
            evidence: vec![input.admission_reason.to_string()],
            suggested_actions: vec![
                "Free memory or unload the resident model, then retry the load".to_string(),
            ],
            requires_approval: false,
            fix: None,
        });
    }
    // 5. Ollama GUI displacement (KI-016): capped agent not serving.
    if input.ollama_running && input.ollama_ownership == "external" {
        out.push(Recommendation {
            id: "ollama-gui-displaced",
            severity: "warning",
            category: "service",
            title: "Ollama.app GUI serve is running — the capped (8192 ctx) agent is displaced".to_string(),
            evidence: vec![
                ":11434 listener is not com.sham4.ollama-serve (GUI injects OLLAMA_CONTEXT_LENGTH=65536)".to_string(),
                "A 64K-context runner can reach ~14 GB on this 24 GB machine (KI-016)".to_string(),
            ],
            suggested_actions: vec![
                "Quit Ollama.app (menu-bar icon → Quit), then press Start on the Ollama card to restore the capped agent".to_string(),
            ],
            requires_approval: false,
            fix: Some("manual:quit-ollama-gui".to_string()),
        });
    }
    // 6. Low disk (model caches are large; never auto-delete).
    if input.disk_free_mb > 0 && input.disk_free_mb < 10 * 1024 {
        out.push(Recommendation {
            id: "disk-low",
            severity: "warning",
            category: "disk",
            title: format!("Disk low: {} GB free", input.disk_free_mb / 1024),
            evidence: vec![format!("data volume free: {} MB", input.disk_free_mb)],
            suggested_actions: vec![
                "Review large caches (e.g. ~/.cache/huggingface) — this app never deletes model files automatically".to_string(),
            ],
            requires_approval: false,
            fix: None,
        });
    }
    // 7. Parallel heavy residency (watchdog usually covers; surface here too).
    if input.heavy_count > 1 {
        out.push(Recommendation {
            id: "parallel-heavy",
            severity: "critical",
            category: "residency",
            title: format!("{} heavy models resident in parallel", input.heavy_count),
            evidence: vec![format!("heavy services (footprint > 6 GB, pid-deduped): {}", input.heavy_count)],
            suggested_actions: vec![
                "Single-heavy-model policy: stop or unload one (Server optimise stops app-controllable services)".to_string(),
            ],
            requires_approval: false,
            fix: None,
        });
    }
    out.retain(|r| !input.dismissed.iter().any(|d| d.as_str() == r.id));
    out
}

#[derive(Debug, Clone)]
pub(crate) struct PsRow {
    pub(crate) pid: u32,
    pub(crate) ppid: u32,
    pub(crate) cpu: f64,
    pub(crate) rss_kb: u64,
}

/// Parse `ps -axo pid=,ppid=,%cpu=,rss=` output.
pub(crate) fn parse_ps_output(text: &str) -> Vec<PsRow> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(ppid), Some(cpu), Some(rss)) = (it.next(), it.next(), it.next(), it.next()) else {
            continue;
        };
        if let (Ok(pid), Ok(ppid), Ok(cpu), Ok(rss)) = (
            pid.parse::<u32>(),
            ppid.parse::<u32>(),
            cpu.parse::<f64>(),
            rss.parse::<u64>(),
        ) {
            rows.push(PsRow { pid, ppid, cpu, rss_kb: rss });
        }
    }
    rows
}

/// Sum CPU/RSS over a process subtree (service pid + its descendants,
/// e.g. Ollama serve + its llama-server runner holding the model).
pub(crate) fn subtree_usage(rows: &[PsRow], root: u32) -> (f64, u64) {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for r in rows {
        children.entry(r.ppid).or_default().push(r.pid);
    }
    let by_pid: std::collections::HashMap<u32, &PsRow> = rows.iter().map(|r| (r.pid, r)).collect();
    let mut stack = vec![root];
    let mut seen = std::collections::HashSet::new();
    let (mut cpu, mut rss) = (0f64, 0u64);
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(r) = by_pid.get(&pid) {
            cpu += r.cpu;
            rss += r.rss_kb;
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    (cpu, rss)
}

/// Parse `lsof -nP -iTCP -sTCP:LISTEN` output into port -> pid (first wins).
pub(crate) fn parse_lsof_port_pids(text: &str) -> std::collections::HashMap<u16, u32> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines().skip(1) {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() < 9 {
            continue;
        }
        let Ok(pid) = toks[1].parse::<u32>() else { continue };
        // Last token is "(LISTEN)"; the address is the one before it.
        let addr = if toks[toks.len() - 1] == "(LISTEN)" && toks.len() >= 2 {
            toks[toks.len() - 2]
        } else {
            toks[toks.len() - 1]
        };
        let Some(port_str) = addr.rsplit(':').next() else { continue };
        if let Ok(port) = port_str.parse::<u16>() {
            map.entry(port).or_insert(pid);
        }
    }
    map
}

/// Memory-pressure band from *available* (reclaimable) MB.
/// Bands are deliberately less trigger-happy than raw-used percentages:
/// inactive/speculative pages are reclaimable without swap, so ~3 GB
/// available is elevated, not an alert-worthy high.
pub(crate) fn pressure_level(available_mb: u64) -> &'static str {
    if available_mb >= 6144 {
        "ok"
    } else if available_mb >= 2048 {
        "elevated"
    } else if available_mb >= 1024 {
        "high"
    } else {
        "critical"
    }
}

/// Drop watchdog alerts older than 10 minutes so banners don't linger
/// after the condition that caused them has recovered.
pub(crate) fn prune_alerts(alerts: &mut Vec<WatchdogAlert>, now: u64) {
    let cutoff = now.saturating_sub(600);
    alerts.retain(|a| a.at >= cutoff);
}

/// Conservative resident-memory estimate for a model id/path (MB).
/// Used only by the memory guard; intentionally pessimistic.
pub(crate) fn estimate_model_mb(model: &str) -> u64 {
    let m = model.to_lowercase();
    if m.contains("qwen4") {
        12000
    } else if m.contains("27b") {
        7500
    } else if m.contains("30b") {
        19000
    } else if m.contains("8b") {
        6000
    } else if m.contains("7b") {
        5000
    } else if m.contains("2b") {
        1200
    } else {
        4096
    }
}

/// Stable logical model catalogue for the Universal Agent Gateway (D-012/D-018).
/// Agents use these IDs forever; upstream service/model mapping is ours to change.
#[derive(Debug, Clone)]
pub(crate) struct LogicalModel {
    pub(crate) id: &'static str,
    pub(crate) service: &'static str,
    pub(crate) upstream_model: &'static str,
    pub(crate) description: &'static str,
    pub(crate) chat: bool,
    pub(crate) embeddings: bool,
}

pub(crate) const LOGICAL_MODELS: &[LogicalModel] = &[
    LogicalModel {
        id: "bonsai-27b",
        service: "llama-router",
        upstream_model: "bonsai-27b",
        description: "Ternary-Bonsai-2 27B · PQ2_0 · vision via router preset",
        chat: true,
        embeddings: false,
    },
    LogicalModel {
        id: "bonsai-2b",
        service: "llama-router",
        upstream_model: "bonsai-2b",
        description: "Ternary-Bonsai-2 2B · PQ2_0 · fast",
        chat: true,
        embeddings: false,
    },
    LogicalModel {
        id: "qwen4-35b",
        service: "llama-router",
        upstream_model: "qwen4-35b",
        description: "Qwen4 35B A3B · UD-IQ2_XS · MTP speculative",
        chat: true,
        embeddings: false,
    },
    LogicalModel {
        id: "deepseek-r1-8b",
        service: "ollama",
        upstream_model: "deepseek-r1:8b",
        description: "DeepSeek R1 distill 8B via Ollama",
        chat: true,
        embeddings: false,
    },
    LogicalModel {
        id: "nomic-embed-text",
        service: "ollama",
        upstream_model: "nomic-embed-text:latest",
        description: "nomic-embed-text embeddings via Ollama",
        chat: false,
        embeddings: true,
    },
    LogicalModel {
        id: "twil-8b",
        service: "twil-8b",
        upstream_model: "twil-8b",
        description: "webAI TwIL-8B reasoning (math/code/IF) · Q4_K_M balanced · 8K ctx · own llama.cpp build",
        chat: true,
        embeddings: false,
    },
];

pub(crate) fn logical_model(id: &str) -> Option<&'static LogicalModel> {
    LOGICAL_MODELS.iter().find(|m| m.id == id)
}

pub(crate) fn gateway_upstream_port(service: &str) -> u16 {
    // Static registry ports (D-037): router moved to :8083 so the live
    // Bonsai standalone keeps :8080 for existing clients (Qoder/Shams).
    // The gateway handler additionally prefers whichever llama instance
    // is actually running (see gateway_port_for in lib.rs).
    match service {
        "ollama" => 11434,
        "bonsai-27b-standalone" => 8080,
        "twil-8b" => 8084,
        _ => 8083,
    }
}

/// Memory-optimised guard: a load/task may proceed when the estimated
/// footprint fits in available memory plus credit (e.g. the resident
/// router model's footprint, freed by `--models-max 1` on switch).
pub(crate) fn can_afford_model(available_mb: u64, est_mb: u64, credit_mb: u64) -> bool {
    est_mb <= available_mb.saturating_add(credit_mb).saturating_add(1024)
}

/// Apple Silicon model budget (D-039): wired-memory limit (or total RAM
/// when the limit is unset) minus a 2 GB safety headroom for
/// WindowServer/Metal overhead. Concurrent heavy models must fit under
/// this ceiling; the single-heavy-model default stays locked until
/// measured footprints prove otherwise.
pub(crate) fn model_budget_mb(total_mb: u64, wired_mb: u64) -> u64 {
    let cap = if wired_mb > 0 {
        wired_mb.min(total_mb)
    } else {
        total_mb
    };
    cap.saturating_sub(2048)
}

/// Whether a candidate model may load given what is already resident.
pub(crate) fn can_load_concurrently(
    single_heavy_only: bool,
    active_footprint_mb: f64,
    candidate_mb: u64,
    budget_mb: u64,
) -> bool {
    if single_heavy_only {
        active_footprint_mb <= 0.0 && candidate_mb <= budget_mb
    } else {
        active_footprint_mb + candidate_mb as f64 + 1536.0 <= budget_mb as f64
    }
}

// ---------------------------------------------------------------------------
// Watchdog + Server-optimise policy (pure rules; IO stays in the Controller).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct WatchdogAlert {
    pub(crate) code: String,
    pub(crate) level: String, // warn | critical
    pub(crate) message: String,
    pub(crate) action: String,
    pub(crate) at: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OptimisePlan {
    pub(crate) unload_router: bool,
    pub(crate) stop_managed: Vec<String>,
    pub(crate) advice: Vec<String>,
}

/// Swap-in rate band for repo-agent debug checks (pages/sec).
pub(crate) fn swap_rate_status(delta_pages: u64, secs: u64) -> &'static str {
    let rate = delta_pages / secs.max(1);
    if rate > 600 {
        "fail"
    } else if rate > 150 {
        "warn"
    } else {
        "ok"
    }
}

/// Specific, safe next action for the top memory consumer (managed
/// services can be stopped from the hub; externals get manual guidance).
pub(crate) fn consumer_fix_hint(id: &str, managed: bool) -> String {
    if managed {
        return "Stop it in All local servers above, or run Server optimise.".to_string();
    }
    match id {
        "ollama" => {
            "If idle: `ollama stop <model>` frees its runner (next request reloads it). Long-term cap already set via com.sham4.ollama-serve (OLLAMA_CONTEXT_LENGTH=8192)."
                .to_string()
        }
        "bonsai-27b-standalone" | "llama-router" => {
            "Stop the standalone server from its terminal if idle, or switch this client to the router on :8083 (one model resident)."
                .to_string()
        }
        "qwen4-standalone" => {
            "Stop Qwen4 standalone if idle (hub Start/Stop only works for app-spawned instances); prefer the router for model switching.".to_string()
        }
        "docker" => "Stop idle containers: `docker ps`, then `docker stop <name>` for ones you don't need.".to_string(),
        _ => "Stop it manually if idle, or free memory via Server optimise for managed services.".to_string(),
    }
}

/// T-014 machine memory checks for the repo agent's debug output:
/// verified facts with fix hints, never guesses.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct MemoryCheck {
    pub(crate) label: String,
    pub(crate) value: String,
    /// ok | warn | fail
    pub(crate) status: &'static str,
    pub(crate) fix_hint: String,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn memory_checks(
    free_mb: u64,
    pressure: &str,
    swap_delta_pages: u64,
    sample_secs: u64,
    top_id: &str,
    top_managed: bool,
    top_mem_mb: f64,
    gateway_online: bool,
    wired_ok: bool,
    wired_limit_mb: &str,
) -> Vec<MemoryCheck> {
    let mut out = Vec::new();
    let rate = swap_rate_status(swap_delta_pages, sample_secs);
    out.push(MemoryCheck {
        label: "swap activity (3s sample)".to_string(),
        value: format!(
            "{} pages in {}s (~{} pages/s) → {}",
            swap_delta_pages,
            sample_secs,
            swap_delta_pages / sample_secs.max(1),
            rate
        ),
        status: match rate {
            "fail" => "fail",
            "warn" => "warn",
            _ => "ok",
        },
        fix_hint: if rate == "ok" {
            String::new()
        } else {
            "free memory (Server optimise) before loading more models".to_string()
        },
    });
    out.push(MemoryCheck {
        label: "available memory".to_string(),
        value: format!("{} MB (pressure {})", free_mb, pressure),
        status: match pressure {
            "critical" | "high" => "fail",
            "elevated" => "warn",
            _ => "ok",
        },
        fix_hint: if matches!(pressure, "high" | "critical") {
            "unload/stop a resident heavy model or run Server optimise".to_string()
        } else if pressure == "elevated" {
            "avoid loading another model until pressure recovers".to_string()
        } else {
            String::new()
        },
    });
    out.push(MemoryCheck {
        label: format!("top memory consumer: {top_id}"),
        value: format!("{} MB footprint", top_mem_mb),
        status: "ok",
        fix_hint: consumer_fix_hint(top_id, top_managed),
    });
    out.push(MemoryCheck {
        label: "gateway :8090".to_string(),
        value: if gateway_online { "online".to_string() } else { "offline".to_string() },
        status: if gateway_online { "ok" } else { "fail" },
        fix_hint: if gateway_online {
            String::new()
        } else {
            "restart the backend API (Settings screen)".to_string()
        },
    });
    out.push(MemoryCheck {
        label: "Metal wired limit".to_string(),
        value: format!(
            "{} MB {}",
            wired_limit_mb,
            if wired_ok { "(18944 active)" } else { "(reset — reapply per boot)" }
        ),
        status: if wired_ok { "ok" } else { "warn" },
        fix_hint: if wired_ok {
            String::new()
        } else {
            "run `sudo sysctl iogpu.wired_limit_mb=18944` yourself (this app never runs privileged commands)".to_string()
        },
    });
    out
}

/// Part 13: virtual orchestrator model IDs exposed through the permanent
/// gateway. They are NOT physical models: `local-auto` picks one pool
/// member from measured outcomes; `local-collective` runs an admission-
/// gated sequential collaboration. Kept out of LOGICAL_MODELS so the
/// physical catalogue, residency and benchmarks stay truthful.
pub(crate) const ORCHESTRATOR_MODELS: &[(&str, &str)] = &[
    (
        "local-auto",
        "Adaptive single-model selection from the verified local pool (measured outcomes + benchmarks); no fixed roles",
    ),
    (
        "local-collective",
        "Sequential multi-model collaboration (analyze → synthesize) with unload+verify between stages; admission-gated; parallel refused on 24 GB",
    ),
];

pub(crate) fn parse_vm_swapins(text: &str) -> u64 {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Swapins:") {
            if let Some(n) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.trim_end_matches('.').parse::<u64>().ok())
            {
                return n;
            }
        }
    }
    0
}

/// `vm_stat` cumulative Swapouts counter (D-040).
pub(crate) fn parse_vm_swapouts(text: &str) -> u64 {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Swapouts:") {
            if let Some(n) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.trim_end_matches('.').parse::<u64>().ok())
            {
                return n;
            }
        }
    }
    0
}

/// Parse `sysctl vm.swapusage` ("total = 9216.00M used = 8025.19M free = ...")
/// into (total_mb, used_mb).
pub(crate) fn parse_swapusage(text: &str) -> (f64, f64) {
    let mut total = 0.0;
    let mut used = 0.0;
    for tok in text.split_whitespace() {
        if tok.starts_with(|c: char| c.is_ascii_digit()) || tok.starts_with('-') {
            if let Ok(v) = tok.trim_end_matches('M').parse::<f64>() {
                if total == 0.0 {
                    total = v;
                } else if used == 0.0 {
                    used = v;
                }
            }
        }
    }
    (total, used)
}

pub(crate) fn heavy_services(resources: &[ResourceUsage]) -> Vec<&ResourceUsage> {
    // Dedupe by pid: one process must never count as two heavy services
    // (e.g. two registry entries sharing a port).
    let mut seen = std::collections::HashSet::new();
    resources
        .iter()
        .filter(|r| r.online && r.mem_mb > 6000.0 && r.pid.map(|p| seen.insert(p)).unwrap_or(false))
        .collect()
}

pub(crate) fn evaluate_watchdog(
    resources: &[ResourceUsage],
    system: &SystemResources,
    swap_delta_pages: u64,
    interval_secs: u64,
    now: u64,
) -> Vec<WatchdogAlert> {
    let mut out = Vec::new();
    let mk = |code: &str, level: &str, message: String, action: &str| WatchdogAlert {
        code: code.to_string(),
        level: level.to_string(),
        message,
        action: action.to_string(),
        at: now,
    };
    if system.free_mem_mb < 1024 {
        out.push(mk("pressure_critical", "critical",
            format!("Available RAM critically low: {} MB (pressure {})", system.free_mem_mb, system.pressure),
            "Run Server optimise / Free memory now, or stop a heavy service."));
    } else if system.free_mem_mb < 2048 {
        out.push(mk("pressure_high", "warn",
            format!("Available RAM low: {} MB (pressure {})", system.free_mem_mb, system.pressure),
            "Unload the router model or stop an idle heavy service before loading more."));
    }
    let heavy = heavy_services(resources);
    if heavy.len() >= 2 {
        let names: Vec<String> = heavy.iter().map(|r| format!("{} ({} MB)", r.name, r.mem_mb.round() as u64)).collect();
        out.push(mk("parallel_heavy", if heavy.len() >= 3 { "critical" } else { "warn" },
            format!("{} heavy services resident in parallel: {}", heavy.len(), names.join(", ")),
            "Server optimise unloads the router model and stops managed duplicates; external ones need a manual stop."));
    }
    if let Some(top) = resources.iter().filter(|r| r.online).max_by(|a, b| a.mem_mb.partial_cmp(&b.mem_mb).unwrap_or(std::cmp::Ordering::Equal)) {
        if top.mem_mb > 16000.0 {
            out.push(mk("single_huge", "critical",
                format!("{} is using {} MB — near the whole machine's budget", top.name, top.mem_mb.round() as u64),
                "Stop it when idle, or switch to a smaller quant/context."));
        }
    }
    // CPU-active but residency near zero: downloading/stuck loading or a
    // wrapper — process existence must never read as model-loaded.
    for r in resources.iter().filter(|r| r.online) {
        if r.cpu_percent > 20.0 && r.rss_mb < 256.0 && r.mem_mb < 256.0 {
            out.push(mk("low_residency_active", "warn",
                format!("{} is CPU-active ({:.0}%) but resident memory is unexpectedly low (RSS {} MB, footprint {} MB) — downloading, stuck loading, or a wrapper process; the model is not resident yet", r.name, r.cpu_percent, r.rss_mb.round() as u64, r.mem_mb.round() as u64),
                "Check its log/download progress. Do not treat process existence as model-loaded; watch readiness/health instead."));
        }
    }
    let rate = swap_delta_pages / interval_secs.max(1);
    // Only alert when swap-in coincides with genuinely low available RAM;
    // load transients (model faulting in) swap a little even when healthy.
    if swap_delta_pages > 2000 && rate > 150 && system.free_mem_mb < 4096 {
        out.push(mk("swap_thrash", "warn",
            format!("Swap-in activity high: {} pages in {}s (~{} MB/s) — memory pressure is spilling to disk", swap_delta_pages, interval_secs, (rate * 16) / 1024),
            "Free memory (Server optimise), then avoid loading another model until available RAM recovers."));
    }
    out
}

pub(crate) fn plan_optimise(
    resources: &[ResourceUsage],
    system: &SystemResources,
    router_loaded: Option<&str>,
) -> OptimisePlan {
    let heavy = heavy_services(resources);
    let pressure_bad = matches!(system.pressure.as_str(), "high" | "critical") || system.free_mem_mb < 2048;
    let mut plan = OptimisePlan { unload_router: false, stop_managed: vec![], advice: vec![] };
    if pressure_bad || heavy.len() > 1 {
        let router_managed = resources.iter().any(|r| r.id == "llama-router" && r.managed);
        plan.unload_router = router_loaded.is_some() && !router_managed;
        // Stop every app-controllable service (spawn children AND
        // provenance-verified recovered orphans), biggest first —
        // a recovered service is as safe to stop as a spawn child.
        let mut managed: Vec<(&String, &f64)> = resources
            .iter()
            .filter(|r| r.controllable)
            .map(|r| (&r.id, &r.mem_mb))
            .collect();
        managed.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
        plan.stop_managed = managed.iter().map(|(id, _)| id.to_string()).collect();
        for h in &heavy {
            if !plan.stop_managed.contains(&h.id) {
                plan.advice.push(format!(
                    "external heavy service still resident: {} ({} MB) — stop it manually if you don't need it",
                    h.name, h.mem_mb.round() as u64
                ));
            }
        }
        if plan.stop_managed.is_empty() && !plan.unload_router {
            plan.advice.push(
                "nothing app-controllable to free; external heavy services remain resident (stop them from their own manager)".to_string(),
            );
        }
    } else if system.wired_ok {
        plan.advice.push(format!(
            "already optimal: pressure {} (available {} MB), {} heavy service(s) resident",
            system.pressure, system.free_mem_mb, heavy.len()
        ));
    } else {
        plan.advice.push(format!(
            "no heavy service to free: pressure {} (available {} MB), {} heavy service(s) resident",
            system.pressure, system.free_mem_mb, heavy.len()
        ));
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_agent_profiles_are_valid() {
        // Guards the shipped data file: if config/agent-profiles.json drifts
        // out of contract, the bundled app's Agent Registry breaks silently.
        let tmp = std::env::temp_dir().join(format!("lm-agent-profiles-test-{}.json", std::process::id()));
        std::fs::write(&tmp, EMBEDDED_AGENT_PROFILES).unwrap();
        let profiles = load_agent_profiles(&tmp).expect("embedded agent profiles must validate");
        std::fs::remove_file(&tmp).ok();
        assert_eq!(profiles.len(), 5);
        for role in ["planner", "coder", "tester", "reviewer", "release-agent"] {
            assert!(profiles.iter().any(|p| p.role == role), "missing role {role}");
        }
    }

    #[test]
    fn missing_agent_profiles_file_falls_back_to_embedded() {
        let missing = std::env::temp_dir().join("lsms-definitely-missing-agent-profiles.json");
        let profiles = load_agent_profiles(&missing).expect("missing file must fall back to embedded profiles");
        assert_eq!(profiles.len(), 5);
    }

    fn embedded_profiles() -> Vec<AgentProfile> {
        load_agent_profiles(Path::new("/nonexistent/lsms-test-agent-profiles.json")).unwrap()
    }

    fn profile_with_role(role: &str) -> AgentProfile {
        embedded_profiles()
            .into_iter()
            .find(|p| p.role == role)
            .unwrap_or_else(|| panic!("missing embedded profile role {role}"))
    }

    #[test]
    fn profile_gate_is_deny_by_default() {
        let planner = profile_with_role("planner");
        let coder = profile_with_role("coder");
        let tester = profile_with_role("tester");
        let reviewer = profile_with_role("reviewer");
        let release = profile_with_role("release-agent");

        // Filesystem: read for all scoped profiles, write only when not read-only.
        assert!(profile_allows_action(&planner, "filesystem:read"));
        assert!(!profile_allows_action(&planner, "filesystem:write"));
        assert!(!profile_allows_action(&reviewer, "filesystem:write"));
        assert!(profile_allows_action(&coder, "filesystem:write"));

        // Tool execution must be explicitly allowlisted and never denied.
        assert!(!profile_allows_action(&planner, "tools:execute"));
        assert!(profile_allows_action(&coder, "tools:execute"));
        assert!(profile_allows_action(&planner, "tool:read_file"));
        assert!(profile_allows_action(&coder, "tool:write_file"));
        assert!(!profile_allows_action(&planner, "tool:write_file"));

        // Task roles: only planner/coder submit; only release-agent approves.
        assert!(profile_allows_action(&planner, "tasks:submit"));
        assert!(profile_allows_action(&coder, "tasks:submit"));
        assert!(!profile_allows_action(&tester, "tasks:submit"));
        assert!(!profile_allows_action(&reviewer, "tasks:submit"));
        assert!(!profile_allows_action(&coder, "tasks:approve"));
        assert!(profile_allows_action(&release, "tasks:approve"));

        // Unknown actions and unknown tools are denied.
        assert!(!profile_allows_action(&coder, "bogus:action"));
        assert!(!profile_allows_action(&planner, "tool:nope"));
        assert!(!profile_allows_action(&planner, ""));
    }

    #[test]
    fn profile_save_update_delete_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lsms-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("agent-profiles.json");

        let mut coder = profile_with_role("coder");
        save_agent_profile_to(&path, coder.clone()).expect("create");
        assert_eq!(read_agent_profiles_file(&path).unwrap().profiles.len(), 1);

        // Update in place (same id must not duplicate).
        coder.name = "Coder Two".to_string();
        let after = save_agent_profile_to(&path, coder.clone()).expect("update");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "Coder Two");

        // Invalid profile is rejected without touching the file.
        let mut bad = coder.clone();
        bad.role = "admin".to_string();
        assert!(save_agent_profile_to(&path, bad).is_err());
        assert_eq!(read_agent_profiles_file(&path).unwrap().profiles.len(), 1);

        // Delete removes only the requested id.
        let left = delete_agent_profile_from(&path, &coder.id).expect("delete");
        assert!(left.is_empty());
        assert!(delete_agent_profile_from(&path, &coder.id).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_import_and_corrupt_registry_fail_closed() {
        let dir = std::env::temp_dir().join(format!("lsms-profiles-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("agent-profiles.json");

        // Import full container.
        let export = export_agent_profiles_from(&path).expect("export falls back to embedded");
        let imported = import_agent_profiles_to(&path, &export).expect("import container");
        assert_eq!(imported.len(), 5);

        // Duplicate ids and invalid JSON are refused, prior file preserved.
        let dup = r#"{"version":"1.0.0","profiles":[
            {"id":"a","name":"A","role":"coder","modelPreferences":[],"permissions":{"filesystem":{"basePath":"/tmp","readOnly":false},"tools":{"allowed":[],"denied":[]},"execution":{"timeoutSeconds":10}},"contextPolicy":{},"lifecycle":{},"auditIdentity":{"name":"a"},"createdAt":"","updatedAt":""},
            {"id":"a","name":"B","role":"coder","modelPreferences":[],"permissions":{"filesystem":{"basePath":"/tmp","readOnly":false},"tools":{"allowed":[],"denied":[]},"execution":{"timeoutSeconds":10}},"contextPolicy":{},"lifecycle":{},"auditIdentity":{"name":"b"},"createdAt":"","updatedAt":""}
        ]}"#;
        assert!(import_agent_profiles_to(&path, dup).is_err());
        assert_eq!(read_agent_profiles_file(&path).unwrap().profiles.len(), 5);
        assert!(import_agent_profiles_to(&path, "[]").is_err());
        assert!(import_agent_profiles_to(&path, "{not json").is_err());

        // A corrupt registry is surfaced and never silently overwritten.
        std::fs::write(&path, "{corrupt").unwrap();
        assert!(read_agent_profiles_file(&path).is_err());
        assert!(save_agent_profile_to(&path, profile_with_role("coder")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{corrupt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sample_plan() -> MissionPlan {
        MissionPlan {
            summary: "Plan".to_string(),
            steps: vec![MissionStep {
                id: "s1".to_string(),
                title: "Implement".to_string(),
                profile: "coder-1".to_string(),
                model: "qwen4-35b".to_string(),
                service: "llama-router".to_string(),
                prompt: "do it".to_string(),
                acceptance: vec!["unit tests pass".to_string()],
                status: "pending".to_string(),
            }],
        }
    }

    fn sample_mission() -> Mission {
        Mission {
            id: "m-1".to_string(),
            title: "Mission".to_string(),
            description: "desc".to_string(),
            state: MissionState::Created,
            created_at: 100,
            updated_at: 100,
            plan: None,
            acceptance_criteria: vec!["cargo test passes".to_string()],
            assignments: vec!["coder-1".to_string()],
            events: Vec::new(),
            artifacts: Vec::new(),
            approvals: Vec::new(),
            verifications: Vec::new(),
            last_error: String::new(),
        }
    }

    #[test]
    fn mission_state_machine_matrix() {
        use MissionState::*;
        assert!(mission_transition_allowed(Created, Planning));
        assert!(mission_transition_allowed(Planning, AwaitingApproval));
        assert!(mission_transition_allowed(AwaitingApproval, Executing));
        assert!(mission_transition_allowed(Executing, Verifying));
        assert!(mission_transition_allowed(Verifying, Completed));
        assert!(mission_transition_allowed(Failed, RetryPending));
        assert!(mission_transition_allowed(Blocked, RetryPending));
        assert!(mission_transition_allowed(RetryPending, Executing));

        // No skipping gates.
        assert!(!mission_transition_allowed(Created, Executing));
        assert!(!mission_transition_allowed(Created, Completed));
        assert!(!mission_transition_allowed(Planning, Executing));
        assert!(!mission_transition_allowed(AwaitingApproval, Completed));
        assert!(!mission_transition_allowed(Executing, Completed));
        assert!(!mission_transition_allowed(Verifying, Executing));
        // Terminal states stay terminal.
        assert!(Completed.is_terminal());
        assert!(Cancelled.is_terminal());
        for to in [
            Created, Planning, AwaitingApproval, Executing, Verifying, Failed, Blocked,
            Cancelled, RetryPending,
        ] {
            assert!(!mission_transition_allowed(Completed, to));
            assert!(!mission_transition_allowed(Cancelled, to));
        }
    }

    #[test]
    fn mission_requires_matching_approval_and_passing_verification() {
        let mut m = sample_mission();
        // CREATED -> PLANNING
        mission_apply_transition(&mut m, MissionState::Planning, 101, "start").unwrap();
        // Awaiting approval requires a non-empty plan.
        assert!(mission_apply_transition(&mut m, MissionState::AwaitingApproval, 102, "").is_err());
        m.plan = Some(sample_plan());
        mission_apply_transition(&mut m, MissionState::AwaitingApproval, 103, "plan ready").unwrap();
        // Executing without approval is refused.
        assert!(m.state == MissionState::AwaitingApproval);
        assert!(mission_apply_transition(&mut m, MissionState::Executing, 104, "").is_err());

        // Rejected approval does not unlock execution.
        mission_record_approval(&mut m, 105, "release-1", "rejected", "not yet").unwrap();
        assert!(mission_apply_transition(&mut m, MissionState::Executing, 106, "").is_err());

        // Approved for this exact plan unlocks execution.
        mission_record_approval(&mut m, 107, "release-1", "approved", "ship it").unwrap();
        mission_apply_transition(&mut m, MissionState::Executing, 108, "go").unwrap();

        // Outcome records are preserved as evidence even before verification.
        mission_push_event(&mut m, 109, "agent", "agent returned 200 OK".to_string()).unwrap();
        mission_record_verification(
            &mut m,
            MissionVerification {
                at: 110,
                criterion: "cargo test passes".to_string(),
                test: "cargo test".to_string(),
                status: "failed".to_string(),
                evidence: "1 failed".to_string(),
            },
        )
        .unwrap();
        mission_record_verification(
            &mut m,
            MissionVerification {
                at: 111,
                criterion: "some other criterion".to_string(),
                test: "none".to_string(),
                status: "passed".to_string(),
                evidence: "".to_string(),
            },
        )
        .unwrap();
        mission_apply_transition(&mut m, MissionState::Verifying, 112, "verify").unwrap();
        // A successful agent response / failed test cannot complete the mission.
        let err = mission_apply_transition(&mut m, MissionState::Completed, 113, "").unwrap_err();
        assert!(err.contains("cargo test passes"), "unexpected error: {err}");
        assert_eq!(m.state, MissionState::Verifying);

        // Passing verification for every criterion completes it.
        mission_record_verification(
            &mut m,
            MissionVerification {
                at: 114,
                criterion: "cargo test passes".to_string(),
                test: "cargo test".to_string(),
                status: "passed".to_string(),
                evidence: "25 passed".to_string(),
            },
        )
        .unwrap();
        mission_apply_transition(&mut m, MissionState::Completed, 115, "verified").unwrap();
        assert!(m.state.is_terminal());
        assert_eq!(m.events.len(), 11);
        assert_eq!(m.approvals.len(), 2);
        assert_eq!(m.verifications.len(), 3);
        assert_eq!(m.artifacts.len(), 0);
    }

    #[test]
    fn mission_plan_change_invalidates_approval_for_retry() {
        let mut m = sample_mission();
        m.state = MissionState::Planning;
        m.plan = Some(sample_plan());
        mission_apply_transition(&mut m, MissionState::AwaitingApproval, 10, "").unwrap();
        mission_record_approval(&mut m, 11, "release-1", "approved", "").unwrap();
        mission_apply_transition(&mut m, MissionState::Executing, 12, "").unwrap();
        mission_apply_transition(&mut m, MissionState::Failed, 13, "boom").unwrap();
        mission_apply_transition(&mut m, MissionState::RetryPending, 14, "").unwrap();

        // Same plan hash: retry allowed.
        assert!(mission_validate_transition(&m, MissionState::Executing).is_ok());

        // Mutating the plan changes the hash: retry must go back for approval.
        let mut changed = sample_plan();
        changed.steps[0].prompt = "different approach".to_string();
        assert_ne!(mission_plan_hash(&sample_plan()), mission_plan_hash(&changed));
        m.plan = Some(changed);
        assert!(mission_validate_transition(&m, MissionState::Executing).is_err());
    }

    #[test]
    fn mission_store_roundtrip_and_corrupt_fails_closed() {
        let dir = std::env::temp_dir().join(format!("lsms-missions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("missions.json");

        // Missing file starts empty.
        let mut store = load_missions_store(&path).unwrap();
        assert!(store.missions.is_empty());
        let mut m = sample_mission();
        m.state = MissionState::Planning;
        m.plan = Some(sample_plan());
        m.artifacts.push(MissionArtifact {
            at: 1,
            name: "report.md".to_string(),
            kind: "markdown".to_string(),
            content: "evidence".to_string(),
        });
        store.missions.push(m);
        save_missions_store(&path, &store).unwrap();

        let reloaded = load_missions_store(&path).unwrap();
        assert_eq!(reloaded.missions.len(), 1);
        assert_eq!(reloaded.missions[0].plan.as_ref().unwrap().steps.len(), 1);
        assert_eq!(reloaded.missions[0].artifacts[0].content, "evidence");

        // Corrupt file surfaces an error and is not clobbered.
        std::fs::write(&path, "{bad json").unwrap();
        assert!(load_missions_store(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{bad json");

        // Duplicate mission ids rejected.
        let dup = r#"{"version":"1.0.0","missions":[
            {"id":"m","title":"a","state":"CREATED","created_at":0,"updated_at":0,"acceptance_criteria":["x"]},
            {"id":"m","title":"b","state":"CREATED","created_at":0,"updated_at":0,"acceptance_criteria":["x"]}
        ]}"#;
        assert!(parse_missions_store(dup, "test").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
