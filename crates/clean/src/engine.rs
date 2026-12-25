//! Cleanup execution engine: validate -> discover -> seal Plan -> confirm -> execute -> report.
//!
//! Dry-run and real mode share the exact same [`discover_and_seal_plan`] builder.
//! Execution is sequential in deterministic dependency order, revalidates config,
//! identity, whitelist, denylist, dataless, and process holders before each action,
//! and can only skip or fail actions — it never adds new actions.

use crate::accounting::{self, AccountingSummary};
use crate::config::{ConfigSnapshot, ResolvedProjectRoot};
use crate::plan::{
    Action, ActionId, ActionKind, CommandKind, Exclusion, ExclusionReason, FileIdentity, Outcome,
    Plan, PolicySnapshot, Scope, Sink, TargetKind, Warning,
};
use crate::privilege::{
    HelperExecutionMeta, HelperMode, HelperRequest, HelperSelectors, HelperStatus, NixHelperClient,
};
use crate::report::{self, CleanJsonDocument, RunStatusKind};
use crate::safety::deny::{DenyContext, Denylist};
use crate::safety::path::{
    self, delete_verified_beneath, fstat_fd, open_root_no_follow, unlink_symlink_beneath,
    DeleteOptions, PathErrorKind,
};
use crate::safety::process::{ProcessProbe, ProcessSnapshot};
use crate::scopes::nix::{
    build_gc_action, build_optimise_action, discover_nix, execute_nix_owner_command,
    execute_nix_unlink, NixDiscoveryContext, NixLinkIdentity, NixLinkKind, NixPolicy, NixRoots,
    NixTarget,
};
use crate::scopes::{self, DiscoveryOutput};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Process exit codes defined in plan section 7.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CleanExitCode {
    Complete = 0,
    Partial = 1,
    UsageOrConfig = 2,
    Cancelled = 3,
    Refused = 4,
    SigInt = 130,
    SigTerm = 143,
}

impl CleanExitCode {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Output from a confirmation prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmDecision {
    Confirmed,
    Cancelled,
}

/// Prompt the user for confirmation (default No).
///
/// When `require_typed_yes` is true (for irreversible scopes such as `trash` or
/// `--permanent`), the user must type `yes` rather than `y`.
pub fn confirm_plan<R: BufRead, W: Write>(
    plan: &Plan,
    require_typed_yes: bool,
    reader: &mut R,
    writer: &mut W,
) -> ConfirmDecision {
    let summary = report::format_confirmation_summary(plan);
    let prompt = if require_typed_yes {
        "Type `yes` to proceed [default: no]: "
    } else {
        "Proceed with cleanup? [y/N]: "
    };
    if plan.command == CommandKind::Uninstall
        || plan.scopes.contains(&Scope::Trash)
        || plan.scopes.contains(&Scope::Orphans)
    {
        for action in &plan.actions {
            let method = match action.sink {
                Sink::DirectDelete => "delete",
                Sink::Trash => "move to Trash",
                Sink::OwnerCommand { .. } => "owner command",
                Sink::NixUnlink => "unlink",
                Sink::ReportOnly => "report",
            };
            if writeln!(
                writer,
                "  {method}  {}",
                ui::text::sanitize_os_str(action.target.full_path().as_os_str())
            )
            .is_err()
            {
                return ConfirmDecision::Cancelled;
            }
        }
    }
    for owner in plan.actions.iter().filter_map(|a| a.owner.as_ref()) {
        if writeln!(
            writer,
            "  {} {} — {}",
            ui::text::sanitize_os_str(owner.program.as_os_str()),
            ui::text::sanitize_terminal(&owner.args.join(" ")),
            ui::text::sanitize_terminal(&owner.expected_effect)
        )
        .is_err()
        {
            return ConfirmDecision::Cancelled;
        }
    }
    if writeln!(writer, "{summary}")
        .and_then(|()| write!(writer, "{prompt}"))
        .and_then(|()| writer.flush())
        .is_err()
    {
        return ConfirmDecision::Cancelled;
    }

    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => ConfirmDecision::Cancelled,
        Ok(_) => {
            let answer = line.trim();
            if require_typed_yes {
                if answer.eq_ignore_ascii_case("yes") {
                    ConfirmDecision::Confirmed
                } else {
                    ConfirmDecision::Cancelled
                }
            } else if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
                ConfirmDecision::Confirmed
            } else {
                ConfirmDecision::Cancelled
            }
        }
    }
}

/// Whether `scopes` / `permanent` require typing `yes` on a TTY confirmation prompt.
pub fn requires_typed_yes(scopes: &[Scope], permanent: bool) -> bool {
    permanent || scopes.contains(&Scope::Trash)
}

/// RAII guard installing SIGINT and SIGTERM handlers and restoring previous dispositions on drop.
/// Delegates to [`crate::safety::proc_exec::SignalGuard`] so lower layers can observe signals
/// without depending on `engine`.
#[doc(hidden)]
pub struct SignalGuard {
    _inner: crate::safety::proc_exec::SignalGuard,
}

impl SignalGuard {
    pub fn install() -> Self {
        Self {
            _inner: crate::safety::proc_exec::SignalGuard::install(),
        }
    }

    pub fn received() -> Option<CleanExitCode> {
        match crate::safety::proc_exec::received_signal() {
            Some(libc::SIGINT) => Some(CleanExitCode::SigInt),
            Some(libc::SIGTERM) => Some(CleanExitCode::SigTerm),
            _ => None,
        }
    }
}

/// Injectable Nix discovery/helper inputs for the `nix` scope.
pub struct NixPlanInput<'a> {
    pub target: NixTarget,
    pub policy: NixPolicy,
    pub roots: NixRoots,
    pub current_user: Option<String>,
    pub nix_program: PathBuf,
    pub nix_store_program: PathBuf,
    pub owner_timeout: Duration,
    pub helper_client: Option<&'a dyn NixHelperClient>,
}

/// Failure while discovering and sealing a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanBuildError {
    /// Usage/config/discovery failure (exit code 2).
    Failed(String),
    /// Safety/privilege verification refusal (exit code 4).
    Refused(String),
    OwnerPreview(String),
}

impl PlanBuildError {
    pub fn message(&self) -> &str {
        match self {
            Self::Failed(msg) | Self::Refused(msg) | Self::OwnerPreview(msg) => msg,
        }
    }
}

impl fmt::Display for PlanBuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for PlanBuildError {}

/// Inputs for building a sealed cleanup plan (injectable for isolated tests).
pub struct PlanBuildInput<'a> {
    pub home: &'a Path,
    pub scopes: &'a [Scope],
    pub dry_run: bool,
    pub permanent: bool,
    pub tmp_min_age: Duration,
    pub expected_uid: u32,
    pub config: &'a ConfigSnapshot,
    pub denylist: &'a Denylist,
    pub cache_registry: Option<&'a [&'static crate::registry::caches::CacheTargetSpec]>,
    pub tmp_roots: Option<Vec<scopes::tmp::TmpRoot>>,
    pub project_roots: Option<Vec<ResolvedProjectRoot>>,
    pub now: SystemTime,
    pub nix: Option<NixPlanInput<'a>>,
    pub external_path: Option<&'a Path>,
}

/// Sealed plan paired with sidecar metadata needed only during execution.
#[derive(Debug)]
pub struct BuiltPlan {
    pub plan: Plan,
    /// Planned allowed-root identities indexed by canonical `ActionId`.
    pub expected_roots: BTreeMap<ActionId, FileIdentity>,
    /// Owner executable basenames indexed by canonical `ActionId`.
    pub blocking_exe_names: BTreeMap<ActionId, Vec<&'static str>>,
    /// True when discovery could not fully inspect a selected root or process inventory.
    pub discovery_incomplete: bool,
    /// Sidecar metadata for plans whose Nix roots/owner steps run via `__nix-helper`.
    pub helper_meta: Option<HelperExecutionMeta>,
}

struct PendingHelper {
    selectors: HelperSelectors,
    base_policy: NixPolicy,
    expected_identities: Vec<NixLinkIdentity>,
    keep_identities: Vec<NixLinkIdentity>,
    link_action_ids: BTreeMap<(PathBuf, PathBuf, NixLinkKind), ActionId>,
}

fn nix_link_kind_of_action(action: &Action) -> Option<NixLinkKind> {
    match action.target.kind {
        TargetKind::NixGeneration { .. } => Some(NixLinkKind::Generation),
        TargetKind::NixGcRoot { .. } => Some(NixLinkKind::GcRoot),
        _ => None,
    }
}

mod action;
mod discover;
mod execute;
mod helper;
mod nix_discovery;
mod preflight;
mod progress;

pub use discover::discover_and_seal_plan;
pub use execute::{execute_plan, ExecuteOptions, ExecutionResult};
pub use preflight::{
    check_confirmation_allowed, check_not_root_for_user_scopes, check_supported_platform,
    is_interactive_tty,
};
pub use progress::ProgressSink;
