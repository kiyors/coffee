//! Pure, generic report and diff model with human and versioned JSON rendering.
//!
//! Both [`ReportModel::render_human`] and [`ReportModel::to_json`] derive their
//! output from [`ReportModel::apply_filter`] on the same model, so visible
//! rows, hidden counts, summary figures, and notes cannot disagree.

use crate::format::human_bytes;
use crate::text::sanitize_terminal;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// Current schema version emitted in serialized JSON reports.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// Default display threshold for unchanged-version diff rows (1 MiB).
pub const DEFAULT_MIN_SIZE_DELTA: u64 = 1024 * 1024;

/// Separate significance threshold used in report logic (8 KiB).
///
/// A row may be significant (`>= 8 KiB`) while still hidden by the default
/// display threshold (`>= 1 MiB`) unless `--full` or a lower threshold is set.
pub const SIGNIFICANCE_THRESHOLD: u64 = 8 * 1024;

/// Default flag name cited in the static hidden-rows note.
pub const DEFAULT_SHOW_HIDDEN_FLAG: &str = "--full";

/// Measured byte size and optional package/item version for diff rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl Size {
    /// Create a byte size with no associated version.
    pub const fn bytes(bytes: u64) -> Self {
        Self {
            bytes,
            version: None,
        }
    }

    /// Create a byte size paired with a version string.
    pub fn with_version(bytes: u64, version: impl Into<String>) -> Self {
        Self {
            bytes,
            version: Some(version.into()),
        }
    }
}

/// Signed byte difference between `before` and `after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeDelta {
    pub bytes: i64,
}

impl SizeDelta {
    /// Compute `after - before`, clamping to `i64` bounds.
    pub fn between(before: u64, after: u64) -> Self {
        let diff = i128::from(after) - i128::from(before);
        let clamped = diff.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        Self { bytes: clamped }
    }

    /// Absolute magnitude of this delta in bytes.
    pub fn abs_bytes(self) -> u64 {
        self.bytes.unsigned_abs()
    }

    /// Whether the delta meets the 8 KiB [`SIGNIFICANCE_THRESHOLD`].
    pub fn is_significant(self) -> bool {
        self.abs_bytes() >= SIGNIFICANCE_THRESHOLD
    }

    /// Whether the delta meets a display filter threshold.
    pub fn meets_min_delta(self, min_size_delta: u64) -> bool {
        self.abs_bytes() >= min_size_delta
    }

    /// Format as a signed human-readable string (e.g. `+1.5 MiB`, `-4.0 KiB`).
    pub fn format_human(self) -> String {
        if self.bytes == 0 {
            return "0 B".to_owned();
        }
        let sign = if self.bytes > 0 { '+' } else { '-' };
        format!("{sign}{}", human_bytes(self.abs_bytes()))
    }
}

/// Report-level status and accounting totals.
///
/// Trash bytes are tracked separately from removed bytes and are never reported
/// as freed space.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub status: String,
    pub removed_allocated: u64,
    pub trashed_allocated: u64,
    pub owner_reported: Option<u64>,
    pub observed_free_delta: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_delta: Option<SizeDelta>,
    pub hidden_count: usize,
}

/// High-level change or execution status for a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    Added,
    Removed,
    Changed,
    Unchanged,
    Skipped,
    Failed,
}

impl RowStatus {
    fn tag(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
            Self::Unchanged => "unchanged",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// Outcome recorded for a cleanup action row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupOutcome {
    Planned,
    Removed,
    Trashed,
    Unlinked,
    OwnerCompleted,
    Skipped,
    Failed,
    TimedOut,
    Cancelled,
}

impl CleanupOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Planned => "planned",
            Self::Trashed => "trashed",
            Self::Unlinked => "unlinked",
            Self::OwnerCompleted => "owner_completed",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Domain payload attached to a [`Row`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RowPayload {
    Diff {
        before: Size,
        after: Size,
        delta: SizeDelta,
    },
    Cleanup {
        logical: Option<u64>,
        allocated: Option<u64>,
        files: Option<u64>,
        shared_links: Option<u64>,
        unknown: bool,
        outcome: CleanupOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<String>,
    },
}

/// A single line item inside a [`Group`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub key: String,
    pub label: String,
    pub status: RowStatus,
    pub payload: RowPayload,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
}

impl Row {
    /// Whether this row represents a significant size change (`>= 8 KiB`).
    ///
    /// Cleanup rows are not evaluated against the diff significance threshold
    /// and return `false`.
    pub fn is_significant(&self) -> bool {
        match &self.payload {
            RowPayload::Diff { delta, .. } => delta.is_significant(),
            RowPayload::Cleanup { .. } => false,
        }
    }
}

/// A named section of related rows (for example, a cleanup scope or package family).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub label: String,
    pub rows: Vec<Row>,
    pub hidden_count: usize,
    pub total_delta: Option<SizeDelta>,
}

impl Group {
    /// Create an empty group.
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            rows: Vec::new(),
            hidden_count: 0,
            total_delta: None,
        }
    }
}

/// Generic versioned report model shared by human and JSON outputs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportModel {
    pub schema_version: u32,
    pub title: String,
    pub summary: Summary,
    pub groups: Vec<Group>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl ReportModel {
    /// Construct a new report stamped with [`REPORT_SCHEMA_VERSION`].
    pub fn new(title: impl Into<String>, summary: Summary) -> Self {
        Self {
            schema_version: REPORT_SCHEMA_VERSION,
            title: title.into(),
            summary,
            groups: Vec::new(),
            notes: Vec::new(),
        }
    }
}

mod render;

pub use render::{should_show_row, RenderOptions};

#[cfg(test)]
mod tests;
