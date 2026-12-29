//! Normal cleanup applies sealed batches as discovery proceeds. Dry runs
//! and scopes requiring confirmation collect a complete plan first.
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
use crate::report::RunStatusKind;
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

/// Prompt the user for confirmation.
///
/// For normal scopes (`require_typed_yes == false`), pressing Enter or typing
/// `y`/`yes` confirms; `n`/`q`/EOF/Ctrl+C cancels. For irreversible scopes
/// (`trash` or `--permanent`), the user must explicitly type `yes` (Enter cancels).
pub fn confirm_plan<R: BufRead, W: Write>(
    plan: &Plan,
    require_typed_yes: bool,
    reader: &mut R,
    writer: &mut W,
) -> ConfirmDecision {
    confirm_plan_with_color(plan, require_typed_yes, false, reader, writer)
}

/// Like [`confirm_plan`], rendering a cohesive `nh`/`rom`-style plan review
/// tree with optional ANSI styling.
pub fn confirm_plan_with_color<R: BufRead, W: Write>(
    plan: &Plan,
    require_typed_yes: bool,
    use_color: bool,
    reader: &mut R,
    writer: &mut W,
) -> ConfirmDecision {
    const MAX_ACTIONS_PER_SCOPE: usize = 8;

    let pal = ui::Palette::new(use_color);
    let home_slash = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| h.to_string_lossy().trim_end_matches('/').to_owned())
        .filter(|h| !h.is_empty() && h != "/");
    let shorten_home = |s: &str| -> String {
        if let Some(ref home) = home_slash {
            let with_slash = format!("{home}/");
            return s.replace(&with_slash, "~/");
        }
        s.to_owned()
    };

    let heading = format!("coffee {} · review plan", plan.command.as_str());
    let heading_tag = if require_typed_yes {
        format!("  {}", pal.bold_red("[irreversible]"))
    } else {
        String::new()
    };
    if writeln!(writer, "{}{heading_tag}", pal.bold_cyan(&heading)).is_err() {
        return ConfirmDecision::Cancelled;
    }

    for warning in &plan.warnings {
        if warning.scope == Some(Scope::Nix)
            && writeln!(
                writer,
                "{}",
                pal.yellow(&ui::text::sanitize_terminal(&warning.message))
            )
            .is_err()
        {
            return ConfirmDecision::Cancelled;
        }
    }
    let mut total_logical = 0u64;
    let mut total_allocated = 0u64;
    let mut any_unknown = false;
    let mut scope_idx = 0usize;

    for &scope in &plan.scopes {
        let mut actions: Vec<&Action> = plan.actions.iter().filter(|a| a.scope == scope).collect();
        if actions.is_empty() {
            continue;
        }
        let scope_alloc = actions
            .iter()
            .fold(0u64, |acc, a| acc.saturating_add(a.estimate.allocated));
        let scope_logical = actions
            .iter()
            .fold(0u64, |acc, a| acc.saturating_add(a.estimate.logical));
        let scope_unknown = actions.iter().any(|a| a.estimate.unknown);
        total_allocated = total_allocated.saturating_add(scope_alloc);
        total_logical = total_logical.saturating_add(scope_logical);
        any_unknown |= scope_unknown;

        // Show the largest items first when a scope has many actions.
        actions.sort_by(|a, b| {
            b.owner
                .is_some()
                .cmp(&a.owner.is_some())
                .then_with(|| b.estimate.allocated.cmp(&a.estimate.allocated))
                .then_with(|| a.display.cmp(&b.display))
        });

        let corner = if scope_idx == 0 { "┌" } else { "├" };
        scope_idx += 1;
        let noun = if actions.len() == 1 { "item" } else { "items" };
        let scope_size = if scope_unknown && scope_alloc == 0 {
            "unknown".to_string()
        } else {
            ui::human_bytes(scope_alloc)
        };
        if writeln!(
            writer,
            "{} {} {}  {}",
            pal.dim(corner),
            pal.bold(scope.as_str()),
            pal.dim(&format!("({} {noun})", actions.len())),
            pal.yellow(&scope_size),
        )
        .is_err()
        {
            return ConfirmDecision::Cancelled;
        }

        // Review every rollback generation and registration before confirming.
        let shown = if scope == Scope::Nix {
            actions.len()
        } else {
            actions.len().min(MAX_ACTIONS_PER_SCOPE)
        };
        let hidden = actions.len().saturating_sub(shown);
        let method_width = actions[..shown]
            .iter()
            .map(|a| sink_label(&a.sink).len())
            .max()
            .unwrap_or(6);

        for (idx, action) in actions[..shown].iter().enumerate() {
            let is_last = hidden == 0 && idx + 1 == shown;
            let branch = if is_last { "└─" } else { "├─" };
            let raw_method = sink_label(&action.sink);
            let method_padded = ui::text::pad_to_width(raw_method, method_width);
            let method = match action.sink {
                Sink::DirectDelete => pal.red(&method_padded),
                Sink::Trash => pal.yellow(&method_padded),
                Sink::OwnerCommand { .. } => pal.cyan(&method_padded),
                Sink::NixUnlink => pal.yellow(&method_padded),
                Sink::ReportOnly => pal.dim(&method_padded),
            };
            let label = shorten_home(&ui::text::sanitize_terminal(&action.display));
            let size = if action.estimate.unknown {
                "unknown".to_string()
            } else {
                ui::human_bytes(action.estimate.allocated)
            };
            if writeln!(
                writer,
                "{} {} {method}  {label}  {}",
                pal.dim("│"),
                pal.dim(branch),
                pal.dim(&size),
            )
            .is_err()
            {
                return ConfirmDecision::Cancelled;
            }
            if let Some(owner) = &action.owner {
                let cmd_line = format!(
                    "{} {} — {}",
                    ui::text::sanitize_os_str(owner.program.as_os_str()),
                    ui::text::sanitize_terminal(&owner.args.join(" ")),
                    ui::text::sanitize_terminal(&owner.expected_effect),
                );
                let cont = if is_last { "   " } else { "│  " };
                if writeln!(
                    writer,
                    "{} {}   {}",
                    pal.dim("│"),
                    pal.dim(cont),
                    pal.dim(&cmd_line),
                )
                .is_err()
                {
                    return ConfirmDecision::Cancelled;
                }
            }
        }
        if hidden > 0 {
            let noun = if hidden == 1 { "item" } else { "items" };
            if writeln!(
                writer,
                "{} {} {}",
                pal.dim("│"),
                pal.dim("└─"),
                pal.dim(&format!("… and {hidden} more {noun}")),
            )
            .is_err()
            {
                return ConfirmDecision::Cancelled;
            }
        }
    }

    let summary_corner = if scope_idx == 0 { "┌" } else { "├" };
    let action_noun = if plan.actions.len() == 1 {
        "action"
    } else {
        "actions"
    };
    let size_summary = if any_unknown && total_allocated == 0 {
        "size unknown".to_string()
    } else {
        format!(
            "{} allocated ({} logical)",
            ui::human_bytes(total_allocated),
            ui::human_bytes(total_logical)
        )
    };
    let excl_note = if plan.exclusions.is_empty() {
        String::new()
    } else {
        format!("{} excluded by safety guards  ", plan.exclusions.len())
    };
    let prompt = if require_typed_yes {
        format!(
            "{} {}  {} ",
            pal.bold_yellow("Type `yes` to proceed"),
            pal.dim("·"),
            pal.dim("[Enter/Ctrl+C] cancel:")
        )
    } else {
        format!(
            "{} {} {} {} {} ",
            pal.bold("Proceed?"),
            pal.bold_green("[Enter/y]"),
            pal.dim("yes"),
            pal.dim("·"),
            pal.dim("[n/Ctrl+C] cancel:")
        )
    };
    if writeln!(
        writer,
        "{} {}",
        pal.dim(summary_corner),
        pal.bold("summary")
    )
    .and_then(|()| {
        writeln!(
            writer,
            "{} {} {} {}",
            pal.dim("│"),
            pal.bold(&format!("{} {action_noun}", plan.actions.len())),
            pal.dim("·"),
            pal.yellow(&size_summary),
        )
    })
    .and_then(|()| {
        writeln!(
            writer,
            "{} {}",
            pal.dim("│"),
            pal.dim(&format!("{excl_note}{}", plan.id)),
        )
    })
    .and_then(|()| write!(writer, "{} {prompt}", pal.dim("└")))
    .and_then(|()| writer.flush())
    .is_err()
    {
        return ConfirmDecision::Cancelled;
    }

    let mut line = String::new();
    match crate::safety::proc_exec::read_line_interruptible(reader, &mut line) {
        Ok(0) | Err(_) => ConfirmDecision::Cancelled,
        Ok(_) => {
            let answer = line.trim();
            if require_typed_yes {
                if answer.eq_ignore_ascii_case("yes") {
                    ConfirmDecision::Confirmed
                } else {
                    ConfirmDecision::Cancelled
                }
            } else if answer.is_empty()
                || answer.eq_ignore_ascii_case("y")
                || answer.eq_ignore_ascii_case("yes")
            {
                ConfirmDecision::Confirmed
            } else {
                ConfirmDecision::Cancelled
            }
        }
    }
}

pub(super) fn scope_count_detail(count: usize) -> String {
    match count {
        0 => "nothing to clean".into(),
        1 => "1 item".into(),
        n => format!("{n} items"),
    }
}

fn sink_label(sink: &Sink) -> &'static str {
    match sink {
        Sink::DirectDelete => "delete",
        Sink::Trash => "trash",
        Sink::OwnerCommand { .. } => "owner",
        Sink::NixUnlink => "unlink",
        Sink::ReportOnly => "report",
    }
}

/// Whether `scopes` / `permanent` require typing `yes` on a TTY confirmation prompt.
pub fn requires_typed_yes(scopes: &[Scope], permanent: bool) -> bool {
    permanent || scopes.contains(&Scope::Trash) || scopes.contains(&Scope::Media)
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
    pub automatic: bool,
    pub user_fallback: bool,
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
mod stream;
pub use stream::clean_as_discovered;

pub use discover::{discover_and_seal_plan, discover_and_seal_plan_with_progress};
pub use execute::{execute_plan, ExecuteOptions, ExecutionResult};
pub use preflight::{
    check_confirmation_allowed, check_not_root_for_user_scopes, check_supported_platform,
    is_interactive_tty,
};
pub use progress::ProgressSink;
