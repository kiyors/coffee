//! Human and versioned JSON reports share accounting and status. Each builds only its own rows.

use crate::accounting::{AccountingSummary, SizeEstimate, VolumeDelta};
use crate::plan::{Action, CommandKind, Exclusion, Outcome, Plan, Proof, Scope, Warning};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Write};
use ui::report::{CleanupOutcome, ReportModel, Row, RowPayload, RowStatus, Summary};
use ui::text::sanitize_terminal;

/// Current version for cleanup JSON output documents.
pub const CLEAN_JSON_SCHEMA_VERSION: u32 = 1;

/// High-level run status string emitted in JSON and human summaries (plan section 7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatusKind {
    Complete,
    Partial,
    Cancelled,
    Refused,
    Error,
}

impl RunStatusKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
            Self::Refused => "refused",
            Self::Error => "error",
        }
    }
}

/// Action summary inside the versioned cleanup JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonPlanAction {
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub path: String,
    pub proof: String,
    pub estimate: SizeEstimate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<crate::plan::OwnerCommand>,
}

/// Exclusion entry inside the versioned cleanup JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonExclusion {
    pub scope: String,
    pub path: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Plan section of the cleanup JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonPlan {
    pub id: String,
    pub dry_run: bool,
    pub scopes: Vec<String>,
    pub actions: Vec<JsonPlanAction>,
    pub exclusions: Vec<JsonExclusion>,
}

/// Per-action result row in the cleanup JSON document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonActionResult {
    pub id: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocated: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_links: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Summary figures shared with the human report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonSummary {
    pub planned_logical: u64,
    pub planned_allocated: u64,
    pub planned_files: u64,
    pub removed_allocated: u64,
    pub removed_logical: u64,
    pub trashed_allocated: u64,
    pub owner_reported: Option<u64>,
    pub observed_free_delta: Option<i64>,
    pub observed_deltas: Vec<VolumeDelta>,
    pub hidden_count: usize,
}

/// Versioned cleanup JSON document (plan section 10.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanJsonDocument {
    pub schema_version: u32,
    pub command: String,
    pub status: String,
    pub plan: JsonPlan,
    pub results: Vec<JsonActionResult>,
    pub summary: JsonSummary,
    pub warnings: Vec<String>,
}

mod format;
mod human;
mod json;
mod tags;

pub use tags::{
    action_kind_tag, exclusion_reason_tag, format_confirmation_summary, proof_tag, status_json,
    status_json_for,
};

fn build_summary(accounting: &AccountingSummary, status: RunStatusKind) -> Summary {
    let owner_reported_sum = accounting
        .owner_reported
        .iter()
        .filter_map(|entry| entry.reported_bytes)
        .reduce(u64::saturating_add);

    // Never sum across distinct volumes/APFS containers; expose the scalar field
    // only when exactly one pool was sampled.
    let single_delta = if accounting.observed_deltas.len() == 1 {
        let d = accounting.observed_deltas[0].delta_bytes;
        Some(d.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    } else {
        None
    };

    Summary {
        status: status.as_str().to_string(),
        removed_allocated: accounting.removed_allocated,
        trashed_allocated: accounting.trashed_allocated,
        owner_reported: owner_reported_sum,
        observed_free_delta: single_delta,
        total_before: None,
        total_after: None,
        total_delta: None,
        hidden_count: 0,
    }
}

/// Choose the format before constructing any per-action rows. JSON takes
/// precedence over quiet mode for every cleanup command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportMode {
    Quiet,
    Human { verbose: bool },
    Json,
}

/// Resolve whether stdout human reports should include ANSI colors.
pub fn resolve_color_stdout(no_color: bool, mode: crate::config::DisplayMode) -> bool {
    resolve_color_stream(ui::ColorStream::Stdout, no_color, mode)
}

/// Resolve whether interactive prompts/messages on stderr should include ANSI colors.
pub fn resolve_color_stderr(no_color: bool, mode: crate::config::DisplayMode) -> bool {
    resolve_color_stream(ui::ColorStream::Stderr, no_color, mode)
}

fn resolve_color_stream(
    stream: ui::ColorStream,
    no_color: bool,
    mode: crate::config::DisplayMode,
) -> bool {
    if no_color || mode == crate::config::DisplayMode::Never {
        return false;
    }
    if mode == crate::config::DisplayMode::Always {
        return true;
    }
    ui::color_enabled(stream, false)
}

impl ReportMode {
    pub fn from_flags(json: bool, quiet: bool, verbose: bool) -> Self {
        if json {
            Self::Json
        } else if quiet {
            Self::Quiet
        } else {
            Self::Human { verbose }
        }
    }

    pub fn emit(
        self,
        plan: &Plan,
        outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
        accounting: &AccountingSummary,
        status: RunStatusKind,
    ) {
        let use_color = resolve_color_stdout(false, crate::config::DisplayMode::Auto);
        self.emit_with_color(plan, outcomes, accounting, status, use_color);
    }

    pub fn emit_with_color(
        self,
        plan: &Plan,
        outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
        accounting: &AccountingSummary,
        status: RunStatusKind,
        use_color: bool,
    ) {
        if self == Self::Quiet
            && status == RunStatusKind::Partial
            && plan.command == CommandKind::Clean
        {
            let detail = plan
                .warnings
                .iter()
                .find(|w| w.code != "process-probe-system-restricted")
                .map(|w| sanitize_terminal(&format::format_warning(w)))
                .unwrap_or_default();
            eprintln!("coffee: cleanup incomplete. {detail} Run `coffee clean -n --verbose` to inspect remaining candidates.");
            return;
        }
        let _ = self.write_to_with_color(
            io::stdout().lock(),
            plan,
            outcomes,
            accounting,
            status,
            use_color,
        );
    }

    pub fn write_to(
        self,
        writer: impl Write,
        plan: &Plan,
        outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
        accounting: &AccountingSummary,
        status: RunStatusKind,
    ) -> io::Result<()> {
        self.write_to_with_color(writer, plan, outcomes, accounting, status, false)
    }

    pub fn write_to_with_color(
        self,
        mut writer: impl Write,
        plan: &Plan,
        outcomes: &BTreeMap<crate::plan::ActionId, Outcome>,
        accounting: &AccountingSummary,
        status: RunStatusKind,
        use_color: bool,
    ) -> io::Result<()> {
        match self {
            Self::Quiet => Ok(()),
            Self::Human { verbose } => {
                let model = human::build_report_model(
                    plan,
                    outcomes,
                    accounting,
                    build_summary(accounting, status),
                    verbose,
                );
                if human::use_compact_report(plan, verbose) {
                    let steps = human::next_steps_for(plan, outcomes, status.as_str());
                    return writer
                        .write_all(human::render_compact(&model, &steps, use_color).as_bytes());
                }
                writer.write_all(
                    model
                        .render_with_preview(
                            use_color,
                            plan.policy.dry_run.then_some((
                                accounting.planned.allocated,
                                accounting.planned.unknown,
                            )),
                        )
                        .as_bytes(),
                )
            }
            Self::Json => {
                let doc = json::build_json_document(
                    plan,
                    outcomes,
                    accounting,
                    build_summary(accounting, status),
                );
                write_json(writer, &doc)
            }
        }
    }
}

fn write_json(writer: impl Write, doc: &CleanJsonDocument) -> io::Result<()> {
    let mut out = io::BufWriter::new(writer);
    serde_json::to_writer_pretty(&mut out, doc)?;
    writeln!(out)?;
    out.flush()
}

pub fn emit_status(
    command: CommandKind,
    scopes: &[Scope],
    msg: &str,
    as_json: bool,
    status: RunStatusKind,
) {
    eprintln!("{msg}");
    if as_json {
        let doc = status_json_for(command, scopes, status, msg);
        let _ = write_json(io::stdout().lock(), &doc);
    }
}
