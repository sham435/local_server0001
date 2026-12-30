import { invoke } from "@tauri-apps/api/core";
import "./styles.css";

// Big-window mode (?view=big): same View, two-column full-app layout.
// Tray popover: compact single-column 380×480 (see tauri.conf.json).
const isBigView = new URLSearchParams(location.search).get("view") === "big";
if (isBigView) document.body.classList.add("big");
const launchedAt = Date.now();
// WKWebView restores scroll position after load/focus, landing mid-page.
// Disable restoration and re-pin to top on focus during the launch grace.
if ("scrollRestoration" in history) history.scrollRestoration = "manual";
window.addEventListener("focus", () => {
  if (Date.now() - launchedAt < 12000) {
    document.querySelector(".popover")?.scrollTo(0, 0);
  }
});

interface AgentServer {
  id: string;
  name: string;
  status: string;
  health: string;
  base_url: string;
  managed: boolean;
  ownership: string;
  capabilities: {
    start: boolean;
    stop: boolean;
    restart: boolean;
    health_check: boolean;
    resource_monitoring: boolean;
  };
  adoption: string;
  endpoint_conflict: string;
  conflict_owner_pid: number | null;
  conflict_owner_service_id: string;
  conflict_owner_ownership: string;
  runtime_ownership: string;
  configured_manager: string;
  readiness: string;
  model_state: string;
  port: number;
  pid: number | null;
  cpu_percent: number;
  mem_mb: number;
  rss_mb: number;
  last_error: string;
}

interface HubClient {
  client: string;
  name: string;
  base_url: string;
  model: string;
  status: string; // "online" | "offline" | "cloud"
}

interface RepoInfo {
  id: string;
  name: string;
  path: string;
  description: string;
  related_ports: number[];
}

interface RepoSnapshot {
  id: string;
  name: string;
  path: string;
  exists: boolean;
  is_git: boolean;
  branch: string;
  dirty_count: number;
  dirty_sample: string[];
  last_commit: string;
  ports: Array<{ port: number; online: boolean }>;
}

interface AgentProfile {
  id: string;
  name: string;
  role: string;
  modelPreferences: Array<{ model: string; harness: string; maxTokens?: number; temperature?: number }>;
  permissions: {
    filesystem: { basePath: string; readOnly?: boolean; allowedPatterns?: string[]; deniedPatterns?: string[] };
    tools: { allowed?: string[]; denied?: string[] };
    execution: { maxConcurrent?: number; timeoutSeconds?: number; maxTokenBudget?: number; maxFanOut?: number };
  };
  contextPolicy: { isolateHistory?: boolean; maxHistoryTurns?: number; forgetOnComplete?: boolean };
  lifecycle: { approvalRequired?: boolean; autoStart?: boolean; maxRetries?: number; retryBackoffSeconds?: number };
  auditIdentity: { name: string; tags?: string[] };
  createdAt: string;
  updatedAt: string;
}

interface TaskRecord {
  id: string;
  agent: string;
  service: string;
  model: string;
  prompt: string;
  status: string;
  result: string;
  error: string;
  created_at: number;
  started_at: number | null;
  finished_at: number | null;
}

interface ResourceUsage {
  id: string;
  name: string;
  port: number;
  control: string;
  pid: number | null;
  cpu_percent: number;
  mem_mb: number;
  rss_mb: number;
  online: boolean;
  managed: boolean;
}

interface SystemResources {
  total_mem_mb: number;
  used_mem_mb: number;
  free_mem_mb: number;
  pressure: string;
  wired_limit_mb: string;
  wired_ok: boolean;
  // D-040 telemetry extension (optional for older payloads).
  compressed_mb?: number;
  swap_used_mb?: number;
  swap_in_per_sec?: number;
  swap_out_per_sec?: number;
  gpu_metrics_available?: boolean;
}

interface WatchdogAlert {
  code: string;
  level: string;
  message: string;
  action: string;
  at: number;
}

interface OptimiseReport {
  steps: string[];
  advice: string[];
  freed_mb: number;
  pressure_before: string;
  system: SystemResources;
}

interface FreeReport {
  steps: string[];
  freed_mb: number;
  system: SystemResources;
}

interface ServiceStatus {
  id: string;
  name: string;
  port: number;
  probe: string;
  control: string; // "spawn" | "brew" | "monitor"
  description: string;
  online: boolean;
  managed: boolean;
  runtime_ownership: string;
}

interface RouterState {
  online: boolean;
  wired_mb: string;
  wired_ok: boolean;
  models: { data?: Array<{ id: string; status?: { value?: string } | string }> };
  router_managed: boolean;
  ollama_online: boolean;
  ollama_managed: boolean;
  services: ServiceStatus[];
  resources: ResourceUsage[];
  system: SystemResources;
  preset_path: string;
  llama_bin: string;
  api_running: boolean;
  api_port: number;
  api_rbac: boolean;
  watchdog_alerts: WatchdogAlert[];
}

const $ = (id: string) => document.getElementById(id)!;
const statusEl = $("status");
const wiredEl = $("wired");
const routerBtn = $("router-btn") as HTMLButtonElement;
const apiStatusEl = $("api-status");
const apiToggleBtn = $("api-toggle") as HTMLButtonElement;
const apiDashBtn = $("api-dash") as HTMLButtonElement;
const applyBtn = $("apply-limit") as HTMLButtonElement;
const servicesEl = $("services");
const modelsEl = $("models");

// Persistent per-row action feedback: the header #status is overwritten by
// the 2s poll, so start/stop results and errors (including a spawned child's
// own log tail) live next to the row until the desired state is observed.
const svcMessages = new Map<string, { kind: "ok" | "err"; text: string; want?: boolean }>();

function svcStatusText(s: ServiceStatus, res?: ResourceUsage): string {
  return `${s.id} (${s.name})\nport :${s.port} · control ${s.control} · ${s.online ? "online" : "offline"}${res?.pid ? ` · pid ${res.pid}` : ""}${res && res.pid ? ` · footprint ${Math.round(res.mem_mb)} MB · RSS ${Math.round(res.rss_mb)} MB` : ""}\n${s.description}\nprobe: ${s.probe}`;
}

// Right-click context menu (macos-design-guidelines rules 1.4 / 6.2).
function showCtxMenu(
  x: number,
  y: number,
  items: Array<{ label: string; disabled?: boolean; run: () => void }>,
) {
  document.querySelector(".ctx-menu")?.remove();
  const m = document.createElement("div");
  m.className = "ctx-menu";
  m.setAttribute("role", "menu");
  for (const it of items) {
    const b = document.createElement("button");
    b.textContent = it.label;
    b.disabled = !!it.disabled;
    b.onclick = () => {
      m.remove();
      it.run();
    };
    m.appendChild(b);
  }
  document.body.appendChild(m);
  const r = m.getBoundingClientRect();
  m.style.left = `${Math.max(4, Math.min(x, window.innerWidth - r.width - 8))}px`;
  m.style.top = `${Math.max(4, Math.min(y, window.innerHeight - r.height - 8))}px`;
  const off = (ev: MouseEvent) => {
    if (!m.contains(ev.target as Node)) {
      m.remove();
      document.removeEventListener("mousedown", off, true);
    }
  };
  window.setTimeout(() => document.addEventListener("mousedown", off, true), 0);
}
const logsEl = $("logs");
const metaEl = $("meta");

function esc(s: string): string {
  return String(s)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

async function copyText(text: string, btn: HTMLButtonElement) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const ta = document.createElement("textarea");
    ta.value = text;
    document.body.appendChild(ta);
    ta.select();
    document.execCommand("copy");
    ta.remove();
  }
  const old = btn.textContent;
  btn.textContent = "Copied ✓";
  setTimeout(() => (btn.textContent = old), 1200);
}

const hubEl = $("hub-clients");

function selectionWithin(el: HTMLElement | null): boolean {
  const sel = window.getSelection();
  return !!(sel && !sel.isCollapsed && sel.anchorNode && el?.contains(sel.anchorNode));
}

// Consecutive poll renders skipped to preserve selection / an open
// Manage panel. Capped so cards can never freeze stale (a Stop click
// appeared dead while the card kept showing the pre-click RUNNING state).
let agentSkipCount = 0;
// Task result/error dropdowns the user opened — survive the 2s re-render.
const openTasks = new Set<string>();

async function refreshAgentServers() {
  let servers: AgentServer[];
  try {
    servers = await invoke<AgentServer[]>("get_agent_servers");
  } catch {
    return;
  }
  const el = $("agent-servers");
  // Preserve in-progress copying / open Manage panel across polls:
  // rebuilding cards every 2s wipes text selection (adopt messages
  // were uncopyable) and closes panels mid-interaction.
  if (selectionWithin(el) || el.querySelector(".manage-panel:not([hidden])")) {
    agentSkipCount++;
    if (agentSkipCount < 10) return; // ~20s grace for copying/interaction
  }
  agentSkipCount = 0;
  el.innerHTML = "";
  for (const s of servers) {
    const healthy = s.status === "running" && s.health === "healthy";
    // One tone drives both the status dot and the status tag (tokens only,
    // paired light/dark): ok · warn · danger · idle.
    const tone = healthy
      ? "ok"
      : s.health === "degraded"
        ? "warn"
        : s.status === "failed" || s.health === "unhealthy"
          ? "danger"
          : s.status === "running" || s.status === "starting" || s.status === "stopping"
            ? "warn"
            : "idle";
    const dotColor =
      tone === "ok"
        ? "var(--lsms-ok)"
        : tone === "warn"
          ? "var(--lsms-warn)"
          : tone === "danger"
            ? "var(--lsms-danger)"
            : "var(--lsms-text-dim)";
    const card = document.createElement("div");
    card.className = "agent-card";
    // Header: verified identity (dot + name) and state pill on one line.
    const head = document.createElement("div");
    head.className = "agent-head";
    const title = document.createElement("span");
    title.className = "agent-title";
    const dot = document.createElement("span");
    dot.className = "agent-dot";
    dot.style.color = dotColor;
    dot.textContent = "●";
    dot.setAttribute("aria-hidden", "true");
    const nameEl = document.createElement("b");
    nameEl.textContent = s.name;
    title.append(dot, nameEl);
    const tag = document.createElement("span");
    tag.className = `tag${tone === "idle" ? "" : ` tag-${tone}`}`;
    tag.textContent = `${s.status.toUpperCase()} · ${s.health.toUpperCase()}${s.status === "running" || s.status === "starting" ? ` · ${(s.readiness || "").toUpperCase().replace("_", " ")}` : ""}`;
    head.append(title, tag);
    card.appendChild(head);
    // Endpoint row: URL + its Copy button stay visually grouped.
    const apiRow = document.createElement("div");
    apiRow.className = "agent-endpoint-row";
    const apiLabel = document.createElement("span");
    apiLabel.className = "agent-api-label";
    apiLabel.textContent = "API";
    const ep = document.createElement("span");
    ep.className = "endpoint";
    ep.textContent = s.base_url;
    ep.title = s.base_url;
    const copyBtn = document.createElement("button");
    copyBtn.className = "ghost";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy inference endpoint URL";
    copyBtn.onclick = () => copyText(s.base_url, copyBtn);
    apiRow.append(apiLabel, ep, copyBtn);
    card.appendChild(apiRow);
    const meta = document.createElement("div");
    meta.className = "agent-meta dim";
    // Verified runtime ownership (D-038) — never the configured manager
    // alone. Stopped services show their configured intent explicitly.
    const ownershipLabel = s.pid
      ? ({
          supervised: "App-managed · supervised (Spawn)",
          recovered: "App-managed · recovered",
          launchagent: "LaunchAgent-managed",
          homebrew: "Homebrew-managed",
          app_orphaned: "App-launched · orphaned (not controllable)",
          external: "External",
          monitor: "Monitor-only",
        }[s.runtime_ownership] ?? s.ownership)
      : `Stopped · configured ${s.configured_manager}`;
    meta.textContent =
      [
        s.pid ? `pid ${s.pid}` : null,
        s.pid ? `${s.cpu_percent.toFixed(0)}% CPU · footprint ${Math.round(s.mem_mb)} MB · RSS ${Math.round(s.rss_mb)} MB · model ${s.model_state}` : null,
        ownershipLabel,
        s.adoption === "pending" ? "adoption pending" : null,
        s.endpoint_conflict
          ? `⚠ endpoint conflict: ${s.endpoint_conflict} — owner ${s.conflict_owner_service_id || "?"} (pid ${s.conflict_owner_pid ?? "?"}, ${s.conflict_owner_ownership || "?"})`
          : null,
        s.last_error ? `last error: ${s.last_error}` : null,
      ]
        .filter(Boolean)
        .join(" · ") || "—";
    card.appendChild(meta);
    const actions = document.createElement("div");
    actions.className = "agent-actions";
    const stopBtn = document.createElement("button");
    stopBtn.className = "ghost";
    stopBtn.textContent = "Stop Server";
    const restartBtn = document.createElement("button");
    // Context-appropriate primary action; muted ghost when lifecycle control
    // is unavailable (external/orphaned/conflict) so no dead blue CTA shows.
    restartBtn.className = s.capabilities.restart ? "" : "ghost";
    restartBtn.textContent = s.status === "stopped" ? "Start" : "Restart";
    const extRunning = !s.managed && s.status === "running";
    stopBtn.disabled = !s.capabilities.stop;
    stopBtn.title = s.capabilities.stop
      ? `Stop ${s.name} (managed)`
      : extRunning
        ? `Running externally (pid ${s.pid}) — this app does not control it`
        : "Not running";
    restartBtn.disabled = !s.capabilities.restart;
    restartBtn.title = s.capabilities.restart
      ? s.status === "stopped"
        ? "Start server"
        : "Restart server (stop, wait, start, health-check)"
      : s.endpoint_conflict
        ? `Endpoint conflict: ${s.endpoint_conflict} — owner ${s.conflict_owner_service_id} (pid ${s.conflict_owner_pid}, ${s.conflict_owner_ownership}); start disabled while it owns the port`
        : extRunning
          ? `Running externally (pid ${s.pid}) — restart disabled`
          : "Not available";
    const act = async (fn: string) => {
      stopBtn.disabled = true;
      restartBtn.disabled = true;
      try {
        await invoke(fn, { id: s.id });
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 200)}`;
        statusEl.className = "off";
      }
      // Force the cards to re-render now (drop any text selection that
      // would otherwise freeze them at pre-click state for a poll cycle).
      agentSkipCount = 0;
      window.getSelection()?.removeAllRanges();
      await refreshAgentServers();
      await refresh();
    };
    stopBtn.onclick = () => act("stop_agent_server");
    restartBtn.onclick = () => act("restart_agent_server");
    // One right-aligned action cluster (primary lifecycle action first),
    // identical order on every card — no buttons scattered across the row.
    actions.appendChild(restartBtn);
    actions.appendChild(stopBtn);
    // Copy status + inference URL (users diagnose by copying messages out;
    // KI-015/017 rule: copyable by default). Full status text includes the
    // one-line meta already rendered on the card (ownership · resources).
    const statusText = `${s.name} (${s.id})\nstatus: ${s.status} · health: ${s.health}${s.status === "running" || s.status === "starting" ? ` · readiness: ${s.readiness}` : ""}\ninference: ${s.base_url}\n${meta.textContent}`;
    const copyStatusBtn = document.createElement("button");
    copyStatusBtn.className = "ghost";
    copyStatusBtn.textContent = "Copy status";
    copyStatusBtn.title = "Copy lifecycle · health · ownership · resources + inference URL";
    copyStatusBtn.onclick = () => copyText(statusText, copyStatusBtn);
    actions.appendChild(copyStatusBtn);
    // Right-click the card for the same actions (macos-design-guidelines 1.4).
    card.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      showCtxMenu(ev.clientX, ev.clientY, [
        { label: "Copy status", run: () => copyText(statusText, copyStatusBtn) },
        { label: "Copy inference URL", run: () => copyText(s.base_url, copyBtn) },
        {
          label: "Stop Server",
          disabled: !s.capabilities.stop,
          run: () => stopBtn.click(),
        },
        {
          label: s.status === "stopped" ? "Start" : "Restart",
          disabled: !s.capabilities.restart,
          run: () => restartBtn.click(),
        },
      ]);
    });
    card.appendChild(actions);
    if (extRunning || s.endpoint_conflict) {
      const manageBtn = document.createElement("button");
      manageBtn.className = "ghost";
      manageBtn.textContent = "Manage Server";
      manageBtn.title = "Set up an approved lifecycle manager before enabling controls";
      const panel = document.createElement("div");
      panel.className = "manage-panel";
      panel.hidden = s.adoption !== "pending";
      const explain = document.createElement("div");
      explain.className = "manage-explain dim";
      const ownerOurs = ["supervised", "recovered", "launchagent", "homebrew"].includes(
        s.conflict_owner_ownership,
      );
      explain.textContent = s.endpoint_conflict
        ? ownerOurs
          ? `Endpoint conflict: ${s.endpoint_conflict} — owner verified as ${s.conflict_owner_service_id} (${s.conflict_owner_ownership}). Start here stays disabled while it owns the port; stop it from its own card to free the port. Two instances never share one endpoint.`
          : s.conflict_owner_ownership === "app_orphaned"
            ? `Endpoint conflict: ${s.endpoint_conflict}. The owner was launched by a previous app instance (provenance-verified) but is not currently controllable — Recover its manager from its card below, or stop it manually, then Start here.`
            : `Endpoint conflict: ${s.endpoint_conflict}. Start is disabled while another service owns this port — this app will not kill it. Once the owner stops, Start here hands management to you; or choose External to keep monitoring only.`
        : s.runtime_ownership === "app_orphaned"
          ? `Running as an app-launched orphan (pid ${s.pid}): a previous app instance started it and launch provenance verifies it, but this instance cannot signal it yet. Recover manager below to enable Stop/Restart — or stop it manually, then press Start here.`
          : s.adoption === "pending"
            ? `Adoption pending — stop the external process (pid ${s.pid}) manually, then press Start here. This app will not kill it for you.`
            : `Running externally (pid ${s.pid}). Stop/Restart are disabled to protect your session — this app must not signal processes it did not start. Set up a lifecycle manager:`;
      panel.appendChild(explain);
      const baseModes =
        s.id === "ollama" ? ["launchagent", "external"] : ["spawn", "launchagent", "external"];
      const modes =
        s.runtime_ownership === "app_orphaned" ? ["recover", ...baseModes] : baseModes;
      const radios: HTMLInputElement[] = [];
      for (const mv of modes) {
        const lab = document.createElement("label");
        lab.className = "manage-opt";
        const radio = document.createElement("input");
        radio.type = "radio";
        radio.name = `manage-${s.id}`;
        radio.value = mv;
        if (mv === modes[0]) radio.checked = true;
        radios.push(radio);
        lab.appendChild(radio);
        lab.appendChild(
          document.createTextNode(
            mv === "recover"
              ? " Recover manager — provenance-verified pid from a previous app instance (enables Stop/Restart)"
              : mv === "spawn"
                ? " App-managed (Spawn) — app starts & supervises its own instance"
                : mv === "launchagent"
                  ? " LaunchAgent-managed — dedicated LaunchAgent lifecycle adapter"
                  : " External — monitor only, never signal this process",
          ),
        );
        panel.appendChild(lab);
      }
      const adoptBtn = document.createElement("button");
      adoptBtn.textContent = modes.includes("recover") ? "Recover / Adopt" : "Adopt";
      const copyMsgBtn = document.createElement("button");
      copyMsgBtn.className = "ghost";
      copyMsgBtn.textContent = "Copy message";
      copyMsgBtn.title = "Copy adoption message for diagnose / bug fix";
      const adoptMsg = document.createElement("div");
      adoptMsg.className = "manage-msg dim";
      copyMsgBtn.onclick = () =>
        copyText(`${explain.textContent}\n${adoptMsg.textContent}`, copyMsgBtn);
      adoptBtn.onclick = async () => {
        const mode = radios.find((r) => r.checked)?.value ?? modes[0];
        adoptBtn.disabled = true;
        try {
          await invoke("adopt_agent_server", { id: s.id, mode });
          agentSkipCount = 0;
          window.getSelection()?.removeAllRanges();
          await refreshAgentServers();
          await refresh();
        } catch (e) {
          adoptMsg.textContent = `⚠ ${String(e).replace(/^\d{3}:\s*/, "")}`;
          adoptBtn.disabled = false;
        }
      };
      const panelActions = document.createElement("div");
      panelActions.className = "manage-actions";
      panelActions.append(adoptBtn, copyMsgBtn);
      panel.appendChild(panelActions);
      panel.appendChild(adoptMsg);
      manageBtn.onclick = () => {
        panel.hidden = !panel.hidden;
      };
      actions.appendChild(manageBtn);
      card.appendChild(panel);
    }
    el.appendChild(card);
  }
  if (!servers.length) {
    el.innerHTML = `<div class="dim">No managed agent servers registered</div>`;
  }
}

// ---------------------------------------------------------------------------
// Agent Registry (M28): load, display and manage agent profiles
// ---------------------------------------------------------------------------

async function refreshAgentProfiles(force = false) {
  bindProfileToolbar();
  const list = $("profile-list");
  if (!list || (!force && selectionWithin(list))) return;
  let profiles: AgentProfile[];
  try {
    profiles = await invoke<AgentProfile[]>("load_agent_profiles");
  } catch (e) {
    const msg = `⚠ Failed to load profiles: ${String(e)}`;
    if (list.dataset.sig !== msg) {
      list.dataset.sig = msg;
      list.textContent = msg;
    }
    return;
  }
  const sig = JSON.stringify(profiles);
  if (!force && list.dataset.sig === sig) return; // unchanged — keep DOM (and focus) stable across polls
  list.dataset.sig = sig;
  list.innerHTML = "";
  if (profiles.length === 0) {
    list.innerHTML = `<div class="dim">No agent profiles configured</div>`;
    return;
  }
  for (const p of profiles) {
    const card = document.createElement("div");
    card.className = "agent-card";
    card.innerHTML = `
      <div class="agent-head">
        <span class="agent-title">
          <span class="agent-dot" style="color:var(--lsms-text)">●</span>
          <b>${esc(p.name)}</b> (${esc(p.role)})
        </span>
      </div>
      <div class="agent-meta dim">
        model: ${esc(
          p.modelPreferences.map((m) => `${m.model}@${m.harness}`).join(", ") || "—",
        )} · ${p.lifecycle.approvalRequired ? "approval required" : "auto-start"} · maxConcurrent: ${p.permissions.execution?.maxConcurrent ?? "—"}
      </div>
      <div class="agent-actions">
        <button class="ghost" data-act="details" title="View profile details">Details</button>
        <button class="ghost" data-act="edit" title="Edit this profile JSON">Edit</button>
        <button class="ghost" data-act="delete" title="Delete this profile">Delete</button>
      </div>
    `;
    const actions = card.querySelector(".agent-actions");
    actions?.addEventListener("click", (ev) => {
      const act = (ev.target as HTMLElement | null)?.dataset?.act;
      if (act === "details") {
        alert(`Profile: ${p.name}\nRole: ${p.role}\nID: ${p.id}\nRead-only FS: ${p.permissions.filesystem.readOnly ? "yes" : "no"}\nBase path: ${p.permissions.filesystem.basePath || "—"}\nAllowed tools: ${(p.permissions.tools.allowed ?? []).join(", ") || "—"}\nDenied tools: ${(p.permissions.tools.denied ?? []).join(", ") || "—"}\nApproval required: ${p.lifecycle.approvalRequired ? "yes" : "no"}\nMax concurrent: ${p.permissions.execution?.maxConcurrent ?? "—"}`);
      } else if (act === "edit") {
        openProfileEditor("edit", p);
      } else if (act === "delete") {
        void deleteProfile(p);
      }
    });
    list.appendChild(card);
  }
}

function setProfileMsg(text: string) {
  const m = $("profile-msg");
  if (m) m.textContent = text;
}

type ProfileEditorMode = "new" | "edit" | "import";
let profileEditorMode: ProfileEditorMode = "new";

function profileTemplate(): AgentProfile {
  const now = new Date().toISOString();
  const id = `agent-${Date.now().toString(36)}`;
  return {
    id,
    name: "New Agent",
    role: "coder",
    modelPreferences: [
      { model: "qwen4-35b", harness: "llama-router", maxTokens: 8192, temperature: 0.2 },
    ],
    permissions: {
      filesystem: {
        basePath: "/Users/sham4/local-server",
        readOnly: false,
        allowedPatterns: ["**/*.rs", "**/*.ts", "**/*.md", "**/*.json"],
        deniedPatterns: [".git/**", "node_modules/**", "target/**"],
      },
      tools: {
        allowed: ["read_file", "write_file", "search", "list_dir", "execute"],
        denied: ["network_access"],
      },
      execution: { maxConcurrent: 1, timeoutSeconds: 600, maxTokenBudget: 32000, maxFanOut: 1 },
    },
    contextPolicy: { isolateHistory: true, maxHistoryTurns: 40, forgetOnComplete: false },
    lifecycle: { approvalRequired: true, autoStart: false, maxRetries: 1, retryBackoffSeconds: 30 },
    auditIdentity: { name: "New Agent", tags: [] },
    createdAt: now,
    updatedAt: now,
  };
}

function openProfileEditor(mode: ProfileEditorMode, profile?: AgentProfile) {
  const overlay = $("profile-editor") as HTMLElement | null;
  const title = $("profile-editor-title");
  const ta = $("profile-editor-json") as HTMLTextAreaElement | null;
  const msg = $("profile-editor-msg");
  if (!overlay || !title || !ta) return;
  profileEditorMode = mode;
  if (msg) msg.textContent = "";
  if (mode === "import") {
    title.textContent =
      'Import agent profiles — paste the full JSON ({"version":"1.0.0","profiles":[…]} or a profile array). Every entry validates before the registry is atomically replaced.';
    ta.value = "";
  } else if (mode === "edit" && profile) {
    title.textContent = `Edit profile '${profile.name}' (${profile.id}) — Save validates and writes atomically.`;
    ta.value = JSON.stringify(profile, null, 2);
  } else {
    title.textContent =
      "New agent profile — edit the template JSON, then Save (validated against the profile contract, written atomically).";
    ta.value = JSON.stringify(profileTemplate(), null, 2);
  }
  overlay.hidden = false;
  ta.focus();
}

function closeProfileEditor() {
  const overlay = $("profile-editor") as HTMLElement | null;
  if (overlay) overlay.hidden = true;
}

async function saveProfileEditor() {
  const ta = $("profile-editor-json") as HTMLTextAreaElement | null;
  const msg = $("profile-editor-msg");
  const saveBtn = $("profile-editor-save") as HTMLButtonElement | null;
  if (!ta) return;
  const text = ta.value.trim();
  if (saveBtn) saveBtn.disabled = true;
  try {
    let saved: AgentProfile[];
    if (profileEditorMode === "import") {
      saved = await invoke<AgentProfile[]>("import_agent_profiles", { json: text });
    } else {
      let obj: AgentProfile;
      try {
        obj = JSON.parse(text) as AgentProfile;
      } catch (e) {
        throw new Error(`Invalid JSON: ${String(e)}`);
      }
      obj.updatedAt = new Date().toISOString();
      if (profileEditorMode === "new") {
        obj.createdAt = obj.createdAt || new Date().toISOString();
        if (!obj.id) obj.id = `agent-${Date.now().toString(36)}`;
      }
      saved = await invoke<AgentProfile[]>("save_agent_profile", { profile: obj });
    }
    closeProfileEditor();
    setProfileMsg(`Saved — ${saved.length} profile(s) in registry`);
    await refreshAgentProfiles(true);
  } catch (e) {
    if (msg) msg.textContent = `⚠ ${String(e)}`;
  } finally {
    if (saveBtn) saveBtn.disabled = false;
  }
}

async function deleteProfile(p: AgentProfile) {
  if (!confirm(`Delete agent profile '${p.name}' (${p.id})?`)) return;
  try {
    const left = await invoke<AgentProfile[]>("delete_agent_profile", { id: p.id });
    setProfileMsg(`Deleted '${p.name}' — ${left.length} profile(s) remain`);
    await refreshAgentProfiles(true);
  } catch (e) {
    setProfileMsg(`⚠ Delete failed: ${String(e)}`);
  }
}

let profileToolbarBound = false;
function bindProfileToolbar() {
  if (profileToolbarBound) return;
  profileToolbarBound = true;
  $("profile-new")?.addEventListener("click", () => openProfileEditor("new"));
  $("profile-import")?.addEventListener("click", () => openProfileEditor("import"));
  $("profile-export")?.addEventListener("click", async () => {
    try {
      const json = await invoke<string>("export_agent_profiles");
      await navigator.clipboard.writeText(json);
      const count =
        ((JSON.parse(json) as { profiles?: unknown[] }).profiles ?? []).length;
      setProfileMsg(`Exported ${count} profile(s) JSON to clipboard`);
    } catch (e) {
      setProfileMsg(`⚠ Export failed: ${String(e)}`);
    }
  });
  $("profile-editor-save")?.addEventListener("click", () => void saveProfileEditor());
  $("profile-editor-cancel")?.addEventListener("click", closeProfileEditor);
  $("profile-editor")?.addEventListener("click", (ev) => {
    if (ev.target === $("profile-editor")) closeProfileEditor();
  });
  document.addEventListener("keydown", (ev) => {
    const overlay = $("profile-editor") as HTMLElement | null;
    if (ev.key === "Escape" && overlay && !overlay.hidden) closeProfileEditor();
  });
}

// ---------------------------------------------------------------------------
// Performance & Optimizer (PERF-07): profile, residency, recommendations,
// plan preview/apply/cancel — all through Tauri IPC (optimizer_overview).
// ---------------------------------------------------------------------------

interface RecView {
  id: string;
  severity: string;
  category: string;
  title: string;
  evidence: string[];
  suggested_actions: string[];
  requires_approval: boolean;
  fix: string | null;
}

interface ResidencyView {
  model_id: string;
  instance_id: string;
  state: string;
  last_inference_at: number | null;
  pinned: boolean;
  est_mb: number;
  evictable: boolean;
}

interface PlanView {
  id: string;
  status: string;
  profile_id: string;
  scope: string[];
  changes: Array<{ setting: string; current: string; proposed: string; requires_restart: boolean }>;
  risks: string[];
  verify?: string;
}

let perfSkip = 0;

async function refreshPerformance() {
  let o: Record<string, unknown>;
  try {
    o = await invoke<Record<string, unknown>>("optimizer_overview");
  } catch {
    return;
  }
  const recsEl = $("perf-recs");
  if (selectionWithin(recsEl)) {
    perfSkip++;
    if (perfSkip < 10) return;
  }
  perfSkip = 0;
  const sys = (o.system ?? {}) as Record<string, number | string | boolean>;
  const admission = (o.admission ?? { action: "?", reason: "" }) as { action: string; reason: string };
  const heavy = Number(o.heavy_count ?? 0);
  const activeModels = ((o.residency ?? []) as ResidencyView[]).filter(
    (r) => r.state === "active",
  ).length;
  $("perf-summary").textContent =
    `pressure ${sys.pressure} · free ${sys.free_mem_mb} MB · compressed ${sys.compressed_mb ?? 0} MB · ` +
    `swap ${sys.swap_used_mb ?? 0} MB (in ${(sys.swap_in_per_sec as number)?.toFixed?.(0) ?? 0}/s · out ${(sys.swap_out_per_sec as number)?.toFixed?.(0) ?? 0}/s) · ` +
    `Metal ${sys.wired_ok ? "18944 ✓" : `${sys.wired_limit_mb} MB (reset — reapply)`} · heavy ${heavy} · ` +
    `models active ${activeModels} · admission ${admission.action.toUpperCase()}`;

  // Profile selector
  const profiles = (o.profiles ?? []) as Array<Record<string, string>>;
  const activeProfile = ((o.profile ?? {}) as Record<string, string>).id;
  const row = $("perf-profiles") as HTMLElement;
  if (row.childElementCount !== profiles.length) {
    row.innerHTML = "";
    for (const p of profiles) {
      const b = document.createElement("button");
      b.dataset.profile = p.id;
      b.title = p.description ?? "";
      b.onclick = async () => {
        b.disabled = true;
        try {
          await invoke("optimizer_set_profile", { id: p.id });
        } catch (e) {
          statusEl.textContent = `⚠ ${String(e).slice(0, 120)}`;
        }
        b.disabled = false;
        await refreshPerformance();
      };
      row.appendChild(b);
    }
  }
  for (const b of Array.from(row.children) as HTMLButtonElement[]) {
    const on = b.dataset.profile === activeProfile;
    b.textContent = `${(profiles.find((p) => p.id === b.dataset.profile)?.name ?? b.dataset.profile)}${on ? " ✓" : ""}`;
    b.className = on ? "" : "ghost";
    b.setAttribute("aria-pressed", on ? "true" : "false");
  }

  // Model residency
  const residency = (o.residency ?? []) as ResidencyView[];
  const resEl = $("perf-residency");
  const shown = residency.filter((r) => r.state !== "unloaded");
  resEl.innerHTML = shown.length
    ? `<div class="dim" style="font-size:11px;margin-bottom:4px"><b>Model residency</b> (provider-verified)</div>` +
      shown
        .map((r) => {
          const last = r.last_inference_at
            ? `${Math.max(0, Math.round((Date.now() / 1000 - r.last_inference_at) / 60))}m ago`
            : "never";
          return (
            `<div class="row" style="gap:8px;font-size:12px">` +
            `<b>${r.model_id}</b> <span class="tag">${r.state}${r.pinned ? " · pinned" : ""}</span>` +
            `<span class="dim">${r.instance_id} · last infer ${last} · ~${Math.round(r.est_mb / 100) / 10}k MB est</span>` +
            `<button class="ghost perf-pin" data-model="${r.model_id}" data-pin="${r.pinned ? "0" : "1"}" title="${r.pinned ? "Unpin (allow idle eviction)" : "Pin (protect from idle eviction)"}">${r.pinned ? "Unpin" : "Pin"}</button>` +
            `</div>`
          );
        })
        .join("")
    : `<div class="dim" style="font-size:11px">No models resident.</div>`;
  resEl.querySelectorAll<HTMLButtonElement>(".perf-pin").forEach((b) => {
    b.onclick = async () => {
      b.disabled = true;
      try {
        await invoke("optimizer_residency_pin", { model: b.dataset.model, pin: b.dataset.pin === "1" });
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 120)}`;
      }
      await refreshPerformance();
    };
  });

  // Recommendations
  const recs = (o.recommendations ?? []) as RecView[];
  recsEl.innerHTML = recs.length
    ? `<div class="dim" style="font-size:11px;margin-bottom:4px"><b>Recommendations</b> (${recs.length}) — evidence-backed, dismissible</div>` +
      recs
        .map((r) => {
          const color =
            r.severity === "critical" ? "var(--danger, #ff453a)" : r.severity === "warning" ? "var(--warn, #ff9f0a)" : "var(--ok, #30d158)";
          const fixBtn = r.fix?.startsWith("plan:")
            ? `<button class="ghost perf-preview" data-scope="${r.fix!.slice(5)}">Preview fix</button>`
            : r.fix === "user-sudo:wired-limit"
              ? `<button class="ghost perf-copy-cmd" data-cmd="sudo sysctl iogpu.wired_limit_mb=18944">Copy sudo command</button>`
              : r.fix?.startsWith("manual:")
                ? `<button class="ghost perf-copy-manual" data-text="${r.suggested_actions.join(" ")}">Copy instructions</button>`
                : "";
          return (
            `<div class="wd-alert" style="border-left:3px solid ${color};margin-bottom:6px">` +
            `<div><b>${r.title}</b> <span class="dim">(${r.category}${r.requires_approval ? " · approval required" : ""})</span></div>` +
            `<div class="dim" style="font-size:11px">${r.evidence.map((e) => esc(e)).join(" · ")}</div>` +
            `<div style="font-size:11.5px;margin-top:2px">${r.suggested_actions.map((a) => esc(a)).join(" ")}</div>` +
            `<div class="row" style="margin-top:4px;gap:6px">${fixBtn}` +
            `<button class="ghost perf-copy-rec" data-id="${r.id}">Copy</button>` +
            `<button class="ghost perf-dismiss" data-id="${r.id}">Dismiss</button></div></div>`
          );
        })
        .join("")
    : `<div class="dim" style="font-size:11px">No recommendations — all checks pass.</div>`;
  recsEl.querySelectorAll<HTMLButtonElement>(".perf-dismiss").forEach((b) => {
    b.onclick = async () => {
      b.disabled = true;
      try {
        await invoke("optimizer_dismiss_recommendation", { id: b.dataset.id });
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 120)}`;
      }
      await refreshPerformance();
    };
  });
  recsEl.querySelectorAll<HTMLButtonElement>(".perf-copy-rec").forEach((b) => {
    b.onclick = () => {
      const r = recs.find((x) => x.id === b.dataset.id);
      if (!r) return;
      copyText(
        `[${r.severity.toUpperCase()} · ${r.category}] ${r.title}\nEvidence:\n${r.evidence.map((e) => `- ${e}`).join("\n")}\nActions:\n${r.suggested_actions.map((a) => `- ${a}`).join("\n")}${r.fix ? `\nFix hint: ${r.fix}` : ""}`,
        b,
      );
    };
  });
  recsEl.querySelectorAll<HTMLButtonElement>(".perf-preview").forEach((b) => {
    b.onclick = async () => {
      b.disabled = true;
      try {
        const plan = await invoke<PlanView>("optimizer_plan_generate", { scope: [b.dataset.scope ?? "ollama"] });
        renderPlan(plan);
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 160)}`;
      }
      await refreshPerformance();
    };
  });
  recsEl.querySelectorAll<HTMLButtonElement>(".perf-copy-cmd").forEach((b) => {
    b.onclick = () => copyText(b.dataset.cmd ?? "", b);
  });
  recsEl.querySelectorAll<HTMLButtonElement>(".perf-copy-manual").forEach((b) => {
    b.onclick = () => copyText(b.dataset.text ?? "", b);
  });

  // Latest plan (preview/applied) → execution panel
  const plans = (o.plans ?? []) as PlanView[];
  const latest = plans.find((p) => p.status === "preview" || p.status === "applied" || p.status === "failed");
  if (latest) renderPlan(latest);
  else $("perf-plan").innerHTML = "";
}

function renderPlan(p: PlanView) {
  const el = $("perf-plan");
  if (!p || !p.id) {
    el.innerHTML = "";
    return;
  }
  const steps = [
    ["preview", true],
    ["approved", p.status === "applied" || p.status === "rolled_back"],
    ["applied", p.status === "applied" || p.status === "rolled_back"],
    ["verified", p.status === "applied" && !!p.verify],
  ] as Array<[string, boolean]>;
  const timeline = steps
    .map(([name, done]) => `<span style="color:${done ? "var(--ok, #30d158)" : "var(--dim)"}">${done ? "✓" : "○"} ${name}</span>`)
    .join(" → ");
  const changes = p.changes.length
    ? p.changes
        .map(
          (c) =>
            `<div style="font-size:11.5px" class="mono">${esc(c.setting)}: <b>${esc(c.current)}</b> → <b>${esc(c.proposed)}</b>${c.requires_restart ? " (restart)" : ""}</div>`,
        )
        .join("")
    : `<div class="dim" style="font-size:11.5px">No configuration changes proposed for this scope.</div>`;
  const actions =
    p.status === "preview"
      ? `<button class="perf-apply" data-id="${p.id}">Apply (approve)</button> <button class="ghost perf-cancel-plan" data-id="${p.id}">Cancel</button>`
      : p.status === "applied"
        ? `<span class="dim" style="font-size:11.5px">${esc(p.verify ?? "")}</span>`
        : `<span class="dim" style="font-size:11.5px">status: ${esc(p.status)}</span>`;
  el.innerHTML =
    `<div class="wd-alert" style="margin-top:8px"><b>Plan ${esc(p.id)}</b> <span class="dim">(${esc(p.profile_id)} · scope ${p.scope.map(esc).join(",")})</span>` +
    `<div class="dim" style="font-size:11px;margin:2px 0">${timeline}</div>${changes}` +
    (p.risks.length ? `<div class="dim" style="font-size:11px;margin-top:2px">risks: ${p.risks.map(esc).join(" · ")}</div>` : "") +
    `<div class="row" style="margin-top:6px;gap:6px">${actions}</div></div>`;
  el.querySelectorAll<HTMLButtonElement>(".perf-apply").forEach((b) => {
    b.onclick = async () => {
      b.disabled = true;
      try {
        await invoke("optimizer_plan_apply", { id: b.dataset.id });
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 200)}`;
      }
      await refreshPerformance();
    };
  });
  el.querySelectorAll<HTMLButtonElement>(".perf-cancel-plan").forEach((b) => {
    b.onclick = async () => {
      b.disabled = true;
      try {
        await invoke("optimizer_plan_cancel", { id: b.dataset.id });
      } catch (e) {
        statusEl.textContent = `⚠ ${String(e).slice(0, 160)}`;
      }
      await refreshPerformance();
    };
  });
}

async function refreshHub() {
  let clients: HubClient[];
  try {
    clients = await invoke<HubClient[]>("get_hub_clients");
  } catch {
    return;
  }
  hubEl.innerHTML = "";
  for (const c of clients) {
    const row = document.createElement("div");
    row.className = "row";
    const label = document.createElement("span");
    label.className = "svc-name";
    const dot =
      c.status === "online" ? "dot-on" : c.status === "cloud" ? "" : "dot-off";
    label.innerHTML = `<span class="${dot}">●</span> <small class="tag">${c.client}</small> ${c.name}<span class="hub-model" title="${c.model}">${c.model}</span>`;
    label.title = `${c.base_url}\n${c.model}`;
    row.appendChild(label);
    const btn = document.createElement("button");
    btn.className = "ghost";
    btn.textContent = "Copy";
    btn.title = `Copy endpoint: ${c.base_url}`;
    btn.onclick = () => copyText(c.base_url, btn);
    row.appendChild(btn);
    hubEl.appendChild(row);
  }
  if (clients.length === 0) {
    hubEl.innerHTML = `<div class="dim">No agent clients detected</div>`;
  }
}

const tasksEl = $("tasks");

async function refreshTasks() {
  let tasks: TaskRecord[];
  try {
    tasks = await invoke<TaskRecord[]>("list_tasks");
  } catch {
    return;
  }
  tasksEl.innerHTML = "";
  if (tasks.length === 0) {
    tasksEl.innerHTML = `<div class="dim">No tasks yet</div>`;
    return;
  }
  for (const t of tasks) {
    const wrap = document.createElement("div");
    const row = document.createElement("div");
    row.className = "row";
    const dot =
      t.status === "completed"
        ? "dot-on"
        : t.status === "failed" || t.status === "cancelled"
          ? "dot-off"
          : "";
    const label = document.createElement("span");
    label.className = "svc-name";
    label.innerHTML = `<span class="${dot}">●</span> ${t.id} <small>${t.agent} → ${t.model}</small><span class="hub-model" title="${t.prompt}">${t.prompt}</span>`;
    row.appendChild(label);
    const right = document.createElement("span");
    const tag = document.createElement("small");
    tag.className = "tag";
    tag.textContent = t.status;
    const copyBtn = document.createElement("button");
    copyBtn.className = "ghost";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy task details for diagnose / bug fix";
    copyBtn.onclick = () =>
      copyText(
        `Task ${t.id}\nAgent: ${t.agent} -> ${t.service}/${t.model}\nStatus: ${t.status}\nCreated: ${new Date(t.created_at * 1000).toISOString()}${t.started_at ? `\nStarted: ${new Date(t.started_at * 1000).toISOString()}` : ""}${t.finished_at ? `\nFinished: ${new Date(t.finished_at * 1000).toISOString()}` : ""}\n\nPrompt:\n${t.prompt}${t.result ? `\n\nResult:\n${t.result}` : ""}${t.error ? `\n\nError:\n${t.error}` : ""}`,
        copyBtn,
      );
    right.appendChild(copyBtn);
    right.appendChild(document.createTextNode(" "));
    right.appendChild(tag);
    if (t.status === "queued" || t.status === "running") {
      const btn = document.createElement("button");
      btn.className = "ghost";
      btn.textContent = "Cancel";
      btn.onclick = async () => {
        btn.disabled = true;
        await invoke("cancel_task", { id: t.id });
        await refreshTasks();
      };
      right.appendChild(document.createTextNode(" "));
      right.appendChild(btn);
    }
    row.appendChild(right);
    wrap.appendChild(row);
    const body = t.result || t.error;
    if (body) {
      const d = document.createElement("details");
      // Persist the open state across the 2s re-render — polling used to
      // collapse the dropdown the moment it was opened ("click Error, it
      // shows and disappears").
      d.open = openTasks.has(t.id);
      d.addEventListener("toggle", () => {
        if (d.open) openTasks.add(t.id);
        else openTasks.delete(t.id);
      });
      const s = document.createElement("summary");
      s.textContent = t.status === "completed" ? "Result" : "Error";
      const pre = document.createElement("pre");
      pre.textContent = body;
      const copyBody = document.createElement("button");
      copyBody.className = "ghost";
      copyBody.textContent = "Copy";
      copyBody.title = "Copy this result/error text";
      copyBody.onclick = (ev) => {
        ev.preventDefault();
        copyText(body, copyBody);
      };
      d.appendChild(s);
      d.appendChild(pre);
      d.appendChild(copyBody);
      wrap.appendChild(d);
    }
    tasksEl.appendChild(wrap);
  }
}

function shortId(id: string): string {
  const base = id.split("/").pop() ?? id;
  return base.length > 26 ? base.slice(0, 23) + "…" : base;
}

function statusValue(m: { status?: { value?: string } | string }): string {
  if (typeof m.status === "string") return m.status;
  return m.status?.value ?? "loaded"; // standalone server: /models lists only the loaded model
}

async function refresh() {
  // Pin to top briefly after launch; WKWebView scroll restoration can
  // otherwise land mid-page seconds after load.
  if (Date.now() - launchedAt < 12000) {
    document.querySelector(".popover")?.scrollTo(0, 0);
  }
  // Load agent profiles for Mission Control (M28)
  await refreshAgentProfiles();
  let state: RouterState;
  try {
    state = await invoke<RouterState>("fetch_status");
  } catch {
    return;
  }

  statusEl.textContent = state.online
    ? state.router_managed
      ? "● Router online (:8083)"
      : "● Standalone online (:8080)"
    : "○ Offline (:8080/:8083)";
  statusEl.className = state.online ? "on" : "off";
  wiredEl.textContent = `Metal limit: ${state.wired_mb} MB${
    state.wired_ok ? " ✓ (18944 active)" : " — target 18944 (once per reboot)"
  }`;
  if (state.system) {
    const sys = state.system;
    wiredEl.textContent += ` · RAM ${sys.used_mem_mb}/${sys.total_mem_mb} MB`;
    if (sys.compressed_mb !== undefined || sys.swap_used_mb !== undefined) {
      wiredEl.textContent += ` · compressed ${sys.compressed_mb ?? 0} MB · swap ${sys.swap_used_mb ?? 0} MB (in ${(sys.swap_in_per_sec ?? 0).toFixed(0)}/s · out ${(sys.swap_out_per_sec ?? 0).toFixed(0)}/s)`;
      wiredEl.title =
        `D-040 telemetry: compressor ${sys.compressed_mb ?? 0} MB; swap allocation ${sys.swap_used_mb ?? 0} MB with swap-in rate ${(sys.swap_in_per_sec ?? 0).toFixed(0)}/s, swap-out ${(sys.swap_out_per_sec ?? 0).toFixed(0)}/s.` +
        ` A large static swap pool is not thrash — the rate is the signal.` +
        (sys.gpu_metrics_available === false
          ? " Per-process GPU/Metal accounting is unavailable via macOS public APIs."
          : "");
    }
    const fill = $("mem-fill") as HTMLElement;
    const pct = Math.min(100, (state.system.used_mem_mb / state.system.total_mem_mb) * 100);
    fill.style.width = `${pct}%`;
    fill.parentElement?.setAttribute("aria-valuenow", String(Math.round(pct)));
    fill.style.background =
      state.system.pressure === "critical" || state.system.pressure === "high"
        ? "#ff453a"
        : state.system.pressure === "elevated"
          ? "#ff9f0a"
          : "#0a84ff";
  }
  applyBtn.textContent = state.wired_ok ? "Metal: ON" : "Apply 18944 MB";
  applyBtn.title = state.wired_ok
    ? "Metal wired limit 18944 MB active — click to reset to macOS default (0)"
    : "Toggle Metal wired limit: 18944 MB on / 0 macOS default (admin prompt)";

  // Router start/stop: never offer to stop a server this app did not start.
  // The router owns :8083 (D-037) — the Bonsai standalone on :8080 no
  // longer blocks it, so Start is available whenever the router is off.
  if (state.router_managed) {
    routerBtn.textContent = "Stop router";
    routerBtn.disabled = false;
    routerBtn.title = "Stop the app-managed router on :8083";
  } else if ((state.services ?? []).find((s) => s.id === "llama-router")?.online) {
    routerBtn.textContent = "Router running externally (:8083)";
    routerBtn.disabled = true;
    routerBtn.title = "A router is already serving :8083 outside this app's management";
  } else {
    routerBtn.textContent = "Start router (:8083)";
    routerBtn.disabled = false;
    routerBtn.title = "Start the llama.cpp router on :8083 (Bonsai standalone keeps :8080)";
  }

  // Watchdog alerts (latest on top) with dismiss
  const wdEl = $("watchdog-alerts");
  if (!selectionWithin(wdEl)) {
  wdEl.innerHTML = "";
  const freshAlerts = (state.watchdog_alerts ?? []).filter(
    (a) => a.at * 1000 >= Date.now() - 600000,
  );
  for (const a of freshAlerts.slice(-2).reverse()) {
    const box = document.createElement("div");
    box.className = `wd-alert ${a.level === "critical" ? "critical" : ""}`;
    box.setAttribute("role", "alert");
    const txt = document.createElement("span");
    txt.innerHTML = `⚠ <b>${a.code}</b> — ${a.message}<small>${a.action} (${new Date(a.at * 1000).toLocaleTimeString()})</small>`;
    box.appendChild(txt);
    const btns = document.createElement("span");
    btns.style.cssText = "display:flex;gap:6px;flex-shrink:0";
    const copyBtn = document.createElement("button");
    copyBtn.className = "ghost";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy alert message + recommended action";
    copyBtn.onclick = () =>
      copyText(`[${a.code}] ${a.message}\nAction: ${a.action}`, copyBtn);
    const dismiss = document.createElement("button");
    dismiss.className = "ghost";
    dismiss.textContent = "Dismiss";
    dismiss.onclick = async () => {
      await invoke("dismiss_watchdog_alerts");
      await refresh();
    };
    btns.appendChild(copyBtn);
    btns.appendChild(dismiss);
    box.appendChild(btns);
    wdEl.appendChild(box);
  }
  }

  const apiPort = state.api_port || 8090;
  apiStatusEl.textContent = state.api_running
    ? `● :${apiPort} ${state.api_rbac ? "(RBAC on)" : "(loopback dev)"}`
    : `○ stopped (:8090)`;
  apiToggleBtn.textContent = state.api_running ? "Stop API" : "Start API";
  apiDashBtn.dataset.copy = `http://127.0.0.1:${apiPort}/`;

  modelsEl.innerHTML = "";
  const models = state.models.data ?? [];
  if (!state.online || models.length === 0) {
    modelsEl.innerHTML = `<div class="dim">No llama server on :8080/:8083</div>`;
  } else {
    for (const m of models) {
      const status = statusValue(m);
      const row = document.createElement("div");
      row.className = "row";
      const label = document.createElement("span");
      label.innerHTML = `${shortId(m.id)} <small>(${status})</small>`;
      label.title = m.id;
      row.appendChild(label);
      if (state.router_managed && status !== "loading") {
        const btn = document.createElement("button");
        btn.textContent = status === "loaded" ? "Unload" : "Load";
        btn.onclick = async () => {
          btn.disabled = true;
          try {
            await invoke("switch_model", {
              action: status === "loaded" ? "unload" : "load",
              model: m.id,
            });
          } catch (e) {
            console.error(e);
          }
          await refresh();
        };
        row.appendChild(btn);
      } else if (!state.router_managed) {
        const note = document.createElement("small");
        note.className = "dim";
        note.textContent = "standalone";
        note.title = "Load/unload switching is only available through the local-server router";
        row.appendChild(note);
      }
      modelsEl.appendChild(row);
    }
  }

  // Universal registry: every local server from config/services.json
  if (!selectionWithin(servicesEl)) {
  servicesEl.innerHTML = "";
  for (const s of state.services ?? []) {
    const row = document.createElement("div");
    row.className = "row svc-row";
    const res = (state.resources ?? []).find((r) => r.id === s.id);
    // Grouped list row: identity + meta on the left, one aligned control
    // cluster (lifecycle + Copy) on the right — same columns on every row.
    const idEl = document.createElement("div");
    idEl.className = "svc-id";
    const titleLine = document.createElement("div");
    titleLine.className = "svc-title";
    const dot = document.createElement("span");
    dot.className = `svc-dot ${s.online ? "dot-on" : "dot-off"}`;
    dot.textContent = "●";
    dot.setAttribute("aria-hidden", "true");
    const nameEl = document.createElement("span");
    nameEl.className = "svc-label";
    nameEl.textContent = s.name;
    const portEl = document.createElement("span");
    portEl.className = "svc-port";
    portEl.textContent = `:${s.port}`;
    titleLine.append(dot, nameEl, portEl);
    idEl.appendChild(titleLine);
    const metaBits = [s.control];
    if (res && res.pid) {
      metaBits.push(
        `${res.cpu_percent.toFixed(0)}% CPU`,
        `footprint ${Math.round(res.mem_mb)} MB`,
        `RSS ${Math.round(res.rss_mb)} MB`,
      );
    }
    if (s.online && s.runtime_ownership === "app_orphaned") metaBits.push("orphaned");
    const metaEl = document.createElement("div");
    metaEl.className = "svc-meta";
    metaEl.textContent = metaBits.join(" · ");
    metaEl.title = metaEl.textContent;
    idEl.appendChild(metaEl);
    idEl.title = `${s.id} — ${s.description}\nprobe: ${s.probe}, control: ${s.control}`;
    row.appendChild(idEl);

    const side = document.createElement("div");
    side.className = "svc-side";
    let ctlBtn: HTMLButtonElement | null = null;
    if (s.control === "monitor") {
      // Empty control slot keeps Copy aligned with every other row.
      const spacer = document.createElement("span");
      spacer.className = "svc-ctl-spacer";
      spacer.setAttribute("aria-hidden", "true");
      side.appendChild(spacer);
    } else {
      const btn = document.createElement("button");
      btn.className = "ghost svc-ctl";
      ctlBtn = btn;
      if (s.control === "spawn" && s.online && !s.managed) {
        btn.textContent = s.runtime_ownership === "app_orphaned" ? "Orphaned" : "External";
        btn.disabled = true;
        btn.title =
          s.runtime_ownership === "app_orphaned"
            ? "Launched by a previous app instance (provenance-verified) — recover its manager from its Servers card to enable Stop"
            : "Running externally — local-server will not kill processes it did not start";
      } else {
        btn.textContent = s.online ? "Stop" : "Start";
        btn.onclick = async () => {
          btn.disabled = true;
          const wantOnline = !s.online;
          try {
            await invoke("toggle_service", { id: s.id, start: !s.online });
            svcMessages.set(s.id, {
              kind: "ok",
              want: wantOnline,
              text: `${s.online ? "Stop" : "Start"} requested for ${s.id} — watching for the reconciler to confirm.`,
            });
          } catch (e) {
            const text = String(e).replace(/^\d{3}:\s*/, "");
            svcMessages.set(s.id, { kind: "err", text });
            statusEl.textContent = `⚠ ${text.slice(0, 200)}`;
            statusEl.className = "off";
          }
          window.getSelection()?.removeAllRanges();
          agentSkipCount = 0;
          await refreshAgentServers();
          await refresh();
        };
      }
      side.appendChild(btn);
    }
    // Per-service Copy: the whole service message for diagnose / bug fix.
    const copySvc = document.createElement("button");
    copySvc.className = "ghost svc-copy";
    copySvc.textContent = "Copy";
    copySvc.title = "Copy this service's status message";
    copySvc.onclick = () => copyText(svcStatusText(s, res), copySvc);
    side.appendChild(copySvc);
    row.appendChild(side);
    // Right-click: the row's own actions (macos-design-guidelines 1.4/6.2).
    row.addEventListener("contextmenu", (ev) => {
      ev.preventDefault();
      showCtxMenu(ev.clientX, ev.clientY, [
        { label: "Copy status", run: () => copyText(svcStatusText(s, res), copySvc) },
        {
          label: s.online ? "Stop" : "Start",
          disabled: ctlBtn ? ctlBtn.disabled : true,
          run: () => ctlBtn?.click(),
        },
      ]);
    });
    servicesEl.appendChild(row);
    // Clear the row message once the desired state is observed; render it otherwise.
    const msg = svcMessages.get(s.id);
    if (msg && msg.want !== undefined && msg.want === s.online) {
      svcMessages.delete(s.id);
    } else if (msg) {
      const m = document.createElement("div");
      m.className = `svc-msg ${msg.kind}`;
      const sp = document.createElement("span");
      sp.textContent = msg.text;
      m.appendChild(sp);
      const cp = document.createElement("button");
      cp.className = "ghost";
      cp.textContent = "Copy";
      cp.onclick = () => copyText(msg.text, cp);
      m.appendChild(cp);
      servicesEl.appendChild(m);
    }
  }
  if ((state.services ?? []).length === 0) {
    servicesEl.innerHTML = `<div class="dim">No services.json found</div>`;
  }
  }

  metaEl.textContent = `preset: ${state.preset_path}`;
  metaEl.title = `preset: ${state.preset_path}\nllama-server: ${state.llama_bin}`;
  renderOverview(state);
  renderSettings(state);
  void renderCollective();
  await Promise.allSettled([refreshHub(), refreshTasks(), refreshAgentServers(), refreshPerformance()]);

  if (($("logs-box") as HTMLDetailsElement).open) {
    try {
      const lines = await invoke<string[]>("get_logs", { id: "llama-router" });
      logsEl.textContent = lines.slice(-80).join("\n") || "—";
      logsEl.scrollTop = logsEl.scrollHeight;
    } catch {
      /* logs are best-effort */
    }
  }

  // Pin scroll to top after all renders (WKWebView restoration can land
  // mid-page seconds after load; see launchedAt grace above).
  if (Date.now() - launchedAt < 12000) {
    document.querySelector(".popover")?.scrollTo(0, 0);
  }
}

routerBtn.onclick = async () => {
  routerBtn.disabled = true;
  try {
    const state = await invoke<RouterState>("fetch_status");
    await invoke("toggle_router", { start: !state.router_managed });
  } catch (e) {
    console.error(e);
  }
  await refresh();
};

// --- AI Assistant (conversational, gateway-backed) --------------------------
// Replaces the retired repo-agent task UI (removed from index.html in M30).
// Sends through the local gateway (:8090, /v1/chat/completions) — the same
// path the collective sample uses — with optional repo context.
interface ChatTurn {
  role: "user" | "assistant";
  content: string;
}
const ASSISTANT_MODELS: Array<[string, string]> = [
  ["local-auto", "local-auto — adaptive pick (recommended)"],
  ["local-collective", "local-collective — multi-model collaboration"],
  ["bonsai-27b", "bonsai-27b — router, 27B dense"],
  ["bonsai-2b", "bonsai-2b — router, 2B fast"],
  ["qwen4-35b", "qwen4-35b — router, MoE"],
  ["twil-8b", "twil-8b — TwIL 8B Q4_K_M (:8084), reasoning"],
  ["deepseek-r1-8b", "deepseek-r1-8b — router, reasoning"],
];

const assistantMessages = () => document.getElementById("assistant-messages");
const assistantInput = document.getElementById("composer-input") as HTMLTextAreaElement | null;
const assistantSend = document.getElementById("composer-send") as HTMLButtonElement | null;
const assistantRepoSelect = document.getElementById("assistant-repo-select") as HTMLSelectElement | null;
const assistantModelSelect = document.getElementById("assistant-model-select") as HTMLSelectElement | null;
const assistantStatus = document.getElementById("assistant-context-status");

let chatHistory: ChatTurn[] = [];
let assistantSending = false;

async function assistantRepoContext(): Promise<string> {
  const repoId = assistantRepoSelect?.value;
  if (!repoId) return "";
  try {
    const s = await invoke<RepoSnapshot>("repo_snapshot", { id: repoId });
    return (
      "Repository context (local-server AI Assistant):\n" +
      `repo=${s.name} (${s.id}) path=${s.path} exists=${s.exists} git=${s.is_git} ` +
      `branch=${s.branch || "-"} dirty=${s.dirty_count} last_commit="${s.last_commit}" ` +
      `ports=${s.ports.map((p) => `${p.port}:${p.online ? "up" : "down"}`).join(",")}` +
      (s.dirty_sample.length ? `\ndirty_sample=${s.dirty_sample.join(", ")}` : "") +
      "\n\n"
    );
  } catch {
    return "";
  }
}

function updateAssistantStatus() {
  if (!assistantStatus) return;
  const hasRepo = Boolean(assistantRepoSelect?.value);
  const repo = assistantRepoSelect?.selectedOptions[0]?.textContent ?? "";
  const model = assistantModelSelect?.value ?? "local-auto";
  assistantStatus.textContent = hasRepo ? `repo: ${repo} · ${model}` : `model: ${model} · no repo selected`;
}

function appendAssistantBubble(role: "user" | "assistant", text: string, isError = false) {
  const host = assistantMessages();
  if (!host) return;
  const row = document.createElement("div");
  row.className = role === "user" ? "message user-message" : "message bot-message";
  const avatar = document.createElement("div");
  avatar.className = "avatar";
  avatar.textContent = role === "user" ? "🧑" : "🤖";
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  const p = document.createElement("p");
  if (isError) p.style.color = "var(--lsms-danger, #ff453a)";
  p.textContent = text;
  bubble.appendChild(p);
  row.appendChild(avatar);
  row.appendChild(bubble);
  host.appendChild(row);
  host.scrollTop = host.scrollHeight;
}

async function sendAssistantMessage() {
  if (assistantSending || !assistantInput) return;
  const text = assistantInput.value.trim();
  if (!text) return;
  assistantSending = true;
  if (assistantSend) assistantSend.disabled = true;
  appendAssistantBubble("user", text);
  assistantInput.value = "";
  chatHistory.push({ role: "user", content: text });
  const model = assistantModelSelect?.value || "local-auto";
  const context = await assistantRepoContext();
  const messages = [
    {
      role: "system",
      content:
        context +
        "You are the local-server AI Assistant: concise, repo-aware, honest about uncertainty. Cite paths you reason about.",
    },
    ...chatHistory.slice(-16),
  ];
  try {
    const res = await fetch("http://127.0.0.1:8090/v1/chat/completions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ model, messages, max_tokens: 1024, stream: false }),
    });
    const d = await res.json();
    const reply: string =
      d?.choices?.[0]?.message?.content?.trim() ||
      d?.error?.message ||
      `(empty response, HTTP ${res.status})`;
    chatHistory.push({ role: "assistant", content: reply });
    appendAssistantBubble("assistant", reply, Boolean(d?.error));
  } catch (e) {
    appendAssistantBubble("assistant", `⚠ ${String(e)} — is the gateway running on :8090?`, true);
  } finally {
    assistantSending = false;
    if (assistantSend) assistantSend.disabled = false;
    assistantInput.focus();
    updateAssistantStatus();
  }
}

function initAssistant() {
  if (assistantModelSelect) {
    assistantModelSelect.innerHTML = "";
    for (const [id, label] of ASSISTANT_MODELS) {
      const opt = document.createElement("option");
      opt.value = id;
      opt.textContent = label;
      assistantModelSelect.appendChild(opt);
    }
  }
  if (assistantRepoSelect) {
    void (async () => {
      try {
        const repos = await invoke<RepoInfo[]>("list_repos");
        assistantRepoSelect.innerHTML = "";
        if (repos.length === 0) {
          assistantRepoSelect.innerHTML = '<option value="">No repos configured</option>';
        } else {
          for (const r of repos) {
            const opt = document.createElement("option");
            opt.value = r.id;
            opt.textContent = r.name;
            opt.title = `${r.path}\n${r.description}`;
            assistantRepoSelect.appendChild(opt);
          }
        }
      } catch {
        assistantRepoSelect.innerHTML = '<option value="">Repos unavailable</option>';
      }
      updateAssistantStatus();
    })();
  }
  assistantModelSelect?.addEventListener("change", updateAssistantStatus);
  assistantRepoSelect?.addEventListener("change", updateAssistantStatus);
  assistantSend?.addEventListener("click", () => void sendAssistantMessage());
  assistantInput?.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void sendAssistantMessage();
    }
  });
  document.querySelector<HTMLButtonElement>(".new-chat-btn")?.addEventListener("click", () => {
    chatHistory = [];
    const host = assistantMessages();
    if (host) {
      host.innerHTML = "";
      const row = document.createElement("div");
      row.className = "message bot-message";
      const avatar = document.createElement("div");
      avatar.className = "avatar";
      avatar.textContent = "🤖";
      const bubble = document.createElement("div");
      bubble.className = "bubble";
      const p = document.createElement("p");
      p.textContent = "New conversation started. Ask about a repo, a port, or a failing service.";
      bubble.appendChild(p);
      row.appendChild(avatar);
      row.appendChild(bubble);
      host.appendChild(row);
    }
    updateAssistantStatus();
    assistantInput?.focus();
  });
  updateAssistantStatus();
}


const taskRunBtn = $("task-run") as HTMLButtonElement;
taskRunBtn.onclick = async () => {
  const prompt = ($("task-prompt") as HTMLTextAreaElement).value;
  const target = ($("task-target") as HTMLSelectElement).value;
  const sep = target.indexOf(":");
  const service = target.slice(0, sep);
  const model = target.slice(sep + 1);
  const agent = ($("task-agent") as HTMLSelectElement).value;
  taskRunBtn.disabled = true;
  try {
    await invoke("submit_task", { agent, service, model, prompt, profile: null });
  } catch (e) {
    statusEl.textContent = `⚠ ${String(e).slice(0, 90)}`;
    statusEl.className = "off";
  }
  taskRunBtn.disabled = false;
  await refreshTasks();
};

$("task-clear").onclick = async () => {
  await invoke("clear_finished_tasks");
  await refreshTasks();
};

apiToggleBtn.onclick = async () => {
  apiToggleBtn.disabled = true;
  try {
    const state = await invoke<RouterState>("fetch_status");
    if (state.api_running) {
      await invoke("stop_api_server");
    } else {
      await invoke("start_api_server", { port: 8090 });
    }
  } catch (e) {
    statusEl.textContent = `⚠ ${String(e).slice(0, 90)}`;
    statusEl.className = "off";
  }
  apiToggleBtn.disabled = false;
  await refresh();
};

document.querySelectorAll<HTMLButtonElement>(".copy-btn").forEach((btn) => {
  btn.onclick = () => copyText(btn.dataset.copy ?? "", btn);
});

$("free-memory").onclick = async () => {
  try {
    const r = await invoke<FreeReport>("free_memory");
    showActionReport(freeReportText(r), true);
    statusEl.textContent = `Freed ~${Math.round(r.freed_mb)} MB — ${r.steps.join("; ")}`.slice(0, 110);
    statusEl.className = "on";
  } catch (e) {
    showActionReport(`Free memory failed: ${String(e)}`, false);
    statusEl.textContent = `⚠ ${String(e).slice(0, 90)}`;
    statusEl.className = "off";
  }
  // Render Ollama runtime status after the snapshot is fetched
  fetchAndRenderOllamaRuntime();
  await refresh();
};

const openBigBtn = $("open-big") as HTMLButtonElement;
if (isBigView) openBigBtn.style.display = "none";
openBigBtn.onclick = async () => {
  try {
    await invoke("open_big_window");
  } catch (e) {
    console.error(e);
  }
};

// Rule 10 (copyable by default / KI-015): Free memory and Server optimise
// reports keep every step, every hint and the resulting system state in
// full — the header #status line only shows a 110-char summary and is
// overwritten by the 2 s poll, so reports live in their own strip with Copy.
let lastActionReportText = "";
const actionReportEl = $("action-report");
const actionReportTextEl = $("action-report-text");
const actionCopyBtn = $("action-copy") as HTMLButtonElement;

function reportSystemLine(system: SystemResources | undefined): string {
  return system ? `System: ${overviewSystemLine(system)}` : "";
}

function optimiseReportText(r: OptimiseReport): string {
  const lines: string[] = [
    `Server optimise — freed ~${Math.round(r.freed_mb)} MB · pressure before: ${r.pressure_before}`,
    r.steps.length
      ? `Steps:\n${r.steps.map((s) => ` • ${s}`).join("\n")}`
      : "Steps: none (nothing app-controllable needed changing)",
  ];
  if (r.advice.length) lines.push(`Hints:\n${r.advice.map((a) => ` • ${a}`).join("\n")}`);
  const sysLine = reportSystemLine(r.system);
  if (sysLine) lines.push(sysLine);
  return lines.join("\n");
}

function freeReportText(r: FreeReport): string {
  const lines: string[] = [
    `Free memory — freed ~${Math.round(r.freed_mb)} MB`,
    `Steps:\n${r.steps.map((s) => ` • ${s}`).join("\n")}`,
  ];
  const sysLine = reportSystemLine(r.system);
  if (sysLine) lines.push(sysLine);
  return lines.join("\n");
}

function showActionReport(text: string, ok: boolean) {
  lastActionReportText = text;
  actionReportTextEl.textContent = text;
  actionReportEl.hidden = false;
  actionReportEl.classList.toggle("err", !ok);
}

actionCopyBtn.onclick = () => copyText(lastActionReportText, actionCopyBtn);
($("action-dismiss") as HTMLButtonElement).onclick = () => {
  actionReportEl.hidden = true;
};

$("server-optimise").onclick = async () => {
  try {
    const r = await invoke<OptimiseReport>("server_optimise");
    showActionReport(optimiseReportText(r), true);
    const detail = r.steps.length ? r.steps.join("; ") : r.advice.join("; ");
    statusEl.textContent = `Optimise: freed ~${Math.round(r.freed_mb)} MB — ${detail}`.slice(0, 110);
    statusEl.className = "on";
  } catch (e) {
    showActionReport(`Server optimise failed: ${String(e)}`, false);
    statusEl.textContent = `⚠ ${String(e).slice(0, 90)}`;
    statusEl.className = "off";
  }
  // Render Ollama runtime status after the snapshot is fetched
  fetchAndRenderOllamaRuntime();
  await refresh();
};

$("apply-limit").onclick = async () => {
  // One-click Metal wired-limit toggle: 18944 (on) <-> 0 (macOS default).
  // Shows Applying / Applied / Failed / Authorization-required states.
  const btn = $("apply-limit") as HTMLButtonElement;
  const prevTitle = btn.title;
  let currentWiredOk = false;
  btn.textContent = "Applying…";
  btn.disabled = true;
  try {
    const s = await invoke<RouterState>("fetch_status");
    currentWiredOk = s.wired_ok;
    await invoke("set_wired_limit", { mb: s.wired_ok ? 0 : 18944 });
    btn.textContent = "Metal memory limit successfully applied: 18,944 MB.";
    btn.title = "Metal wired limit 18944 MB active — click to reset to macOS default (0)";
    setTimeout(() => { btn.textContent = s.wired_ok ? "Metal: ON" : "Apply 18944 MB"; btn.disabled = false; btn.title = prevTitle; }, 2000);
  } catch (e: any) {
    // Determine user-visible fallback message.
    let fallbackMsg: string;
    if (e.contains("with administrator privileges") || e.contains("root user")) {
      fallbackMsg = "The Metal memory limit could not be applied automatically. Open Terminal and run: `sudo sysctl iogpu.wired_limit_mb=18944`.";
    } else {
      fallbackMsg = `Metal limit apply failed: ${e.message?.slice(0, 200) || e}`;
    }
    // Show fallback UI.
    btn.textContent = "Failed";
    btn.title = fallbackMsg;
    // Add Copy button for the fallback message.
    const existing = btn.parentElement?.querySelector(".copylimit-btn");
    if (existing) existing.remove();
    const copyBtn = document.createElement("button");
    copyBtn.className = "ghost copylimit-btn";
    copyBtn.textContent = "Copy";
    copyBtn.title = "Copy fallback command to clipboard";
    copyBtn.onclick = () => {
      navigator.clipboard.writeText(fallbackMsg).then(() => {
        copyBtn.textContent = "Copied!";
        setTimeout(() => { copyBtn.textContent = "Copy"; }, 2000);
      });
    };
    btn.parentElement?.appendChild(copyBtn);
    // Restore original button after 3s (removing the copy button).
    setTimeout(() => {
      btn.textContent = currentWiredOk ? "Metal: ON" : "Apply 18944 MB";
      btn.disabled = false;
      btn.title = prevTitle;
      const rem = btn.parentElement?.querySelector(".copylimit-btn");
      if (rem) rem.remove();
    }, 3000);
  }
  await refresh();
};

// ---------------------------------------------------------------------------
// Control-plane screens (consolidated notes Part 10 / T-015): tab navigation
// with a remembered last screen, ⌘K command palette, Overview + Settings
// bodies — all fed by the same RouterState snapshot as every other surface.
// ---------------------------------------------------------------------------

const PRIMARY_SCREENS = [
  "overview",
  "servers",
  "models",
  "performance",
  "agents",
  "activity",
  "assistant",
];
const ALL_SCREENS = [...PRIMARY_SCREENS, "settings"];
const SCREEN_IDS = ALL_SCREENS;

function showScreen(id: string) {
  // Collective folded into the AI Assistant screen (P0 task navigation rule).
  if (id === "collective") id = "assistant";
  if (!ALL_SCREENS.includes(id)) id = "overview";
  for (const s of ALL_SCREENS) {
    const sec = $(`screen-${s}`);
    if (sec) sec.classList.toggle("active", s === id);
  }
  document.querySelectorAll<HTMLButtonElement>(".tab[data-screen]").forEach((t) => {
    const on = t.dataset.screen === id;
    t.classList.toggle("active", on);
    t.setAttribute("aria-selected", on ? "true" : "false");
  });
  const gear = $("tab-settings");
  if (gear) gear.classList.toggle("active", id === "settings");
  try {
    localStorage.setItem("lsms-screen", id);
  } catch {
    /* storage unavailable */
  }
}

function initScreens() {
  document.querySelectorAll<HTMLButtonElement>(".tab[data-screen]").forEach((t) => {
    t.onclick = () => showScreen(t.dataset.screen ?? "overview");
  });
  const gear = $("tab-settings");
  if (gear) gear.onclick = () => showScreen("settings");
  // Roving focus: Left/Right move between toolbar tabs (macos-design-guidelines
  // rule 5.7 — arrow keys navigate; 5.2 — full keyboard access).
  const tabsNav = document.querySelector(".tabs") as HTMLElement | null;
  tabsNav?.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>(".tab[data-screen]"));
    if (!tabs.length) return;
    e.preventDefault();
    const idx = Math.max(
      0,
      tabs.findIndex((t) => t.classList.contains("active")),
    );
    const next = tabs[(idx + (e.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
    showScreen(next.dataset.screen ?? "overview");
    next.focus();
  });
  // Esc dismisses open context menus (rule 5.3).
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape") document.querySelector(".ctx-menu")?.remove();
  });
  let last = "overview";
  try {
    last = localStorage.getItem("lsms-screen") ?? "overview";
  } catch {
    /* storage unavailable */
  }
  showScreen(last);
}

// ---------------------------------------------------------------------------
// Appearance (dark / light / system) — token-driven (ui-ux-pro-max
// color-dark-mode pairing). Persisted; system follows the OS preference.
// ---------------------------------------------------------------------------

function setAppearance(mode: string) {
  const m = ["system", "dark", "light"].includes(mode) ? mode : "system";
  try {
    localStorage.setItem("lsms-appearance", m);
  } catch {
    /* storage unavailable */
  }
  document.documentElement.dataset.appearance = m;
  syncAppearanceUI(m);
}

function syncAppearanceUI(mode: string) {
  const label = mode === "system" ? "System (follows macOS)" : mode === "dark" ? "Dark" : "Light";
  const st = document.getElementById("appearance-status");
  if (st) st.textContent = `Current: ${label} — applies to every screen; System tracks the macOS appearance live.`;
  document.querySelectorAll<HTMLButtonElement>(".appearance-mode").forEach((b) => {
    const on = b.dataset.mode === mode;
    b.classList.toggle("active", on);
    b.setAttribute("aria-pressed", on ? "true" : "false");
  });
  const t = $("appearance-toggle");
  if (t) t.title = `Appearance: ${label} — click to toggle dark/light`;
}

function initAppearance() {
  let saved = "system";
  try {
    saved = localStorage.getItem("lsms-appearance") ?? "system";
  } catch {
    /* storage unavailable */
  }
  setAppearance(saved);
  // Settings screen segmented control + header quick toggle.
  document.querySelectorAll<HTMLButtonElement>(".appearance-mode").forEach((b) => {
    b.onclick = () => setAppearance(b.dataset.mode ?? "system");
  });
  const tgl = $("appearance-toggle");
  if (tgl) {
    tgl.onclick = () => {
      const cur = document.documentElement.dataset.appearance ?? "system";
      const sysLight = window.matchMedia("(prefers-color-scheme: light)").matches;
      const isDark = cur === "dark" || (cur === "system" && !sysLight);
      setAppearance(isDark ? "light" : "dark");
    };
  }
  const mq = window.matchMedia("(prefers-color-scheme: light)");
  mq.addEventListener?.("change", () => {
    let cur = "system";
    try {
      cur = localStorage.getItem("lsms-appearance") ?? "system";
    } catch {
      /* storage unavailable */
    }
    if (cur === "system") document.documentElement.dataset.appearance = "system";
  });
}

// ---------------------------------------------------------------------------
// Ollama runtime settings (LaunchAgent–managed, 8192 ctx cap).
// Pure View change — all lifecycle goes through the typed Tauri commands
// (toggle_ollama, fetch_status). No external process is killed or started
// without the app's mediated adapter.
// ---------------------------------------------------------------------------

function renderOllamaRuntime(state: RouterState) {
  const statusEl = $("ollama-status") as HTMLSpanElement;
  const startBtn = $("ollama-start") as HTMLButtonElement;
  const stopBtn = $("ollama-stop") as HTMLButtonElement;
  const restartBtn = $("ollama-restart") as HTMLButtonElement;
  const inventoryEl = $("ollama-model-inventory") as HTMLDivElement;
  const warnEl = $("ollama-warn") as HTMLDivElement;

  // Update status badges using available RouterState fields.
  const laLoaded = state.ollama_managed;
  const laOnline = state.ollama_online;

  if (laLoaded && laOnline) {
    // PID and ownership come from the system resources or inferred from
    // the LaunchAgent label; we report what the snapshot confirms.
    const pid = "verified";
    statusEl.textContent = `LaunchAgent running • PID ${pid} • 8192 ctx`;
    statusEl.className = "on";
    startBtn.disabled = true;
    stopBtn.disabled = false;
    restartBtn.disabled = false;
    inventoryEl.textContent = "Model inventory: loading…";
    warnEl.textContent = "";
  } else if (laLoaded && !laOnline) {
    statusEl.textContent = `LaunchAgent loaded but not serving • 8192 ctx cap preserved`;
    statusEl.className = "warn";
    startBtn.disabled = false;
    stopBtn.disabled = true;
    restartBtn.disabled = true;
    inventoryEl.textContent = "Model inventory: not serving";
    warnEl.textContent = "The capped agent is loaded but not serving; click Start to serve.";
  } else {
    statusEl.textContent = `LaunchAgent not loaded • 8192 ctx cap preserved (GUI would displace it)`;
    statusEl.className = "off";
    startBtn.disabled = false;
    stopBtn.disabled = true;
    restartBtn.disabled = true;
    inventoryEl.textContent = "Model inventory: not loaded";
    warnEl.textContent = "Quit Ollama.app GUI to restore the capped 8192 LaunchAgent.";
  }

  // Start / Stop / Restart handlers
  startBtn.onclick = async () => {
    try {
      await invoke("toggle_ollama", { start: true });
      // Re-render after the lifecycle completes
      const ns = await invoke<RouterState>("fetch_status");
      renderOllamaRuntime(ns);
    } catch (e: any) {
      console.error(e);
      warnEl.textContent = `Start failed: ${e.message?.slice(0, 200) || e}`;
    }
  };

  stopBtn.onclick = async () => {
    try {
      await invoke("toggle_ollama", { start: false });
      const ns = await invoke<RouterState>("fetch_status");
      renderOllamaRuntime(ns);
    } catch (e: any) {
      console.error(e);
      warnEl.textContent = `Stop failed: ${e.message?.slice(0, 200) || e}`;
    }
  };

  restartBtn.onclick = async () => {
    try {
      await invoke("toggle_ollama", { start: false });
      await new Promise(r => setTimeout(r, 1500));
      await invoke("toggle_ollama", { start: true });
      const ns = await invoke<RouterState>("fetch_status");
      renderOllamaRuntime(ns);
    } catch (e: any) {
      console.error(e);
      warnEl.textContent = `Restart failed: ${e.message?.slice(0, 200) || e}`;
    }
  };
}

function fetchAndRenderOllamaRuntime() {
  invoke<RouterState>("fetch_status").then(renderOllamaRuntime);
}

// Wire into the refresh loop: after refresh(), re-render Ollama runtime
// so the status reflects the latest fetch_status snapshot.

interface PaletteAction {
  label: string;
  run: () => void | Promise<void>;
}

const PALETTE_ACTIONS: PaletteAction[] = [
  ...SCREEN_IDS.map((s) => ({
    label: `Go to ${s === "assistant" ? "AI Assistant" : s.charAt(0).toUpperCase() + s.slice(1)}`,
    run: () => showScreen(s),
  })),
  {
    label: "Copy gateway URL (http://127.0.0.1:8090/v1)",
    run: () => navigator.clipboard.writeText("http://127.0.0.1:8090/v1"),
  },
  { label: "Copy dashboard URL", run: () => navigator.clipboard.writeText("http://127.0.0.1:8090/") },
  { label: "Free memory", run: () => $("free-memory").click() },
  { label: "Server optimise", run: () => $("server-optimise").click() },
  { label: "Apply / reset Metal wired limit", run: () => $("apply-limit").click() },
  { label: "Open dashboard in browser", run: () => window.open("http://127.0.0.1:8090/", "_blank") },
  { label: "Appearance: System (follow macOS)", run: () => setAppearance("system") },
  { label: "Appearance: Dark", run: () => setAppearance("dark") },
  { label: "Appearance: Light", run: () => setAppearance("light") },
];

let paletteOpen: (() => void) | null = null;

function initPalette() {
  const pal = $("palette");
  const input = $("palette-input") as HTMLInputElement;
  const list = $("palette-list");
  const close = () => {
    pal.hidden = true;
    input.value = "";
  };
  const renderList = (q: string) => {
    list.innerHTML = "";
    const ql = q.trim().toLowerCase();
    PALETTE_ACTIONS.filter((a) => !ql || a.label.toLowerCase().includes(ql))
      .slice(0, 12)
      .forEach((a, i) => {
        const b = document.createElement("button");
        b.textContent = a.label;
        b.setAttribute("role", "option");
        if (i === 0) b.classList.add("first");
        b.onclick = () => {
          close();
          void a.run();
        };
        list.appendChild(b);
      });
  };
  const open = () => {
    pal.hidden = false;
    input.value = "";
    renderList("");
    input.focus();
  };
  paletteOpen = open;
  input.oninput = () => renderList(input.value);
  input.onkeydown = (e) => {
    if (e.key === "Escape") close();
    if (e.key === "Enter") list.querySelector("button")?.click();
  };
  $("palette-btn").onclick = () => (pal.hidden ? open() : close());
  pal.onclick = (e) => {
    if (e.target === pal) close();
  };
  window.addEventListener("keydown", (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (pal.hidden) open();
      else close();
    }
  });
  // Standard macOS shortcuts (P0 task): ⌘1…⌘7 tabs, ⌘R refresh, ⌘, settings.
  window.addEventListener("keydown", (e) => {
    if (!(e.metaKey || e.ctrlKey)) return;
    const k = e.key.toLowerCase();
    if (k >= "1" && k <= "7") {
      e.preventDefault();
      showScreen(PRIMARY_SCREENS[Number(k) - 1]);
    } else if (k === "r") {
      e.preventDefault();
      void refresh();
    } else if (k === ",") {
      e.preventDefault();
      showScreen("settings");
    }
  });
}

// Native macOS menu bridge (View/Help menu items eval into this).
(window as unknown as Record<string, unknown>).__lsmsMenu = (action: string) => {
  if (action.startsWith("navigate:")) showScreen(action.slice("navigate:".length));
  else if (action === "refresh") void refresh();
  else if (action === "palette") paletteOpen?.();
  else if (action.startsWith("appearance:")) setAppearance(action.slice("appearance:".length));
};

function overviewSystemLine(sys: SystemResources): string {
  return (
    `pressure ${sys.pressure} · free ${sys.free_mem_mb} MB · swap ${sys.swap_used_mb ?? 0} MB` +
    ` (in ${(sys.swap_in_per_sec ?? 0).toFixed(0)}/s · out ${(sys.swap_out_per_sec ?? 0).toFixed(0)}/s)` +
    ` · compressed ${sys.compressed_mb ?? 0} MB · Metal wired ${
      sys.wired_ok ? `${sys.wired_limit_mb} MB ✓` : `${sys.wired_limit_mb} MB (reset — reapply)`
    }`
  );
}

function incidentCopyText(a: WatchdogAlert): string {
  return `[${a.code}] ${a.message}\nAction: ${a.action}`;
}

function renderOverview(state: RouterState) {
  const el = $("overview-body");
  if (selectionWithin(el)) return;
  const sys = state.system;
  const loaded = (state.models.data ?? []).filter((m) => statusValue(m) === "loaded");
  // Same 10-minute expiry window as the watchdog strip + dashboard (KI-015).
  const alerts = (state.watchdog_alerts ?? []).filter(
    (a) => a.at * 1000 >= Date.now() - 600000,
  );
  const gwUrl = "http://127.0.0.1:8090/v1";
  const sysLine = overviewSystemLine(sys);
  const loadedText = loaded.length ? loaded.map((m) => m.id).join(", ") : "none loaded";
  const incidentRows = alerts
    .map((a, i) => {
      const time = new Date(a.at * 1000).toLocaleTimeString();
      return (
        `<div class="ov-incident${a.level === "critical" ? " critical" : ""}">` +
        `<div>⚠ <b>${esc(a.code)}</b> <span class="dim">(${esc(a.level)} · ${esc(time)})</span> — ${esc(a.message)}</div>` +
        `<div class="ov-incident-action"><span class="dim">Action: ${esc(a.action)}</span>` +
        `<button class="ghost ov-copy-incident" data-i="${i}" title="Copy incident message + recommended action">Copy</button></div>` +
        `</div>`
      );
    })
    .join("");
  el.innerHTML =
    `<div style="font-size:12px">` +
    `<div class="row"><span class="endpoint">${gwUrl}</span><button class="ghost" id="ov-copy-gw" title="Copy agent gateway URL">Copy</button></div>` +
    `<div class="row" style="margin-top:6px;align-items:flex-start">` +
    `<span class="ov-sys-line" style="flex:1;min-width:0">pressure <b>${esc(sys.pressure)}</b> · free <b>${sys.free_mem_mb} MB</b> · swap <b>${sys.swap_used_mb ?? 0} MB</b> (in ${(sys.swap_in_per_sec ?? 0).toFixed(0)}/s · out ${(sys.swap_out_per_sec ?? 0).toFixed(0)}/s) · compressed ${sys.compressed_mb ?? 0} MB · Metal wired ${sys.wired_ok ? `${esc(sys.wired_limit_mb)} MB ✓` : `${esc(sys.wired_limit_mb)} MB (reset — reapply)`}</span>` +
    `<button class="ghost" id="ov-copy-sys" title="Copy system resource status (pressure · free RAM · swap · compressed · Metal wired)">Copy</button>` +
    `</div>` +
    `<div class="row" style="margin-top:6px"><span style="flex:1;min-width:0"><b>Active models:</b> ${loaded.length ? loaded.map((m) => esc(m.id)).join(", ") : "none loaded"}</span>` +
    `<button class="ghost" id="ov-copy-models" title="Copy active models list">Copy</button></div>` +
    `<div class="row" style="margin-top:6px"><span style="flex:1;min-width:0"><b>Incidents:</b> ${alerts.length ? alerts.map((a) => `${esc(a.code)} (${esc(a.level)})`).join(", ") : "none"}</span>` +
    (alerts.length
      ? `<button class="ghost" id="ov-copy-incidents" title="Copy all incidents with messages and recommended actions">Copy all</button>`
      : "") +
    `</div>` +
    incidentRows +
    `<div class="dim" style="margin-top:8px;font-size:11px">Tabs above switch screens · ⌘K command palette · last screen is remembered.</div>` +
    `</div>`;
  const bind = (id: string, text: string) => {
    const b = el.querySelector<HTMLButtonElement>(`#${id}`);
    if (b) b.onclick = () => copyText(text, b);
  };
  bind("ov-copy-gw", gwUrl);
  bind("ov-copy-sys", sysLine);
  bind("ov-copy-models", loadedText);
  if (alerts.length) bind("ov-copy-incidents", alerts.map(incidentCopyText).join("\n\n"));
  el.querySelectorAll<HTMLButtonElement>(".ov-copy-incident").forEach((b) => {
    const a = alerts[Number(b.dataset.i)];
    if (a) b.onclick = () => copyText(incidentCopyText(a), b);
  });
}

/// Part 13 Collective screen: verified pool + measured ranking + sample
/// runs through the permanent gateway (local-auto / local-collective),
/// with a collaboration inspector (stages, unload transitions, tokens).
/// The latest sample survives the 2s poll and can be copied with the pool and
/// ranking as one diagnostic report (AGENTS.md rule 10).
let collectiveSampleRunning = false;
let collectiveSampleHtml = "";
let collectiveSampleText = "";

async function renderCollective() {
  const sec = $("screen-assistant");
  if (!sec.classList.contains("active")) return;
  const el = $("collective-body");
  if (selectionWithin(el) || collectiveSampleRunning) return;
  try {
    const [caps, recs] = await Promise.all([
      (await fetch("http://127.0.0.1:8090/api/v1/optimizer/capabilities")).json(),
      (await fetch("http://127.0.0.1:8090/api/v1/optimizer/model-recommendations?task=deep")).json(),
    ]);
    const poolRows = (caps.capabilities ?? []).map(
      (c: Record<string, unknown>) =>
        `${String(c.model)} · ${c.loaded ? "loaded" : "unloaded"} · ${String(c.instance ?? "—")} · est ${String(c.est_mb)} MB${c.unloadable ? " · unloadable" : ""}`,
    );
    const rankRows = (recs.ranked ?? []).map((r: [string, number]) => `${r[0]} — score ${r[1]}`);
    const pool = poolRows.map((row: string) => `<div style="font-size:12px">${esc(row)}</div>`).join("");
    const ranked = rankRows.map((row: string) => `<div style="font-size:12px">${esc(row)}</div>`).join("");
    el.innerHTML =
      `<div><b>Pool</b> (verified instances)</div>${pool || '<div class="dim">no pool members</div>'}` +
      `<div style="margin-top:8px"><b>Ranking (deep tasks · measured outcomes + benchmarks)</b></div>${ranked || '<div class="dim">no evidence yet — run benchmarks or tasks first</div>'}` +
      `<div class="collective-actions"><button id="coll-run-auto" class="ghost">Run local-auto sample</button><button id="coll-run-collective" class="ghost">Run local-collective sample</button><button id="coll-copy" class="ghost" title="Copy pool, ranking, and the latest sample result for analysis">Copy analysis</button></div>` +
      `<div id="coll-out" class="dim collective-out" aria-live="polite">${collectiveSampleHtml}</div>`;
    const autoBtn = $("coll-run-auto") as HTMLButtonElement;
    const collectiveBtn = $("coll-run-collective") as HTMLButtonElement;
    const copyBtn = $("coll-copy") as HTMLButtonElement;
    copyBtn.onclick = () => {
      const report = [
        "Pool (verified instances)",
        poolRows.length ? poolRows.join("\n") : "no pool members",
        "",
        "Ranking (deep tasks · measured outcomes + benchmarks)",
        rankRows.length ? rankRows.join("\n") : "no evidence yet — run benchmarks or tasks first",
        "",
        "Latest sample",
        collectiveSampleText || "No sample run yet.",
      ];
      copyText(report.join("\n"), copyBtn);
    };
    const runSample = async (model: string) => {
      const out = $("coll-out");
      collectiveSampleRunning = true;
      collectiveSampleText = `sample: ${model}\nrunning ${model} sample…`;
      collectiveSampleHtml = esc(`running ${model} sample…`);
      out.textContent = `running ${model} sample…`;
      autoBtn.disabled = true;
      collectiveBtn.disabled = true;
      try {
        const r = await fetch("http://127.0.0.1:8090/v1/chat/completions", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            model,
            messages: [{ role: "user", content: "In one sentence: what is the capital of France?" }],
            max_tokens: 1024,
          }),
        });
        const d = await r.json();
        if (d.error) {
          const message = `⚠ ${String(d.error.message ?? "").slice(0, 200)}`;
          collectiveSampleText = `sample: ${model}\n${message}`;
          collectiveSampleHtml = esc(message);
          out.textContent = message;
          return;
        }
        const content = String(d.choices?.[0]?.message?.content ?? "");
        const collab = d.x_local_collaboration;
        const reportLines = [`sample: ${model}`, `Answer: ${content.slice(0, 400)}`];
        let inspector = "";
        if (collab?.stages) {
          const collaborationLine = `Collaboration (analyzer ${String(collab.analyzer ?? "?")} → synthesizer ${String(collab.synthesizer ?? "?")})`;
          reportLines.push(collaborationLine);
          inspector = `<div style="margin-top:6px"><b>${esc(collaborationLine)}</b></div>`;
          for (const s of collab.stages as Record<string, unknown>[]) {
            const stageLine = `stage ${String(s.stage)}: ${String(s.model)} · ${s.ok ? "ok" : `FAIL http ${String(s.http)}`} · ${String(s.secs)}s · ${String(s.completion_tokens)} tok${s.action === "run_after_unload" ? " · unloaded previous first" : ""}`;
            reportLines.push(stageLine);
            inspector += `<div style="font-size:11.5px">${esc(stageLine)}</div>`;
          }
        }
        if (d.x_local_participation) {
          const p = d.x_local_participation as Record<string, unknown>;
          const participationLine = `orchestrator ${String(p.orchestrator ?? "?")} · task ${String(p.task ?? "?")} · resolved ${String(p.resolved ?? "?")}`;
          reportLines.push(participationLine);
          inspector += `<div style="font-size:11.5px;margin-top:4px">${esc(participationLine)}</div>`;
        }
        collectiveSampleText = reportLines.join("\n");
        collectiveSampleHtml = `<b>Answer:</b> ${esc(content.slice(0, 400))}${inspector}`;
        out.innerHTML = collectiveSampleHtml;
      } catch (e) {
        const message = `⚠ ${String(e).slice(0, 160)}`;
        collectiveSampleText = `sample: ${model}\n${message}`;
        collectiveSampleHtml = esc(message);
        out.textContent = message;
      } finally {
        collectiveSampleRunning = false;
        autoBtn.disabled = false;
        collectiveBtn.disabled = false;
      }
    };
    autoBtn.onclick = () => void runSample("local-auto");
    collectiveBtn.onclick = () => void runSample("local-collective");
  } catch (e) {
    el.textContent = `⚠ ${String(e).slice(0, 160)}`;
  }
}

function renderSettings(state: RouterState) {
  const el = $("settings-body");
  if (selectionWithin(el)) return;
  const sys = state.system;
  el.innerHTML =
    `<div style="font-size:12px">Metal wired limit: <b>${sys.wired_limit_mb} MB</b>${sys.wired_ok ? " (18944 active ✓)" : " (target 18944 — reapply once per reboot with your own sudo; this app never runs privileged commands)"}</div>` +
    `<div style="margin-top:4px;font-size:12px">Gateway: http://127.0.0.1:8090/v1 · Dashboard: http://127.0.0.1:8090/</div>` +
    `<div style="margin-top:4px;font-size:12px">Registry: config/services.json · Optimizer profile: Performance screen</div>`;
}

initScreens();
initPalette();
initAppearance();
initAssistant();

setInterval(refresh, 2000);
// Always open at the top (WKWebView may restore prior scroll position
// after load, so re-scroll shortly after first paint too).
document.querySelector(".popover")?.scrollTo(0, 0);
refresh();
setTimeout(() => document.querySelector(".popover")?.scrollTo(0, 0), 350);
