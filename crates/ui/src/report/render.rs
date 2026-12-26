use super::*;

impl ReportModel {
    /// Return a filtered view of this model with hidden rows counted and a
    /// static note appended when any rows are hidden.
    ///
    /// No animation is ever performed for hidden rows.
    pub fn apply_filter(&self, opts: &RenderOptions) -> ReportModel {
        let mut groups = Vec::with_capacity(self.groups.len());
        let mut total_hidden = 0usize;

        for group in &self.groups {
            let mut visible_rows = Vec::with_capacity(group.rows.len());
            let mut hidden_here = group.hidden_count;

            for row in &group.rows {
                if should_show_row(row, opts) {
                    visible_rows.push(row.clone());
                } else {
                    hidden_here += 1;
                }
            }

            total_hidden += hidden_here;
            groups.push(Group {
                id: group.id.clone(),
                label: group.label.clone(),
                rows: visible_rows,
                hidden_count: hidden_here,
                total_delta: group.total_delta,
            });
        }

        let mut summary = self.summary.clone();
        summary.hidden_count = total_hidden;

        let mut notes = self.notes.clone();
        if total_hidden > 0 {
            let noun = if total_hidden == 1 { "row" } else { "rows" };
            notes.push(format!(
                "{total_hidden} {noun} hidden (pass {} to show them)",
                opts.show_hidden_flag
            ));
        }

        ReportModel {
            schema_version: self.schema_version,
            title: self.title.clone(),
            summary,
            groups,
            notes,
        }
    }

    /// Render the filtered model as sanitized plain text for human reading.
    pub fn render_human(&self, opts: &RenderOptions) -> String {
        self.apply_filter(opts).render_human_raw()
    }

    /// Render all rows as sanitized text without cloning or filtering the model.
    pub fn render_human_raw(&self) -> String {
        let mut out = String::new();

        let _ = writeln!(out, "{}", sanitize_terminal(&self.title));

        for group in &self.groups {
            if group.rows.is_empty() && group.hidden_count == 0 {
                continue;
            }
            let _ = write!(out, "\n[{}]", sanitize_terminal(&group.label));
            if let Some(delta) = group.total_delta {
                let _ = write!(out, " ({})", delta.format_human());
            }
            out.push('\n');

            for row in &group.rows {
                render_row_human(&mut out, row);
            }

            if group.hidden_count > 0 {
                let noun = if group.hidden_count == 1 {
                    "row"
                } else {
                    "rows"
                };
                let _ = writeln!(out, "  ... {} {noun} hidden", group.hidden_count);
            }
        }

        out.push_str("\nSummary:\n");
        let _ = writeln!(out, "  status: {}", sanitize_terminal(&self.summary.status));
        let _ = writeln!(
            out,
            "  removed_allocated: {}",
            human_bytes(self.summary.removed_allocated)
        );
        let _ = writeln!(
            out,
            "  trashed_allocated: {} (not freed)",
            human_bytes(self.summary.trashed_allocated)
        );
        if let Some(owner) = self.summary.owner_reported {
            let _ = writeln!(out, "  owner_reported: {}", human_bytes(owner));
        }
        if let Some(delta) = self.summary.observed_free_delta {
            let formatted = SizeDelta { bytes: delta }.format_human();
            let _ = writeln!(out, "  observed_free_delta: {formatted}");
        }
        if let Some(delta) = self.summary.total_delta {
            let _ = writeln!(out, "  total_delta: {}", delta.format_human());
        }

        for note in &self.notes {
            let _ = writeln!(out, "Note: {}", sanitize_terminal(note));
        }

        out
    }

    /// Serialize the filtered model as versioned pretty JSON.
    pub fn to_json(&self, opts: &RenderOptions) -> Result<String, serde_json::Error> {
        let filtered = self.apply_filter(opts);
        serde_json::to_string_pretty(&filtered)
    }

    /// Serialize the unfiltered model as versioned pretty JSON.
    pub fn to_json_raw(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Options controlling row visibility and hidden-row note wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderOptions {
    /// When `true`, show all rows regardless of `min_size_delta`.
    pub full: bool,
    /// Minimum absolute byte delta required to show unchanged-version diff rows.
    pub min_size_delta: u64,
    /// Flag name included in the static note when rows are hidden.
    pub show_hidden_flag: &'static str,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            full: false,
            min_size_delta: DEFAULT_MIN_SIZE_DELTA,
            show_hidden_flag: DEFAULT_SHOW_HIDDEN_FLAG,
        }
    }
}

/// Decide whether `row` is visible under `opts`.
///
/// Cleanup rows are always shown. Diff rows are shown when `opts.full` is set,
/// when their status is added/removed/skipped/failed, when their version
/// changed, or when `|delta| >= opts.min_size_delta`.
pub fn should_show_row(row: &Row, opts: &RenderOptions) -> bool {
    if opts.full {
        return true;
    }
    match &row.payload {
        RowPayload::Diff {
            before,
            after,
            delta,
        } => {
            if matches!(
                row.status,
                RowStatus::Added | RowStatus::Removed | RowStatus::Skipped | RowStatus::Failed
            ) {
                return true;
            }
            if before.version != after.version {
                return true;
            }
            delta.meets_min_delta(opts.min_size_delta)
        }
        RowPayload::Cleanup { .. } => true,
    }
}

fn render_row_human(out: &mut String, row: &Row) {
    let label = sanitize_terminal(&row.label);
    match &row.payload {
        RowPayload::Diff {
            before,
            after,
            delta,
        } => {
            let _ = write!(out, "  [{}] {label}", row.status.tag());
            if before.version != after.version {
                let b = before.version.as_deref().unwrap_or("-");
                let a = after.version.as_deref().unwrap_or("-");
                let _ = write!(
                    out,
                    " ({} -> {})",
                    sanitize_terminal(b),
                    sanitize_terminal(a)
                );
            }
            let _ = writeln!(out, " {}", delta.format_human());
        }
        RowPayload::Cleanup {
            allocated,
            logical,
            unknown,
            outcome,
            reason,
            ..
        } => {
            let size = if *unknown {
                "unknown".to_owned()
            } else if let Some(alloc) = allocated {
                human_bytes(*alloc)
            } else if let Some(log) = logical {
                format!("{} logical", human_bytes(*log))
            } else {
                "-".to_owned()
            };
            let _ = write!(out, "  [{}] {label} ({size})", outcome.as_str());
            if let Some(reason) = reason {
                let _ = write!(out, ": {}", sanitize_terminal(reason));
            }
            out.push('\n');
        }
    }
    for detail in &row.details {
        let _ = writeln!(out, "    {}", sanitize_terminal(detail));
    }
}
