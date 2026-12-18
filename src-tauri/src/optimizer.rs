//! Performance Optimizer — pure rules for LSMS-PERF-001 Phase B
//! (PERF-02 profile engine, PERF-03 admission guard, PERF-04 residency).
//!
//! MVC boundary (spec §11): every policy/decision function here is pure and
//! unit-tested; all IO, state mutation and provider calls live in the
//! Controller (`lib.rs`). This module never signals processes, never
//! rewrites configuration, and never gates anything by itself — it only
//! produces decisions the Controller enforces through the EXISTING
//! lifecycle/memory machinery (no second controller, spec §15).

use serde::Serialize;

use crate::model::{can_afford_model, model_budget_mb, pressure_level, SystemResources};

// ---------------------------------------------------------------------------
// PERF-02 — Profiles (spec §2). Values are initial policy, validated by
// measurement later; profile selection NEVER changes running services.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OptimizerProfile {
    pub(crate) id: &'static str,
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    /// Heavy models resident simultaneously (single-heavy-model policy: 1).
    pub(crate) heavy_models_max_loaded: u32,
    /// Heavy generations in flight (1 until measured otherwise).
    pub(crate) heavy_inference_concurrency: u32,
    /// Warn/plan when available RAM drops below this (hysteresis applies).
    pub(crate) memory_headroom_mb: u64,
    /// Idle managed models become eviction candidates after this.
    pub(crate) idle_eviction_seconds: u64,
    pub(crate) autoload_on_demand: bool,
    pub(crate) preload: bool,
    /// Safety invariant: the optimizer never auto-stops external services.
    pub(crate) auto_stop_external: bool,
    pub(crate) ollama_max_loaded_models: u32,
    pub(crate) ollama_num_parallel: u32,
    pub(crate) ollama_keep_alive: &'static str,
    pub(crate) ollama_max_queue: u32,
    pub(crate) gateway_queue: u32,
}

pub(crate) const PROFILES: &[OptimizerProfile] = &[
    OptimizerProfile {
        id: "balanced",
        name: "Balanced",
        description: "One heavy model, moderate context, conservative background usage (spec §2 default).",
        heavy_models_max_loaded: 1,
        heavy_inference_concurrency: 1,
        memory_headroom_mb: 4096,
        idle_eviction_seconds: 300,
        autoload_on_demand: true,
        preload: false,
        auto_stop_external: false,
        ollama_max_loaded_models: 1,
        ollama_num_parallel: 1,
        ollama_keep_alive: "5m",
        ollama_max_queue: 16,
        gateway_queue: 8,
    },
    OptimizerProfile {
        id: "performance",
        name: "Performance",
        description: "Faster idle retention and slightly lower headroom warning threshold; memory safety unchanged.",
        heavy_models_max_loaded: 1,
        heavy_inference_concurrency: 1,
        memory_headroom_mb: 3072,
        idle_eviction_seconds: 600,
        autoload_on_demand: true,
        preload: false,
        auto_stop_external: false,
        ollama_max_loaded_models: 1,
        ollama_num_parallel: 1,
        ollama_keep_alive: "10m",
        ollama_max_queue: 16,
        gateway_queue: 8,
    },
    OptimizerProfile {
        id: "memory_saver",
        name: "Memory Saver",
        description: "Aggressive idle unloading and a larger headroom target for laptop-on-battery style work.",
        heavy_models_max_loaded: 1,
        heavy_inference_concurrency: 1,
        memory_headroom_mb: 6144,
        idle_eviction_seconds: 120,
        autoload_on_demand: true,
        preload: false,
        auto_stop_external: false,
        ollama_max_loaded_models: 1,
        ollama_num_parallel: 1,
        ollama_keep_alive: "2m",
        ollama_max_queue: 8,
        gateway_queue: 4,
    },
    OptimizerProfile {
        id: "collective",
        name: "Collective AI",
        description: "Sequential multi-model collaboration staging; still one heavy model resident at a time (24 GB).",
        heavy_models_max_loaded: 1,
        heavy_inference_concurrency: 1,
        memory_headroom_mb: 4096,
        idle_eviction_seconds: 180,
        autoload_on_demand: true,
        preload: false,
        auto_stop_external: false,
        ollama_max_loaded_models: 1,
        ollama_num_parallel: 1,
        ollama_keep_alive: "5m",
        ollama_max_queue: 16,
        gateway_queue: 8,
    },
];

pub(crate) fn default_profile_id() -> &'static str {
    "balanced"
}

pub(crate) fn profile_for(id: &str) -> Option<&'static OptimizerProfile> {
    PROFILES.iter().find(|p| p.id == id)
}

pub(crate) fn validate_profile_id(id: &str) -> Result<&'static str, String> {
    profile_for(id)
        .map(|p| p.id)
        .ok_or_else(|| {
            format!(
                "unknown profile '{id}' (available: {})",
                PROFILES.iter().map(|p| p.id).collect::<Vec<_>>().join(", ")
            )
        })
}

// ---------------------------------------------------------------------------
// PERF-03 — Memory admission (spec §2.2). Extends the existing guard; it
// never weakens the current refuse-at-high/critical semantics. Hysteresis:
// warnings require the sub-headroom state to persist >=15s; recovery is
// confirmed after 30s above the threshold (the Controller tracks the
// clocks; this function is deterministic given them).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AdmissionDecision {
    /// allow | warn | deny
    pub(crate) action: &'static str,
    pub(crate) reason: String,
}

pub(crate) const ADMISSION_WARN_PERSIST_SECS: u64 = 15;
pub(crate) const ADMISSION_RECOVERY_SECS: u64 = 30;
/// Estimated-footprint threshold above which a load counts as "heavy"
/// (matches the inference scheduler's heavy gate and the watchdog's
/// parallel-heavy band).
pub(crate) const HEAVY_EST_MB: u64 = 6000;

#[allow(clippy::too_many_arguments)]
pub(crate) fn admission_decision(
    system: &SystemResources,
    profile: &OptimizerProfile,
    est_mb: u64,
    credit_mb: u64,
    // Seconds the available-RAM state has been below the profile headroom
    // (None = above the threshold right now).
    below_for_secs: Option<u64>,
    // Seconds since available RAM recovered above the threshold (None =
    // not in a recovery window). Used for the 30s recovery confirmation.
    recovered_for_secs: Option<u64>,
) -> AdmissionDecision {
    let pressure = pressure_level(system.free_mem_mb);
    // 1. Critical pressure: block immediately (spec §2.2).
    if pressure == "critical" {
        return AdmissionDecision {
            action: "deny",
            reason: format!(
                "critical memory pressure (available {} MB) — new heavy workloads blocked; free memory or stop a resident model first",
                system.free_mem_mb
            ),
        };
    }
    // 2. High pressure: refuse NEW HEAVY loads (spec §2.2 — the table blocks
    //    heavy workloads, not small ones); lightweight loads fall through to
    //    affordability + hysteresis (warn-and-proceed). Critical keeps the
    //    stricter refuse-everything semantics (system is near-exhausted).
    if pressure == "high" && est_mb >= HEAVY_EST_MB {
        return AdmissionDecision {
            action: "deny",
            reason: format!(
                "high memory pressure (available {} MB < 2048 MB) — refusing new heavy load '{}'",
                system.free_mem_mb, est_mb
            ),
        };
    }
    // 3. Apple Silicon budget ceiling (D-039): incremental footprint must
    // fit the wired-limit budget regardless of the free-RAM reading.
    let wired_parsed: u64 = system.wired_limit_mb.trim().parse().unwrap_or(0);
    let budget = model_budget_mb(system.total_mem_mb, wired_parsed);
    let incremental = est_mb.saturating_sub(credit_mb);
    if budget > 0 && incremental > budget {
        return AdmissionDecision {
            action: "deny",
            reason: format!(
                "incremental {} MB for the load exceeds the Apple Silicon model budget {} MB (wired {} / total {} MB, minus 2 GB headroom) — single-heavy-model policy: stop/unload the resident model first",
                incremental, budget, system.wired_limit_mb, system.total_mem_mb
            ),
        };
    }
    // 4. Cannot afford even with resident credit: elevated pressure warns
    //    and proceeds (existing guard behavior); high/critical already denied.
    if !can_afford_model(system.free_mem_mb, est_mb, credit_mb) {
        return AdmissionDecision {
            action: "warn",
            reason: format!(
                "available {} MB (+ credit {} MB) < estimated {} MB (pressure {}) — proceeding with warning; watchdog will alert if swap thrashes",
                system.free_mem_mb, credit_mb, est_mb, system.pressure
            ),
        };
    }
    // 5. Headroom hysteresis (spec §2.2): warn only after the sub-headroom
    //    state persists >=15s; transient dips are ignored.
    match below_for_secs {
        Some(secs) if secs >= ADMISSION_WARN_PERSIST_SECS => AdmissionDecision {
            action: "warn",
            reason: format!(
                "available {} MB below profile headroom {} MB for {}s — no unnecessary preloading; heavy loads still allowed at {} pressure",
                system.free_mem_mb, profile.memory_headroom_mb, secs, system.pressure
            ),
        },
        Some(secs) => AdmissionDecision {
            action: "allow",
            reason: format!(
                "available {} MB dipped below headroom {} MB for {}s (< {}s hysteresis) — transient, no action",
                system.free_mem_mb, profile.memory_headroom_mb, secs, ADMISSION_WARN_PERSIST_SECS
            ),
        },
        None => {
            if let Some(rec) = recovered_for_secs {
                if rec < ADMISSION_RECOVERY_SECS {
                    return AdmissionDecision {
                        action: "allow",
                        reason: format!(
                            "memory recovered above headroom {} MB — recovery confirmation pending ({}s/{}s)",
                            profile.memory_headroom_mb, rec, ADMISSION_RECOVERY_SECS
                        ),
                    };
                }
            }
            AdmissionDecision {
                action: "allow",
                reason: format!(
                    "available {} MB >= headroom {} MB, pressure {}",
                    system.free_mem_mb, profile.memory_headroom_mb, system.pressure
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PERF-04 — Residency (spec §5). Provider-verified model state only;
// never "loaded" from process existence. Eviction is policy-gated,
// pin-protected, and standalone-loaded models are NEVER auto-evicted
// (they load at startup; stopping the service is an explicit user act).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResidencyEntry {
    pub(crate) model_id: String,
    pub(crate) instance_id: String,
    /// unloaded | loading | ready | active | idle | evicting | failed
    pub(crate) state: String,
    pub(crate) last_inference_at: Option<u64>,
    pub(crate) pinned: bool,
    pub(crate) est_mb: u64,
    /// Whether the optimizer may auto-evict this model (router unload /
    /// ollama keep_alive 0). Standalone servers: false.
    pub(crate) evictable: bool,
}

/// Pure eviction rule. Candidates must be: idle (no inference within the
/// profile's idle window), unpinned, evictable, and eviction only runs at
/// all when pressure is bad OR more heavy models are resident than the
/// profile allows. Fresh inferences (within 30s) are never evicted — the
/// Controller re-checks this at execution time too.
pub(crate) fn eviction_candidates(
    entries: &[ResidencyEntry],
    now: u64,
    profile: &OptimizerProfile,
    pressure_bad: bool,
    heavy_resident: usize,
) -> Vec<String> {
    if !pressure_bad && heavy_resident <= profile.heavy_models_max_loaded as usize {
        return Vec::new();
    }
    let idle_cutoff = profile.idle_eviction_seconds;
    let mut out = Vec::new();
    for e in entries {
        if !e.evictable || e.pinned {
            continue;
        }
        if !matches!(e.state.as_str(), "ready" | "idle" | "active") {
            continue;
        }
        match e.last_inference_at {
            // Never-used models are evictable only under real pressure.
            None => {
                if pressure_bad {
                    out.push(e.model_id.clone());
                }
            }
            Some(last) => {
                let idle_for = now.saturating_sub(last);
                if idle_for >= idle_cutoff && now.saturating_sub(last) >= 30 {
                    out.push(e.model_id.clone());
                }
            }
        }
    }
    out
}

/// The optimizer view carried inside every RuntimeSnapshot (D-035):
/// one consistent profile/admission/residency picture for all surfaces.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct OptimizerView {
    pub(crate) profile: OptimizerProfile,
    pub(crate) admission: AdmissionDecision,
    pub(crate) residency: Vec<ResidencyEntry>,
}

/// Derive the residency state for one logical model from provider-reported
/// facts (pure): loaded-on-instance + inference recency -> ready/active/idle.
pub(crate) fn residency_state_for(
    provider_loaded: bool,
    last_inference_at: Option<u64>,
    now: u64,
    profile: &OptimizerProfile,
) -> &'static str {
    if !provider_loaded {
        return "unloaded";
    }
    match last_inference_at {
        Some(last) if now.saturating_sub(last) < profile.idle_eviction_seconds => "active",
        Some(_) => "idle",
        None => "ready",
    }
}

// ---------------------------------------------------------------------------
// PERF-05 — Safe provider configuration plans (spec §6, §8.4, §10).
// Plans are discovered (never assumed), previewable, approval-gated,
// revision-checked and rollback-snapshotted. This module produces plan
// DATA; the Controller performs IO (plist backup/rewrite, controlled
// LaunchAgent restart, verification).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PlanChange {
    pub(crate) target: String,
    pub(crate) setting: String,
    pub(crate) current: String,
    pub(crate) proposed: String,
    pub(crate) requires_restart: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct OptimizerPlan {
    pub(crate) id: String,
    pub(crate) created_at: u64,
    pub(crate) expires_at: u64,
    pub(crate) profile_id: String,
    pub(crate) scope: Vec<String>,
    pub(crate) changes: Vec<PlanChange>,
    pub(crate) risks: Vec<String>,
    /// Revision of the config content the preview was made against; apply
    /// is rejected (409) if the config changed since (stale-plan rule).
    pub(crate) revision: String,
    /// preview | applied | cancelled | rolled_back | expired | stale
    pub(crate) status: String,
    pub(crate) backup_path: String,
    pub(crate) backup_hash: String,
    pub(crate) applied_at: Option<u64>,
    /// Hash of the config content AFTER apply (rollback conflict guard).
    pub(crate) applied_hash: String,
    pub(crate) verify: String,
}

/// Previews live 10 minutes (unexpired-preview rule, spec §8.4).
pub(crate) fn plan_expiry(created_at: u64) -> u64 {
    created_at + 600
}

/// Ollama LaunchAgent env proposal from a profile (spec §6.1). Context
/// length is included so an existing 8192 yields NO change row; the four
/// concurrency/residency keys follow the profile. Only differing keys
/// become changes — apply never rewrites what already matches.
pub(crate) fn propose_ollama_env(
    current: &std::collections::BTreeMap<String, String>,
    profile: &OptimizerProfile,
) -> Vec<PlanChange> {
    let wanted = [
        ("OLLAMA_CONTEXT_LENGTH", "8192".to_string()),
        ("OLLAMA_MAX_LOADED_MODELS", profile.ollama_max_loaded_models.to_string()),
        ("OLLAMA_NUM_PARALLEL", profile.ollama_num_parallel.to_string()),
        ("OLLAMA_MAX_QUEUE", profile.ollama_max_queue.to_string()),
        ("OLLAMA_KEEP_ALIVE", profile.ollama_keep_alive.to_string()),
    ];
    wanted
        .into_iter()
        .filter_map(|(k, v)| {
            let cur = current.get(k).cloned().unwrap_or_else(|| "(unset)".to_string());
            if cur == v {
                None
            } else {
                Some(PlanChange {
                    target: "ollama-launchagent".to_string(),
                    setting: k.to_string(),
                    current: cur,
                    proposed: v,
                    requires_restart: true,
                })
            }
        })
        .collect()
}

/// Stable revision hash of config content (std hasher; no new deps).
pub(crate) fn revision_hash(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SystemResources;

    fn sys(free: u64, pressure: &str) -> SystemResources {
        SystemResources {
            total_mem_mb: 24576,
            used_mem_mb: 24576 - free,
            free_mem_mb: free,
            pressure: pressure.to_string(),
            wired_limit_mb: "18944".to_string(),
            wired_ok: true,
            compressed_mb: 0,
            swap_used_mb: 0,
            swap_in_per_sec: 0.0,
            swap_out_per_sec: 0.0,
            gpu_metrics_available: false,
        }
    }

    fn entry(model: &str, state: &str, last: Option<u64>, pinned: bool, evictable: bool) -> ResidencyEntry {
        ResidencyEntry {
            model_id: model.to_string(),
            instance_id: format!("{model}:1"),
            state: state.to_string(),
            last_inference_at: last,
            pinned,
            est_mb: 6000,
            evictable,
        }
    }

    #[test]
    fn profiles_valid_and_safe() {
        // Default resolves; unknown ids rejected with the available list.
        assert!(profile_for(default_profile_id()).is_some());
        let bad = validate_profile_id("turbo");
        assert!(bad.is_err() && bad.unwrap_err().contains("balanced"));
        assert_eq!(validate_profile_id("memory_saver"), Ok("memory_saver"));
        // Safety invariants across ALL profiles: never auto-stop externals,
        // one heavy model, bounded queue.
        for p in PROFILES {
            assert!(!p.auto_stop_external, "{} must never auto-stop externals", p.id);
            assert_eq!(p.heavy_models_max_loaded, 1);
            assert_eq!(p.heavy_inference_concurrency, 1);
            assert!(p.memory_headroom_mb >= 2048);
            assert!(p.gateway_queue > 0);
        }
    }

    #[test]
    fn admission_matrix_and_hysteresis() {
        let p = profile_for("balanced").unwrap();
        // Critical + high pressure deny immediately (existing guard semantics).
        let d = admission_decision(&sys(900, "critical"), p, 6000, 0, None, None);
        assert_eq!(d.action, "deny");
        let d = admission_decision(&sys(1500, "high"), p, 6000, 0, None, None);
        assert_eq!(d.action, "deny");
        // High pressure blocks HEAVY loads only (spec §2.2): a lightweight
        // load falls through to affordability/hysteresis, never denied here.
        let d = admission_decision(&sys(1500, "high"), p, 1200, 0, None, None);
        assert_ne!(d.action, "deny");
        // Budget ceiling (D-039): incremental over wired budget denies.
        let d = admission_decision(&sys(9000, "ok"), p, 20000, 0, None, None);
        assert_eq!(d.action, "deny");
        assert!(d.reason.contains("budget"));
        // Elevated + unaffordable: warn and proceed (existing behavior).
        let d = admission_decision(&sys(3000, "elevated"), p, 12000, 0, None, None);
        assert_eq!(d.action, "warn");
        // Headroom hysteresis: transient dip (<15s) allows; persistent warns.
        let d = admission_decision(&sys(3500, "ok"), p, 0, 0, Some(5), None);
        assert_eq!(d.action, "allow");
        assert!(d.reason.contains("hysteresis"));
        let d = admission_decision(&sys(3500, "ok"), p, 0, 0, Some(20), None);
        assert_eq!(d.action, "warn");
        assert!(d.reason.contains("headroom"));
        // Recovery window: allow with pending note for 30s, clean after.
        let d = admission_decision(&sys(9000, "ok"), p, 0, 0, None, Some(10));
        assert_eq!(d.action, "allow");
        assert!(d.reason.contains("recovery confirmation pending"));
        let d = admission_decision(&sys(9000, "ok"), p, 0, 0, None, Some(45));
        assert_eq!(d.action, "allow");
        assert!(!d.reason.contains("pending"));
        // Healthy: plain allow.
        let d = admission_decision(&sys(9000, "ok"), p, 0, 0, None, None);
        assert_eq!(d.action, "allow");
    }

    #[test]
    fn eviction_rules() {
        let p = profile_for("balanced").unwrap(); // idle window 300s
        let now = 1_000_000;
        // No pressure + under heavy max: nothing evicted (idle retention ok).
        let entries = vec![entry("bonsai-2b", "idle", Some(now - 10_000), false, true)];
        assert!(eviction_candidates(&entries, now, p, false, 0).is_empty());
        // Pressure: idle + unpinned + evictable => candidate.
        let c = eviction_candidates(&entries, now, p, true, 0);
        assert_eq!(c, vec!["bonsai-2b".to_string()]);
        // Pinned: protected even under pressure.
        let pinned = vec![entry("bonsai-2b", "idle", Some(now - 10_000), true, true)];
        assert!(eviction_candidates(&pinned, now, p, true, 0).is_empty());
        // Standalone-loaded (not evictable): never auto-evicted.
        let standalone = vec![entry("qwen4-35b", "idle", Some(now - 10_000), false, false)];
        assert!(eviction_candidates(&standalone, now, p, true, 0).is_empty());
        // Fresh inference (< idle window): not a candidate.
        let fresh = vec![entry("deepseek-r1-8b", "active", Some(now - 60), false, true)];
        assert!(eviction_candidates(&fresh, now, p, true, 0).is_empty());
        // Never-used model: only under real pressure.
        let unused = vec![entry("nomic-embed-text", "ready", None, false, true)];
        assert!(eviction_candidates(&unused, now, p, false, 0).is_empty());
        assert_eq!(eviction_candidates(&unused, now, p, true, 0).len(), 1);
        // Unloaded models are never candidates.
        let gone = vec![entry("twil-8b", "unloaded", Some(now - 10_000), false, true)];
        assert!(eviction_candidates(&gone, now, p, true, 0).is_empty());
    }

    #[test]
    fn plan_engine_rules() {
        // Expiry window.
        assert_eq!(plan_expiry(1000), 1600);
        // Env proposal: fresh plist (only context set to 8192) => exactly
        // the four concurrency/residency keys differ; context matches.
        let mut current = std::collections::BTreeMap::new();
        current.insert("OLLAMA_CONTEXT_LENGTH".to_string(), "8192".to_string());
        let p = profile_for("balanced").unwrap();
        let changes = propose_ollama_env(&current, p);
        let settings: Vec<&str> = changes.iter().map(|c| c.setting.as_str()).collect();
        assert_eq!(settings, vec![
            "OLLAMA_MAX_LOADED_MODELS", "OLLAMA_NUM_PARALLEL", "OLLAMA_MAX_QUEUE", "OLLAMA_KEEP_ALIVE"
        ]);
        assert!(changes.iter().all(|c| c.requires_restart));
        assert!(changes.iter().all(|c| c.current == "(unset)"));
        // Already-converged env => no changes (apply is a no-op preview).
        let mut converged = current.clone();
        converged.insert("OLLAMA_MAX_LOADED_MODELS".to_string(), "1".to_string());
        converged.insert("OLLAMA_NUM_PARALLEL".to_string(), "1".to_string());
        converged.insert("OLLAMA_MAX_QUEUE".to_string(), "16".to_string());
        converged.insert("OLLAMA_KEEP_ALIVE".to_string(), "5m".to_string());
        assert!(propose_ollama_env(&converged, p).is_empty());
        // Profile differences surface (memory_saver: queue 8, keep_alive 2m).
        let ms = profile_for("memory_saver").unwrap();
        let changes = propose_ollama_env(&current, ms);
        let q = changes.iter().find(|c| c.setting == "OLLAMA_MAX_QUEUE").unwrap();
        assert_eq!(q.proposed, "8");
        let k = changes.iter().find(|c| c.setting == "OLLAMA_KEEP_ALIVE").unwrap();
        assert_eq!(k.proposed, "2m");
        // Revision hash: stable + content-sensitive.
        assert_eq!(revision_hash("abc"), revision_hash("abc"));
        assert_ne!(revision_hash("abc"), revision_hash("abd"));
    }

    #[test]
    fn residency_states_from_provider_facts() {
        let p = profile_for("balanced").unwrap();
        let now = 1_000_000;
        // Never "loaded" without provider truth.
        assert_eq!(residency_state_for(false, Some(now), now, p), "unloaded");
        assert_eq!(residency_state_for(true, None, now, p), "ready");
        assert_eq!(residency_state_for(true, Some(now - 10), now, p), "active");
        assert_eq!(residency_state_for(true, Some(now - 301), now, p), "idle");
    }
}