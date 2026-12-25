//! Cleanup report construction using `ui::report::ReportModel` as the single
//! source of truth for both human and versioned JSON output (plan section 10.5).

use crate::accounting::{AccountingSummary, SizeEstimate, VolumeDelta};
use crate::plan::{Action, CommandKind, Exclusion, Outcome, Plan, Proof, Scope, Warning};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ui::report::{CleanupOutcome, RenderOptions, ReportModel, Row, RowPayload, RowStatus};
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

/// Summary figures derived directly from the filtered [`ReportModel`].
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

/// Build the shared [`ReportModel`] from a sealed plan, execution outcomes, and accounting.
mod format;
mod human;
mod json;
mod tags;

pub use human::build_report_model;
pub use json::render_both;
pub use tags::{
    action_kind_tag, exclusion_reason_tag, format_confirmation_summary, proof_tag, status_json,
    status_json_for,
};

/// All three commands give JSON precedence over quiet human output.
pub fn emit_report(human: &str, json: &CleanJsonDocument, as_json: bool, quiet: bool) {
    use std::io::{self, Write};
    if as_json {
        if let Ok(text) = serde_json::to_string_pretty(json) {
            let mut out = io::stdout().lock();
            let _ = out
                .write_all(text.as_bytes())
                .and_then(|()| out.write_all(b"\n"));
        }
    } else if !quiet {
        let _ = io::stdout().write_all(human.as_bytes());
    }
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
        emit_report("", &doc, true, false);
    }
}
