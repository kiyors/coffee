use super::*;
use crate::progress::{LiveRow, Progress, ProgressModel, ProgressUnit, TaskState};
use crate::style::{glyph, Palette};
use crate::text::{display_width, sanitize_terminal, truncate_to_width};
use std::time::{Duration, SystemTime};
use unicode_width::UnicodeWidthChar;

/// Maximum number of completed child actions shown per scope in tree mode.
const MAX_COMPLETED_PER_SCOPE: usize = 2;

/// Fixed bar width in terminal cells when space allows (matching `rom`).
const BAR_WIDTH: usize = 28;

/// Smallest bar width worth reserving a column for.
const MIN_BAR_WIDTH: usize = 8;

/// Preferred name column width before the bar column.
const NAME_WIDTH: usize = 44;

/// Smallest name width a row with a bar must keep.
const MIN_NAME_WIDTH: usize = 12;

/// Width the status column is capped at when sizing the bar column.
const STATUS_WIDTH: usize = 24;

/// Braille spinner frame used when the model is not animating.
const IDLE_SPINNER: &str = "⢹";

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
/// pinned `Status` / `Elapsed` summary box.
pub fn compose_frame_lines_styled(
    model: &ProgressModel,
    now: SystemTime,
    mode: LiveMode,
    cols: u16,
    rows: u16,
    use_color: bool,
) -> Vec<String> {
    compose_frame_lines_with_min_height(model, now, mode, cols, rows, use_color, 0)
}

/// Compose a frame, keeping at least `min_height` rows while a tree is visible.
///
/// The driver passes the previous frame's line count so a shrinking tree keeps
/// its trunk down to the status box instead of jumping upward.
pub(super) fn compose_frame_lines_with_min_height(
    model: &ProgressModel,
    now: SystemTime,
    mode: LiveMode,
    cols: u16,
    rows: u16,
    use_color: bool,
    min_height: u16,
) -> Vec<String> {
    let pal = Palette::new(use_color);
    match mode {
        LiveMode::Disabled => Vec::new(),
        LiveMode::SingleLine => compose_single_line(model, now, usize::from(cols), &pal),
        LiveMode::Tree => compose_tree(model, now, cols, rows, min_height, &pal),
    }
}

/// Semantic tone for a styled span; ANSI escapes are added only at render time
/// so width calculations never have to strip them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
    Blue,
    BoldRed,
}

impl Tone {
    fn apply(self, pal: &Palette, text: &str) -> String {
        match self {
            Self::Plain => text.to_owned(),
            Self::Bold => pal.bold(text),
            Self::Dim => pal.dim(text),
            Self::Red => pal.red(text),
            Self::Green => pal.green(text),
            Self::Yellow => pal.yellow(text),
            Self::Blue => pal.blue(text),
            Self::BoldRed => pal.bold_red(text),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    text: String,
    tone: Tone,
}

impl Span {
    fn width(&self) -> usize {
        display_width(&self.text)
    }
}

fn span(text: impl Into<String>, tone: Tone) -> Span {
    Span {
        text: text.into(),
        tone,
    }
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

fn char_width(ch: char) -> usize {
    ch.width().unwrap_or(0)
}

fn truncate_text(value: &str, width: usize) -> String {
    let mut result = String::new();
    let mut remaining = width;
    for ch in value.chars() {
        let w = char_width(ch);
        if w > remaining {
            break;
        }
        result.push(ch);
        remaining -= w;
    }
    result
}

/// Shorten `value` to `width` by cutting its middle, keeping the tail (often a
/// store hash or path suffix) readable.
fn truncate_middle(value: &str, width: usize) -> String {
    if display_width(value) <= width {
        return value.to_owned();
    }
    if width < 8 {
        return truncate_text(value, width);
    }
    let tail_width = (width / 3).min(12);
    let head = truncate_text(value, width - tail_width - 1);
    let mut tail = Vec::new();
    let mut remaining = tail_width;
    for ch in value.chars().rev() {
        let w = char_width(ch);
        if w > remaining {
            break;
        }
        tail.push(ch);
        remaining -= w;
    }
    format!("{head}…{}", tail.into_iter().rev().collect::<String>())
}

fn fit_line(spans: Vec<Span>, width: usize) -> Vec<Span> {
    let mut remaining = width;
    let mut result = Vec::new();
    for span in spans {
        if remaining == 0 {
            break;
        }
        let mut text = String::new();
        for ch in span.text.chars() {
            let w = char_width(ch);
            if w > remaining {
                break;
            }
            text.push(ch);
            remaining -= w;
        }
        if !text.is_empty() {
            result.push(Span {
                text,
                tone: span.tone,
            });
        }
    }
    result
}

fn render_line(spans: &[Span], pal: &Palette) -> String {
    let mut out = String::new();
    for span in spans {
        out.push_str(&span.tone.apply(pal, &span.text));
    }
    out
}

fn compose_single_line(
    model: &ProgressModel,
    now: SystemTime,
    width: usize,
    pal: &Palette,
) -> Vec<String> {
    let (running, completed, waiting, failed, total) = status_counts(model);
    let title = sanitize_terminal(model.title());
    let state = if failed > 0 {
        TaskState::Failed
    } else if running > 0 || model.is_animating() {
        TaskState::Running
    } else {
        TaskState::Done
    };
    let mut tail = vec![
        span(format!("{} {running}", glyph::RUN), Tone::Yellow),
        span(" ", Tone::Plain),
        span(format!("{} {completed}", glyph::OK), Tone::Green),
        span(" ", Tone::Plain),
        span(format!("{} {waiting}", glyph::WAIT), Tone::Blue),
    ];
    if failed > 0 {
        tail.push(span(" ", Tone::Plain));
        tail.push(span(format!("{} {failed}", glyph::FAIL), Tone::Red));
    }
    tail.push(span(" ", Tone::Plain));
    tail.push(span(format!("{} {total}", glyph::TOTAL), Tone::Dim));
    if let Some(elapsed) = model.elapsed(now) {
        tail.push(span(" ", Tone::Plain));
        tail.push(span(
            format!("{} {}", glyph::TIME, format_duration(elapsed)),
            Tone::Dim,
        ));
    }
    let tail_width = spans_width(&tail);
    // Marker, gap after marker, and gap before the summary tail.
    let label_room = width.saturating_sub(3 + tail_width);
    let label = truncate_to_width(&title, label_room);
    let mut spans = vec![
        marker_span(state, model, now),
        span(" ", Tone::Plain),
        span(label, Tone::Plain),
        span(" ", Tone::Plain),
    ];
    spans.extend(tail);
    let fitted = fit_line(spans, width);
    vec![render_line(&fitted, pal)]
}

/// Count leaf tasks (tasks with no children) so scope containers do not
/// double-count and the footer's total matches the work rows.
fn status_counts(model: &ProgressModel) -> (usize, usize, usize, usize, usize) {
    let mut running = 0usize;
    let mut finished = 0usize;
    let mut failed = 0usize;
    let mut total = 0usize;

    for task in model.tasks() {
        if !task.children.is_empty() {
            continue;
        }
        total += 1;
        match task.state {
            TaskState::Running => running += 1,
            TaskState::Done | TaskState::Skipped | TaskState::Cancelled => finished += 1,
            TaskState::Failed => failed += 1,
            TaskState::Pending => {}
        }
    }

    let waiting = total.saturating_sub(running + finished + failed);
    (running, finished, waiting, failed, total)
}

#[derive(Debug, Clone)]
struct Branch {
    /// For each ancestor level, whether that ancestor has later siblings.
    ancestors: Vec<bool>,
    last: bool,
}

/// Draws a row's connectors for a downward-growing tree.
///
/// The root level always keeps its trunk open because the status box below
/// continues it.
fn connectors(branch: &Branch) -> Vec<Span> {
    let mut spans = branch
        .ancestors
        .iter()
        .enumerate()
        .map(|(depth, &more)| {
            let open = more || depth == 0;
            span(if open { "│  " } else { "   " }, Tone::Dim)
        })
        .collect::<Vec<_>>();
    let depth = branch.ancestors.len();
    let open = !branch.last || depth == 0;
    spans.push(span(if open { "├─ " } else { "╰─ " }, Tone::Dim));
    spans
}

#[derive(Debug, Clone, Copy)]
enum Bar {
    Progress { current: u64, total: u64 },
    Busy { elapsed: Duration },
}

#[derive(Debug, Clone)]
struct TreeCell {
    branch: Branch,
    lead: Vec<Span>,
    name: String,
    color: Tone,
    bar: Option<Bar>,
    status: Vec<Span>,
}

fn compose_tree(
    model: &ProgressModel,
    now: SystemTime,
    cols: u16,
    rows: u16,
    min_height: u16,
    pal: &Palette,
) -> Vec<String> {
    let width = usize::from(cols);
    // Leave the last physical row free so the final newline never scrolls.
    let max_lines = (usize::from(rows.saturating_sub(1))).max(1);
    let footer = render_status_footer(model, now, width);
    let live_rows = model.live_rows(now, MAX_COMPLETED_PER_SCOPE);
    let (mut footer, graph_budget) = tree_layout(footer, live_rows.len(), max_lines);
    let mut lines = render_tree_lines(model, &live_rows, now, graph_budget, width);

    let short = usize::from(min_height)
        .min(max_lines)
        .saturating_sub(lines.len() + footer.len());
    if !lines.is_empty() {
        lines.extend((0..short).map(|_| vec![span("│", Tone::Dim)]));
    }
    if lines.is_empty() {
        // With no tree above it, the box closes off its own top.
        if let Some(corner) = footer.first_mut().and_then(|line| line.first_mut()) {
            corner.text = match corner.text.as_str() {
                "┢━ " => "┏━ ",
                "┕━ " | "┗━ " => "╺━ ",
                other => other,
            }
            .to_owned();
        }
    }
    lines.extend(footer);
    lines.iter().map(|line| render_line(line, pal)).collect()
}

fn tree_layout(
    mut footer: Vec<Vec<Span>>,
    graph_lines: usize,
    maximum: usize,
) -> (Vec<Vec<Span>>, usize) {
    let minimum_graph = graph_lines.min(2).min(maximum);
    let footer_max = maximum.saturating_sub(minimum_graph);
    if footer.len() > footer_max {
        if footer_max == 0 {
            footer.clear();
        } else {
            let elapsed = footer.pop().expect("footer is non-empty");
            footer.truncate(footer_max - 1);
            footer.push(elapsed);
        }
    }
    let graph_limit = (maximum.saturating_mul(2) / 3).max(1);
    let graph_budget = graph_limit.min(maximum.saturating_sub(footer.len()));
    (footer, graph_budget)
}

fn select_rows(rows: &[LiveRow], limit: usize) -> Vec<bool> {
    let mut selected = vec![false; rows.len()];
    let mut remaining = limit.min(rows.len());
    for (index, row) in rows.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        if row.animating {
            selected[index] = true;
            remaining -= 1;
        }
    }
    for slot in selected.iter_mut() {
        if remaining == 0 {
            break;
        }
        if !*slot {
            *slot = true;
            remaining -= 1;
        }
    }
    selected
}

fn render_tree_lines(
    model: &ProgressModel,
    live_rows: &[LiveRow],
    now: SystemTime,
    budget: usize,
    width: usize,
) -> Vec<Vec<Span>> {
    if budget == 0 || live_rows.is_empty() {
        return Vec::new();
    }
    let truncated = live_rows.len() > budget;
    let limit = if truncated {
        budget.saturating_sub(1)
    } else {
        budget
    };
    let selected = select_rows(live_rows, limit);
    let indices = (0..live_rows.len())
        .filter(|&index| selected[index])
        .collect::<Vec<_>>();

    // Whether each selected row is the last sibling in its depth group.
    let mut last = vec![true; indices.len()];
    for (position, &row_index) in indices.iter().enumerate() {
        let depth = live_rows[row_index].depth;
        let next_depth = indices[position + 1..]
            .iter()
            .map(|&next_index| live_rows[next_index].depth)
            .find(|&next_depth| next_depth <= depth);
        last[position] = next_depth != Some(depth);
    }

    let mut cells = Vec::with_capacity(indices.len() + usize::from(truncated));
    // Path of (depth, selected position) for the ancestors of the next row.
    let mut path: Vec<(usize, usize)> = Vec::new();
    for (position, &row_index) in indices.iter().enumerate() {
        let row = &live_rows[row_index];
        while let Some(&(depth, _)) = path.last() {
            if depth >= row.depth {
                path.pop();
            } else {
                break;
            }
        }
        let ancestors = (0..row.depth)
            .map(|level| {
                path.iter()
                    .rev()
                    .find(|&&(depth, _)| depth == level)
                    .is_some_and(|&(_, pos)| !last[pos])
            })
            .collect();

        let sanitized = sanitize_terminal(&row.label);
        let color = if row.depth == 0 {
            if row.state == TaskState::Failed {
                Tone::BoldRed
            } else {
                Tone::Bold
            }
        } else if row.state == TaskState::Failed {
            Tone::Red
        } else if matches!(
            row.state,
            TaskState::Done | TaskState::Skipped | TaskState::Cancelled
        ) {
            Tone::Dim
        } else {
            Tone::Plain
        };

        let lead = vec![marker_span(row.state, model, now), span(" ", Tone::Plain)];
        let status = row_status_spans(row);
        let bar = if row.state == TaskState::Running {
            Some(match row.progress {
                Some(progress) if progress.total.is_some() && progress.fraction().is_some() => {
                    Bar::Progress {
                        current: progress.current,
                        total: progress.total.unwrap_or(1),
                    }
                }
                _ => Bar::Busy {
                    elapsed: row.elapsed.unwrap_or(Duration::ZERO),
                },
            })
        } else {
            None
        };

        cells.push(TreeCell {
            branch: Branch {
                ancestors,
                last: last[position],
            },
            lead,
            name: sanitized,
            color,
            bar,
            status,
        });
        path.push((row.depth, position));
    }

    if truncated {
        let hidden = live_rows.len() - indices.len();
        let active = live_rows
            .iter()
            .enumerate()
            .filter(|(index, row)| !selected[*index] && row.animating)
            .count()
            .min(hidden);
        let label = match (active, hidden - active) {
            (0, rest) => format!("… {rest} more"),
            (active, 0) => format!("… {active} active"),
            (active, rest) => format!("… {active} active, {rest} more"),
        };
        cells.push(TreeCell {
            branch: Branch {
                ancestors: Vec::new(),
                last: true,
            },
            lead: Vec::new(),
            name: label,
            color: Tone::Dim,
            bar: None,
            status: Vec::new(),
        });
    }

    let mut lines = lay_out(cells, width);
    if let Some(corner) = lines.first_mut().and_then(|line| line.first_mut()) {
        if corner.text == "├─ " {
            corner.text = "╭─ ".to_owned();
        }
    }
    lines
}

fn marker_span(state: TaskState, model: &ProgressModel, now: SystemTime) -> Span {
    match state {
        TaskState::Done => span(glyph::OK, Tone::Green),
        TaskState::Skipped => span(glyph::SKIP, Tone::Yellow),
        TaskState::Failed => span(glyph::FAIL, Tone::Red),
        TaskState::Cancelled => span(glyph::CANCEL, Tone::Yellow),
        TaskState::Pending => span(glyph::WAIT, Tone::Blue),
        TaskState::Running => span(model.spinner_frame(now).unwrap_or(IDLE_SPINNER), Tone::Blue),
    }
}

fn row_status_spans(row: &LiveRow) -> Vec<Span> {
    let mut status = Vec::new();
    if let Some(progress) = row.progress {
        status.push(span(format!("  {}", progress_text(progress)), Tone::Dim));
    }
    if let Some(eta) = row.eta {
        status.push(span(
            format!("  {} {}", glyph::TIME, format_duration(eta)),
            Tone::Dim,
        ));
    } else if let Some(elapsed) = row.elapsed {
        if row.depth == 0 || elapsed.as_secs() > 0 {
            status.push(span(
                format!("  {} {}", glyph::TIME, format_duration(elapsed)),
                Tone::Dim,
            ));
        }
    }
    if row.aggregated_hidden > 0 {
        status.push(span(
            format!("  (+{} more)", row.aggregated_hidden),
            Tone::Dim,
        ));
    }
    if let Some(detail) = &row.detail {
        let detail = sanitize_terminal(detail);
        if !detail.is_empty() {
            status.push(span(format!("  {detail}"), Tone::Dim));
        }
    }
    status
}

fn progress_text(progress: Progress) -> String {
    let unit = match progress.unit {
        ProgressUnit::Items => "items",
        ProgressUnit::Bytes => "B",
        ProgressUnit::Steps => "steps",
    };
    match progress.total {
        Some(total) => {
            if let Some(frac) = progress.fraction() {
                format!(
                    "{}/{} {} ({:.0}%)",
                    progress.current,
                    total,
                    unit,
                    frac * 100.0
                )
            } else {
                format!("{}/{} {}", progress.current, total, unit)
            }
        }
        None => format!("{} {}", progress.current, unit),
    }
}

/// Lines rows up in columns: connectors and marker, names, bars, then status.
///
/// Every bar starts in the same column, after the longest name that fits beside
/// a bar. Narrow terminals, and rows too deep for a name before the bars, drop
/// the bar column instead.
fn lay_out(cells: Vec<TreeCell>, width: usize) -> Vec<Vec<Span>> {
    let base = (width * 2 / 5).min(NAME_WIDTH);
    let (longest, deepest, status) = cells
        .iter()
        .filter(|cell| cell.bar.is_some())
        .map(|cell| {
            let lead = spans_width(&connectors(&cell.branch)) + spans_width(&cell.lead);
            let name = display_width(&cell.name);
            (
                lead + name,
                lead + name.min(MIN_NAME_WIDTH),
                spans_width(&cell.status).min(STATUS_WIDTH),
            )
        })
        .fold((0usize, 0usize, 0usize), |widest, row| {
            (
                widest.0.max(row.0),
                widest.1.max(row.1),
                widest.2.max(row.2),
            )
        });
    let limit = width.saturating_sub(1 + status + MIN_BAR_WIDTH).max(base);
    let column = longest.clamp(base, limit);
    let bar_width = width.saturating_sub(column + 1 + status).min(BAR_WIDTH);
    let roomy = width.saturating_sub(base + 1 + STATUS_WIDTH) >= MIN_BAR_WIDTH;
    let bars = cells.iter().any(|cell| cell.bar.is_some())
        && roomy
        && bar_width >= MIN_BAR_WIDTH
        && deepest <= column;

    cells
        .into_iter()
        .map(|cell| {
            let mut spans = connectors(&cell.branch);
            spans.extend(cell.lead);
            let detailed = cell.bar.is_some() || !cell.status.is_empty();
            if !bars || !detailed || cell.bar.is_none() {
                let status = if bars {
                    spans_width(&cell.status)
                } else {
                    spans_width(&cell.status).min(STATUS_WIDTH / 2)
                };
                let room = width.saturating_sub(spans_width(&spans) + status);
                spans.push(span(truncate_middle(&cell.name, room), cell.color));
                spans.extend(cell.status);
                return fit_line(spans, width);
            }

            let room = column.saturating_sub(spans_width(&spans));
            let name = truncate_middle(&cell.name, room);
            let gap = room.saturating_sub(display_width(&name)) + 1;
            spans.push(span(name, cell.color));
            spans.push(span(" ".repeat(gap), Tone::Plain));
            match cell.bar {
                Some(bar) => spans.extend(bar_spans(bar, bar_width)),
                None => spans.push(span(" ".repeat(bar_width), Tone::Plain)),
            }
            spans.extend(cell.status);
            fit_line(spans, width)
        })
        .collect()
}

fn bar_spans(bar: Bar, width: usize) -> Vec<Span> {
    match bar {
        Bar::Progress { current, total } => progress_bar_spans(current, total.max(1), width),
        Bar::Busy { elapsed } => {
            let segment = (width / 5).max(2);
            let travel = width.saturating_sub(segment);
            if travel == 0 {
                return Vec::new();
            }
            // The segment bounces from edge to edge at 8 steps per second.
            let step = (elapsed.as_secs_f64() * 8.0).max(0.0) as usize % (travel * 2);
            let offset = if step > travel {
                travel * 2 - step
            } else {
                step
            };
            let solid = "━".repeat(segment - 2);
            vec![
                span("─".repeat(offset), Tone::Dim),
                span(format!("╺{solid}╸"), Tone::Yellow),
                span("─".repeat(travel - offset), Tone::Dim),
            ]
        }
    }
}

fn progress_bar_spans(done: u64, total: u64, width: usize) -> Vec<Span> {
    if width == 0 || total == 0 {
        return Vec::new();
    }
    let filled = (u128::from(done.min(total)) * width as u128 / u128::from(total)) as usize;
    let mut spans = Vec::new();
    if filled > 0 {
        let solid = glyph::BAR_FILL.repeat(filled - 1);
        spans.push(span(format!("{solid}╸"), Tone::Yellow));
    }
    if filled < width {
        spans.push(span(glyph::BAR_EMPTY.repeat(width - filled), Tone::Dim));
    }
    spans
}

const FAILED_COLUMN: usize = 4;

/// Label, running, completed, waiting, failed, and total cells.
type StatusRow = [(String, Tone); 6];

fn render_status_footer(model: &ProgressModel, now: SystemTime, width: usize) -> Vec<Vec<Span>> {
    let (running, completed, waiting, failed, total) = status_counts(model);
    let elapsed = format_duration(model.elapsed(now).unwrap_or(Duration::ZERO));

    let header: StatusRow = [
        ("Status".to_owned(), Tone::Plain),
        ("Running".to_owned(), Tone::Yellow),
        ("Completed".to_owned(), Tone::Green),
        ("Waiting".to_owned(), Tone::Blue),
        ("Failed".to_owned(), Tone::Red),
        ("Total".to_owned(), Tone::Plain),
    ];
    let task_row: StatusRow = [
        ("Tasks".to_owned(), Tone::Plain),
        (format!("{} {running}", glyph::RUN), Tone::Yellow),
        (format!("{} {completed}", glyph::OK), Tone::Green),
        (format!("{} {waiting}", glyph::WAIT), Tone::Blue),
        (format!("{} {failed}", glyph::FAIL), Tone::Red),
        (format!("{} {total}", glyph::TOTAL), Tone::Plain),
    ];
    let show_failed = failed > 0;
    let labelled = status_grid(&[header, task_row.clone()], 3, show_failed);
    let fits = labelled.iter().all(|line| spans_width(line) + 3 <= width);
    let mut grid = if fits {
        labelled
    } else {
        status_grid(&[task_row], 1, show_failed)
    };
    grid.push(vec![
        span("Elapsed ", Tone::Plain),
        span(format!("{} {}", glyph::TIME, elapsed), Tone::Plain),
    ]);
    status_box(grid, width)
}

fn status_grid(rows: &[StatusRow], gap: usize, show_failed: bool) -> Vec<Vec<Span>> {
    let widths = std::array::from_fn::<usize, 6, _>(|column| {
        rows.iter()
            .map(|row| display_width(&row[column].0))
            .max()
            .unwrap_or(0)
    });
    rows.iter()
        .map(|row| {
            let mut spans = Vec::new();
            let last_column = row.len() - 1;
            for (column, (text, tone)) in row
                .iter()
                .enumerate()
                .filter(|&(column, _)| show_failed || column != FAILED_COLUMN)
            {
                let padding = if column == last_column {
                    0
                } else {
                    widths[column] - display_width(text) + gap
                };
                spans.push(span(format!("{text}{}", " ".repeat(padding)), *tone));
            }
            spans
        })
        .collect()
}

/// Hangs rows off the tree's trunk as the status box.
fn status_box(rows: Vec<Vec<Span>>, width: usize) -> Vec<Vec<Span>> {
    let count = rows.len();
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let corner = match index {
                _ if count == 1 => "┕━ ",
                0 => "┢━ ",
                _ if index + 1 == count => "┗━ ",
                _ => "┃  ",
            };
            let mut spans = vec![span(corner, Tone::Dim)];
            spans.extend(row);
            fit_line(spans, width)
        })
        .collect()
}

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}
