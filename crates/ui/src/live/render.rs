use super::*;

/// Maximum number of completed child actions shown per scope in tree mode.
const MAX_COMPLETED_PER_SCOPE: usize = 2;

pub(super) fn write_clear_region(buf: &mut Vec<u8>, lines: u16) {
    if lines > 0 {
        let _ = buf.queue(MoveUp(lines));
    }
    let _ = buf.write_all(b"\r");
    let _ = buf.queue(Clear(ClearType::FromCursorDown));
}

/// Compose bounded, sanitized, width-truncated lines for the current frame.
pub fn compose_frame_lines(
    model: &ProgressModel,
    now: SystemTime,
    mode: LiveMode,
    cols: u16,
    rows: u16,
) -> Vec<String> {
    let width = cols as usize;
    let spinner = model.spinner_frame(now);

    match mode {
        LiveMode::Disabled => Vec::new(),
        LiveMode::SingleLine => {
            let title = sanitize_terminal(model.title());
            let counters = model.counters();
            let prefix = spinner.map_or_else(String::new, |s| format!("{s} "));
            let line = format!(
                "{prefix}{title} ({}/{} done, {} running)",
                counters.tasks_finished(),
                counters.tasks_total,
                counters.tasks_running
            );
            vec![truncate_to_width(&line, width)]
        }
        LiveMode::Tree => {
            let max_lines = (rows.saturating_sub(1) as usize).max(1);
            let live_rows = model.live_rows(now, MAX_COMPLETED_PER_SCOPE);
            let mut out = Vec::with_capacity(live_rows.len().min(max_lines));
            for row in live_rows.into_iter().take(max_lines) {
                out.push(truncate_to_width(&format_live_row(&row, spinner), width));
            }
            out
        }
    }
}

fn format_live_row(row: &LiveRow, spinner: Option<&str>) -> String {
    let indent = "  ".repeat(row.depth);
    let marker = match (row.animating, row.state, spinner) {
        (true, _, Some(frame)) => frame,
        (_, TaskState::Done, _) => "✓",
        (_, TaskState::Skipped, _) => "-",
        (_, TaskState::Failed, _) => "✗",
        (_, TaskState::Cancelled, _) => "!",
        (_, TaskState::Pending, _) => "·",
        (_, TaskState::Running, _) => "·",
    };

    let mut line = format!("{indent}{marker} {}", sanitize_terminal(&row.label));

    if let Some(progress) = row.progress {
        line.push(' ');
        line.push_str(&format_progress(progress));
    }

    if let Some(eta) = row.eta {
        line.push_str(&format!(" eta {}s", eta.as_secs()));
    } else if let Some(elapsed) = row.elapsed {
        line.push_str(&format!(" ({}s)", elapsed.as_secs()));
    }

    if row.aggregated_hidden > 0 {
        line.push_str(&format!(" (+{} more)", row.aggregated_hidden));
    }

    if let Some(detail) = &row.detail {
        line.push_str(": ");
        line.push_str(&sanitize_terminal(detail));
    }

    line
}

fn format_progress(progress: Progress) -> String {
    let unit = match progress.unit {
        ProgressUnit::Items => "items",
        ProgressUnit::Bytes => "B",
        ProgressUnit::Steps => "steps",
    };
    match progress.total {
        Some(total) => {
            if let Some(frac) = progress.fraction() {
                format!("{}/{total} {unit} ({:.0}%)", progress.current, frac * 100.0)
            } else {
                format!("{}/{total} {unit}", progress.current)
            }
        }
        None => format!("{} {unit}", progress.current),
    }
}
