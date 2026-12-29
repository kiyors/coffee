use super::*;
use crate::style::{glyph, Palette};
use crate::text::pad_to_width;

/// Maximum number of completed child actions shown per scope in tree mode.
const MAX_COMPLETED_PER_SCOPE: usize = 2;

/// Fixed bar width in terminal cells when space allows.
const BAR_WIDTH: usize = 12;

/// Align inline progress bars into a neat column when wide enough (matching `nh`/`rom`).
const ALIGN_BAR_WIDTH: usize = 64;

pub(super) fn write_clear_region(buf: &mut Vec<u8>, lines: u16) {
    if lines > 0 {
        let _ = buf.queue(MoveUp(lines));
    }
    let _ = buf.write_all(b"\r");
    let _ = buf.queue(Clear(ClearType::FromCursorDown));
}

/// Compose bounded, sanitized, plain-text lines for the current frame.
pub fn compose_frame_lines(
    model: &ProgressModel,
    now: SystemTime,
    mode: LiveMode,
    cols: u16,
    rows: u16,
) -> Vec<String> {
    compose_frame_lines_styled(model, now, mode, cols, rows, false)
}

/// Compose bounded, sanitized, width-fitted lines with optional `nh`/`rom`-style
/// box-drawing tree connectors, inline progress bars, colored glyphs, and a
/// pinned `Status` / `Elapsed` summary table.
pub fn compose_frame_lines_styled(
    model: &ProgressModel,
    now: SystemTime,
    mode: LiveMode,
    cols: u16,
    rows: u16,
    use_color: bool,
) -> Vec<String> {
    let width = cols as usize;
    let pal = Palette::new(use_color);

    match mode {
        LiveMode::Disabled => Vec::new(),
        LiveMode::SingleLine => {
            let (running, completed, waiting, failed, total) = status_counts(model);
            let title = sanitize_terminal(model.title());
            let marker = styled_marker(
                if failed > 0 {
                    TaskState::Failed
                } else if running > 0 || model.is_animating() {
                    TaskState::Running
                } else {
                    TaskState::Done
                },
                &pal,
            );
            let stats = format!(
                "{} {} {} {}",
                pal.yellow(&format!("{} {running}", glyph::RUN)),
                pal.green(&format!("{} {completed}", glyph::OK)),
                pal.blue(&format!("{} {waiting}", glyph::WAIT)),
                pal.dim(&format!("{} {total}", glyph::TOTAL)),
            );
            let elapsed = model
                .elapsed(now)
                .map(|d| {
                    format!(
                        " {}",
                        pal.dim(&format!("{} {}", glyph::TIME, format_duration(d)))
                    )
                })
                .unwrap_or_default();
            let fixed =
                crate::format::display_width(&stats) + crate::format::display_width(&elapsed) + 4;
            let label = truncate_to_width(&title, width.saturating_sub(fixed).max(6));
            vec![format!("{marker} {label} {stats}{elapsed}")]
        }
        LiveMode::Tree => {
            let max_lines = (rows.saturating_sub(1) as usize).max(1);
            let footer = if max_lines >= 4 {
                render_status_footer(model, now, width, &pal)
            } else {
                Vec::new()
            };
            let tree_budget = max_lines.saturating_sub(footer.len());
            let live_rows = model.live_rows(now, MAX_COMPLETED_PER_SCOPE);
            let mut out = Vec::with_capacity(live_rows.len().min(tree_budget) + footer.len());

            let visible_count = live_rows.len().min(tree_budget);
            let visible = &live_rows[..visible_count];
            for (idx, row) in visible.iter().enumerate() {
                let is_last_sibling = !visible[idx + 1..]
                    .iter()
                    .take_while(|next| next.depth >= row.depth)
                    .any(|next| next.depth == row.depth);
                let has_more_parent_sibling =
                    row.depth == 2 && visible[idx + 1..].iter().any(|next| next.depth == 1);
                out.push(format_live_row(
                    row,
                    width,
                    is_last_sibling,
                    has_more_parent_sibling,
                    &pal,
                ));
            }
            if live_rows.len() > visible_count && !out.is_empty() {
                let hidden = live_rows.len() - visible_count;
                let msg = format!("... {hidden} more");
                out.pop();
                out.push(pal.dim(&truncate_to_width(&msg, width)));
            }
            out.extend(footer);
            out
        }
    }
}

fn status_counts(model: &ProgressModel) -> (usize, usize, usize, usize, usize) {
    let tasks = model.tasks();
    let has_scopes = tasks
        .iter()
        .any(|t| !t.children.is_empty() || t.parent.is_some());
    let mut running = 0usize;
    let mut finished = 0usize;
    let mut failed = 0usize;
    let mut seen_leaf = 0usize;
    let mut scope_total = 0usize;
    let mut max_leaf_total = 0usize;

    for task in tasks {
        if has_scopes && task.parent.is_none() {
            if let Some(t) = task.progress.and_then(|p| p.total) {
                scope_total += t as usize;
            }
            continue;
        }
        seen_leaf += 1;
        if let Some(t) = task.progress.and_then(|p| p.total) {
            max_leaf_total = max_leaf_total.max(t as usize);
        }
        match task.state {
            TaskState::Running => running += 1,
            TaskState::Done | TaskState::Skipped | TaskState::Cancelled => finished += 1,
            TaskState::Failed => {
                finished += 1;
                failed += 1;
            }
            TaskState::Pending => {}
        }
    }

    let total = if has_scopes {
        seen_leaf.max(scope_total)
    } else {
        seen_leaf.max(max_leaf_total)
    };
    let waiting = total.saturating_sub(running + finished);
    (running, finished, waiting, failed, total)
}

fn render_status_footer(
    model: &ProgressModel,
    now: SystemTime,
    width: usize,
    pal: &Palette,
) -> Vec<String> {
    let (running, completed, waiting, failed, total) = status_counts(model);
    let elapsed = format_duration(model.elapsed(now).unwrap_or(Duration::ZERO));

    let header_plain = format!(
        "┌ {:<9} {:<9} {:<10} {:<8} {}",
        "Status", "Running", "Completed", "Waiting", "Total"
    );
    if crate::format::display_width(&header_plain) > width {
        let compact = format!(
            "{} {} {} {}  {}",
            pal.yellow(&format!("{} {running}", glyph::RUN)),
            pal.green(&format!("{} {completed}", glyph::OK)),
            pal.blue(&format!("{} {waiting}", glyph::WAIT)),
            pal.dim(&format!("{} {total}", glyph::TOTAL)),
            pal.dim(&format!("{} {elapsed}", glyph::TIME)),
        );
        return vec![compact];
    }

    let c_running = pad_to_width(&format!("{} {running}", glyph::RUN), 9);
    let c_completed = pad_to_width(&format!("{} {completed}", glyph::OK), 10);
    let c_waiting = pad_to_width(&format!("{} {waiting}", glyph::WAIT), 8);
    let c_total = format!("{} {total}", glyph::TOTAL);
    let row_label = if failed > 0 { "Tasks*" } else { "Tasks" };

    let header = format!(
        "{} {:<9} {} {} {} {}",
        pal.dim("┌"),
        "Status",
        pal.yellow(&format!("{:<9}", "Running")),
        pal.green(&format!("{:<10}", "Completed")),
        pal.blue(&format!("{:<8}", "Waiting")),
        pal.dim("Total"),
    );
    let counts = format!(
        "{} {:<9} {} {} {} {}",
        pal.dim("│"),
        row_label,
        if running > 0 {
            pal.yellow(&c_running)
        } else {
            pal.dim(&c_running)
        },
        if failed > 0 {
            pal.red(&c_completed)
        } else if completed > 0 {
            pal.green(&c_completed)
        } else {
            pal.dim(&c_completed)
        },
        if waiting > 0 {
            pal.blue(&c_waiting)
        } else {
            pal.dim(&c_waiting)
        },
        pal.dim(&c_total),
    );
    let time_line = format!(
        "{} {:<9} {}",
        pal.dim("└"),
        "Elapsed",
        pal.dim(&format!("{} {elapsed}", glyph::TIME))
    );
    vec![header, counts, time_line]
}

fn format_live_row(
    row: &LiveRow,
    width: usize,
    is_last: bool,
    has_more_parent_sibling: bool,
    pal: &Palette,
) -> String {
    let prefix = match row.depth {
        0 => String::new(),
        1 => pal.dim(if is_last { "└─ " } else { "├─ " }),
        _ => {
            let rail = if has_more_parent_sibling {
                "│  "
            } else {
                "   "
            };
            let branch = if is_last { "└─ " } else { "├─ " };
            format!("{}{}", pal.dim(rail), pal.dim(branch))
        }
    };
    let marker = styled_marker(row.state, pal);

    let mut suffix = String::new();
    if let Some(progress) = row.progress {
        suffix.push_str(&format_progress(
            progress,
            row.state,
            pal,
            width >= ALIGN_BAR_WIDTH,
        ));
    }
    if let Some(eta) = row.eta {
        if !suffix.is_empty() {
            suffix.push(' ');
        }
        suffix.push_str(&pal.dim(&format!("⏱ {}", format_duration(eta))));
    } else if let Some(elapsed) = row.elapsed {
        if row.depth == 0 || elapsed.as_secs() > 0 {
            if !suffix.is_empty() {
                suffix.push(' ');
            }
            suffix.push_str(&pal.dim(&format!("⏱ {}", format_duration(elapsed))));
        }
    }
    if row.aggregated_hidden > 0 {
        if !suffix.is_empty() {
            suffix.push(' ');
        }
        suffix.push_str(&pal.dim(&format!("(+{} more)", row.aggregated_hidden)));
    }
    if let Some(detail) = &row.detail {
        if !suffix.is_empty() {
            suffix.push(' ');
        }
        suffix.push_str(&pal.dim(&sanitize_terminal(detail)));
    }

    let head_fixed =
        crate::format::display_width(&prefix) + crate::format::display_width(&marker) + 1;
    let suffix_width = crate::format::display_width(&suffix);
    let label_raw = sanitize_terminal(&row.label);
    let max_label_budget = width
        .saturating_sub(
            head_fixed
                + if suffix_width > 0 {
                    suffix_width + 1
                } else {
                    0
                },
        )
        .max(4);
    let label_fit = truncate_to_width(&label_raw, max_label_budget);
    let label_width = crate::format::display_width(&label_fit);
    let label = if row.depth == 0 {
        pal.bold(&label_fit)
    } else if row.state == TaskState::Done {
        pal.dim(&label_fit)
    } else {
        label_fit
    };

    if suffix.is_empty() {
        return format!("{prefix}{marker} {label}");
    }

    // Align progress bars and durations into a neat column on wide terminals.
    let gap = if row.depth > 0 && width >= ALIGN_BAR_WIDTH && row.progress.is_some() {
        let target_col = (width / 2).clamp(24, 38);
        let cur_col = head_fixed + label_width;
        let max_gap = width.saturating_sub(cur_col + suffix_width).max(1);
        target_col.saturating_sub(cur_col).max(2).min(max_gap)
    } else {
        1
    };

    format!("{prefix}{marker} {label}{}{suffix}", " ".repeat(gap))
}

fn styled_marker(state: TaskState, pal: &Palette) -> String {
    match state {
        TaskState::Done => pal.green(glyph::OK),
        TaskState::Skipped => pal.yellow(glyph::SKIP),
        TaskState::Failed => pal.red(glyph::FAIL),
        TaskState::Cancelled => pal.yellow(glyph::CANCEL),
        TaskState::Pending => pal.blue(glyph::WAIT),
        TaskState::Running => pal.yellow(glyph::RUN),
    }
}

fn format_progress(progress: Progress, state: TaskState, pal: &Palette, with_bar: bool) -> String {
    let unit = match progress.unit {
        ProgressUnit::Items => "items",
        ProgressUnit::Bytes => "B",
        ProgressUnit::Steps => "steps",
    };
    match progress.total {
        Some(total) => {
            if let Some(frac) = progress.fraction() {
                let text = format!("{}/{total} {unit} ({:.0}%)", progress.current, frac * 100.0);
                if with_bar {
                    let fill_sgr = if state == TaskState::Done { "32" } else { "33" };
                    format!("{} {text}", pal.bar(frac, BAR_WIDTH, fill_sgr))
                } else {
                    text
                }
            } else {
                format!("{}/{total} {unit}", progress.current)
            }
        }
        None => format!("{} {unit}", progress.current),
    }
}

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub(super) fn current_task_lines(
    model: &ProgressModel,
    now: SystemTime,
    cols: u16,
    color: bool,
) -> Vec<String> {
    // A scanner may start a later scope while a numbered batch is running.
    // Prefer the most recent numbered action, then the scan if waiting.
    let Some(active) = model
        .tasks()
        .iter()
        .filter(|t| t.state == TaskState::Running)
        .max_by_key(|t| t.progress.is_some())
    else {
        return Vec::new();
    };
    let pal = Palette::new(color);
    let spinner = pal.cyan(model.spinner_frame(now).unwrap_or(glyph::RUN));
    let elapsed = model.elapsed(now).unwrap_or_default();
    let mut suffix = String::new();
    if cols >= 54 {
        // An action is in progress, so its ordinal is not a completion percentage.
        let tick = elapsed.as_millis() / FRAME_INTERVAL.as_millis();
        let pos = (tick % 18).abs_diff(9) as usize;
        let bar = format!("{}━━━{}", "─".repeat(pos), "─".repeat(9 - pos));
        suffix.push_str(&format!("  {bar}"));
    }
    if cols >= 38 {
        if let Some(Progress {
            current,
            total: Some(total),
            ..
        }) = active.progress
        {
            if total > 1 && current > 0 {
                suffix.push_str(&format!("  {current}/{total}"));
            }
        }
    }
    suffix.push_str(&format!("  {}", format_duration(elapsed)));
    let width = usize::from(cols).saturating_sub(3 + crate::format::display_width(&suffix));
    let label = truncate_to_width(&sanitize_terminal(&active.label), width);
    vec![format!("{spinner} {label}{}", pal.cyan(&suffix))]
}
