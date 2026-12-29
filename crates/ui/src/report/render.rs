use super::*;
use crate::style::Palette;

fn format_delta_styled(delta: SizeDelta, pal: Palette) -> String {
    let text = delta.format_human();
    if delta.bytes > 0 {
        pal.green(&text)
    } else if delta.bytes < 0 {
        pal.red(&text)
    } else {
        pal.dim(&text)
    }
}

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
        self.render_human_colored(false)
    }

    /// Render all rows as sanitized text, optionally applying ANSI styling.
    ///
    /// Uses explicit SGR sequences so color output is independent of process-global
    /// state and callers stay responsible for honoring TTY, `NO_COLOR`, and flags.
    pub fn render_human_colored(&self, use_color: bool) -> String {
        self.render_with_preview(use_color, None)
    }

    /// Dry runs have a measured plan and no execution outcomes.
    pub fn render_with_preview(&self, use_color: bool, planned: Option<(u64, bool)>) -> String {
        let pal = Palette::new(use_color);
        let mut out = String::new();
        let title = sanitize_terminal(&self.title);
        let _ = writeln!(out, "{}", pal.bold(&title));

        for group in &self.groups {
            if group.rows.is_empty() && group.hidden_count == 0 {
                continue;
            }
            let header = format!("[{}]", sanitize_terminal(&group.label));
            let _ = write!(out, "\n{}", pal.bold_cyan(&header));
            if let Some(delta) = group.total_delta {
                let _ = write!(out, " ({})", format_delta_styled(delta, pal));
            }
            out.push('\n');

            for row in &group.rows {
                render_row_human(&mut out, row, pal);
            }

            if group.hidden_count > 0 {
                let noun = if group.hidden_count == 1 {
                    "row"
                } else {
                    "rows"
                };
                let _ = writeln!(
                    out,
                    "  {}",
                    pal.dim(&format!("... {} {noun} hidden", group.hidden_count))
                );
            }
        }

        let _ = writeln!(out, "\n{}", pal.bold("Summary:"));
        let status = sanitize_terminal(&self.summary.status);
        let status_styled = match self.summary.status.as_str() {
            "complete" => pal.green(&status),
            "partial" | "cancelled" => pal.yellow(&status),
            "refused" | "error" => pal.red(&status),
            _ => status,
        };
        let _ = writeln!(out, "  status: {status_styled}");
        if let Some((bytes, unknown)) = planned {
            let size = match (bytes, unknown) {
                (0, true) => "unmeasured".to_owned(),
                (_, true) => format!("{} + unmeasured actions", human_bytes(bytes)),
                _ => human_bytes(bytes),
            };
            let _ = writeln!(out, "  Planned allocation: {}", pal.bold_cyan(&size));
        } else {
            let removed_text = human_bytes(self.summary.removed_allocated);
            let removed_styled = if self.summary.removed_allocated > 0 {
                pal.green(&removed_text)
            } else {
                pal.dim(&removed_text)
            };
            let _ = writeln!(out, "  removed_allocated: {removed_styled}");
            let trashed_text = human_bytes(self.summary.trashed_allocated);
            let trashed_styled = if self.summary.trashed_allocated > 0 {
                pal.yellow(&trashed_text)
            } else {
                pal.dim(&trashed_text)
            };
            let _ = writeln!(out, "  trashed_allocated: {trashed_styled} (not freed)");
        }
        if let Some(owner) = self.summary.owner_reported {
            let _ = writeln!(out, "  owner_reported: {}", human_bytes(owner));
        }
        if let Some(delta) = self.summary.observed_free_delta {
            let formatted = format_delta_styled(SizeDelta { bytes: delta }, pal);
            let _ = writeln!(out, "  observed_free_delta: {formatted}");
        }
        if let Some(delta) = self.summary.total_delta {
            let _ = writeln!(out, "  total_delta: {}", format_delta_styled(delta, pal));
        }

        for note in &self.notes {
            let note = sanitize_terminal(note);
            let _ = writeln!(out, "{}", pal.dim(&format!("Note: {note}")));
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

fn render_row_human(out: &mut String, row: &Row, pal: Palette) {
    let label = sanitize_terminal(&row.label);
    match &row.payload {
        RowPayload::Diff {
            before,
            after,
            delta,
        } => {
            let tag = format!("[{}]", row.status.tag());
            let tag_styled = match row.status {
                RowStatus::Added => pal.green(&tag),
                RowStatus::Removed | RowStatus::Failed => pal.red(&tag),
                RowStatus::Skipped => pal.yellow(&tag),
                _ => pal.dim(&tag),
            };
            let _ = write!(out, "  {tag_styled} {label}");
            if before.version != after.version {
                let b = before.version.as_deref().unwrap_or("-");
                let a = after.version.as_deref().unwrap_or("-");
                let ver = format!("({} -> {})", sanitize_terminal(b), sanitize_terminal(a));
                let _ = write!(out, " {}", pal.dim(&ver));
            }
            let _ = writeln!(out, " {}", format_delta_styled(*delta, pal));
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
                "size unknown".to_owned()
            } else if let Some(alloc) = allocated {
                human_bytes(*alloc)
            } else if let Some(log) = logical {
                format!("{} logical", human_bytes(*log))
            } else {
                "-".to_owned()
            };
            let tag = format!("[{}]", outcome.as_str());
            let tag_styled = match outcome {
                CleanupOutcome::Planned => pal.cyan(&tag),
                CleanupOutcome::Removed
                | CleanupOutcome::Trashed
                | CleanupOutcome::Unlinked
                | CleanupOutcome::OwnerCompleted => pal.green(&tag),
                CleanupOutcome::Skipped | CleanupOutcome::Cancelled => pal.yellow(&tag),
                CleanupOutcome::Failed | CleanupOutcome::TimedOut => pal.red(&tag),
            };
            let _ = write!(out, "  {tag_styled} {label}");
            if size != "-" {
                let _ = write!(out, " {}", pal.dim(&format!("({size})")));
            }
            if let Some(reason) = reason {
                let _ = write!(
                    out,
                    "{}",
                    pal.dim(&format!(": {}", sanitize_terminal(reason)))
                );
            }
            out.push('\n');
        }
    }
    for detail in &row.details {
        let detail = sanitize_terminal(detail);
        let _ = writeln!(out, "    {}", pal.dim(&detail));
    }
}
