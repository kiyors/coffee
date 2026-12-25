//! Uninstall plan builder and executor built on the sealed M0 [`Plan`] engine.
//!
//! Guarantees:
//! - App bundle action always executes BEFORE its data and LaunchAgent actions
//!   (wired via `Action::dependencies`).
//! - If a bundle action fails, times out, is cancelled, or is skipped, all
//!   dependent data/LaunchAgent actions are skipped automatically.
//! - Before EVERY data/LaunchAgent action, coffee re-inventories installed apps
//!   and runs the family/sibling/replacement/completeness guard; any hold keeps
//!   the target with its documented cause (`app-reappeared`, `shared-owner`,
//!   `owner-unknown`).
//! - Default sink is Trash (`Sink::Trash` -> `Outcome::Trashed`, NOT counted as freed).
//! - `--permanent` uses M0's fd-relative `safety::path::delete_verified_beneath`.
//! - Cask-managed apps use `Sink::OwnerCommand` (`brew uninstall --cask <token>`,
//!   NEVER `--zap`) with a fresh post-removal Homebrew probe and zero direct-delete fallback.
//! - Never expands the plan during execution; never falls back from Trash or brew to direct delete.

use super::cask::{
    build_cask_uninstall_owner_command, execute_cask_uninstall, probe_installed_casks,
    CaskInventory, CaskRunner, DEFAULT_BREW_PROBE_TIMEOUT, DEFAULT_BREW_UNINSTALL_TIMEOUT,
};
use super::data::{discover_app_data, DataClass, DataMode};
use super::family::{evaluate_family_guard, FamilyGuardVerdict};
use super::inventory::{AppInventory, AppInventoryProvider, InstalledApp};
use super::launchd::{inspect_app_launchd, AppLaunchdInspection};
use clean::accounting::SizeEstimate;
use clean::apps::launchd::LaunchAgentSnapshot;
use clean::config::ConfigSnapshot;
use clean::engine::SignalGuard;
use clean::plan::{
    Action, ActionId, ActionKind, CommandKind, Exclusion, ExclusionReason, FileIdentity, Guard,
    Outcome, Plan, PlanError, PolicySnapshot, Proof, Scope, Sink, TargetKind, TargetRef, Warning,
};
use clean::safety::deny::{DenyContext, Denylist};
use clean::safety::path::{
    capture_identity, delete_verified_beneath, path_case_sensitive, DeleteOptions, PathErrorKind,
};
use clean::safety::process::{ProcessProbe, ProcessSnapshot};
use clean::safety::trash::{move_to_trash_beneath, TrashOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use ui::text::sanitize_terminal;

/// Default timeout for Trash/direct-delete uninstall actions.
pub const DEFAULT_UNINSTALL_ACTION_TIMEOUT: Duration = Duration::from_secs(120);

/// Metadata carried alongside the sealed [`Plan`] for execution-time revalidation.
#[derive(Debug, Clone)]
pub enum UninstallActionMeta {
    /// Main `.app` bundle action.
    AppBundle {
        app: InstalledApp,
        root_identity: FileIdentity,
        cask_token: Option<String>,
    },
    /// Leftover data or user LaunchAgent dependent on an app bundle.
    AppData {
        app: InstalledApp,
        root_identity: FileIdentity,
        launchd_snapshot: Option<LaunchAgentSnapshot>,
        explicit_holdback: bool,
    },
}

/// Sealed uninstall plan paired with sidecar revalidation metadata.
#[derive(Debug)]
pub struct BuiltUninstallPlan {
    pub plan: Plan,
    /// Metadata keyed by canonical sealed `ActionId`.
    pub meta: BTreeMap<ActionId, UninstallActionMeta>,
    /// True when discovery encountered an incomplete inventory or probe error.
    pub discovery_incomplete: bool,
}

/// Inputs for building a sealed uninstall plan (injectable for hermetic tests).
pub struct UninstallPlanInput<'a> {
    pub home: &'a Path,
    pub selected_apps: &'a [InstalledApp],
    pub initial_inventory: &'a AppInventory,
    pub data_mode: DataMode,
    pub dry_run: bool,
    pub permanent: bool,
    pub expected_uid: u32,
    pub config: &'a ConfigSnapshot,
    pub denylist: &'a Denylist,
    pub cask_runner: &'a dyn CaskRunner,
    pub user_launch_agents_dir: Option<&'a Path>,
    pub system_launchd_dirs: &'a [(&'a Path, &'static str)],
    pub now: SystemTime,
}

/// Check whether any process in `snapshot` is actively running the given app
/// by literal executable path inside the bundle OR literal bundle-ID match.
pub fn running_holders_for_app(app: &InstalledApp, snapshot: &ProcessSnapshot) -> Vec<String> {
    let mut hits = Vec::new();
    let bundle_holders = snapshot.holders_for_path(&app.path);
    for h in bundle_holders {
        hits.push(h.to_string());
    }
    if let Some(exe_path) = app.executable_path() {
        for h in snapshot.holders_for_path(&exe_path) {
            let s = h.to_string();
            if !hits.contains(&s) {
                hits.push(s);
            }
        }
    }
    // Literal bundle-ID check against argv/exe (never substring match).
    if let Some(ref bid) = app.bundle_id {
        if !bid.is_empty() {
            for proc_rec in snapshot.processes() {
                let matches_arg = proc_rec.args.iter().any(|arg| {
                    arg == bid || arg.strip_prefix("--bundle-id=").is_some_and(|v| v == bid)
                });
                if matches_arg {
                    let msg = format!("pid {} (bundle-id): {bid}", proc_rec.pid);
                    if !hits.contains(&msg) {
                        hits.push(msg);
                    }
                }
            }
        }
    }
    hits
}

/// Build and seal a deterministic uninstall [`Plan`].
pub fn build_uninstall_plan(
    input: &UninstallPlanInput<'_>,
    process_probe: &mut dyn ProcessProbe,
) -> Result<BuiltUninstallPlan, PlanError> {
    build_with_selection(input, process_probe, &mut |_| false)
}

mod execute;
mod plan;

pub(crate) use execute::execute_with_progress;
pub use execute::{execute_uninstall_plan, UninstallExecuteInput};
pub(crate) use plan::build_with_selection;

/// True if any action failed, timed out, or was cancelled.
pub fn has_failure(outcomes: &BTreeMap<ActionId, Outcome>) -> bool {
    outcomes.values().any(|o| {
        matches!(
            o,
            Outcome::Failed { .. } | Outcome::TimedOut { .. } | Outcome::Cancelled { .. }
        )
    })
}
