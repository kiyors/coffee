//! Live multi-line stderr progress animation matching `coffee analyze`'s TUI scan view.
//!
//! Displays 1 spinner header line plus up to 11 rolling directory rows (12 lines total)
//! so users can see the exact directories being scanned without noisy empty busy bars.

#[cfg(feature = "live")]
use crossterm::{
    cursor::{Hide, MoveUp, Show},
    queue,
    terminal::{Clear, ClearType},
};
#[cfg(feature = "live")]
use std::collections::VecDeque;
#[cfg(feature = "live")]
use std::io::{self, IsTerminal, Write};
#[cfg(feature = "live")]
use std::time::Instant;
#[cfg(feature = "live")]
use ui::text::{pad_to_width, sanitize_terminal, truncate_to_width};
#[cfg(feature = "live")]
use ui::Palette;

#[cfg(feature = "live")]
const VISIBLE_DIR_SLOTS: usize = 11;
#[cfg(feature = "live")]
const SPINNER_FRAMES: [&str; 8] = ["⢹", "⢺", "⢼", "⣸", "⣇", "⡧", "⡗", "⡏"];
#[cfg(feature = "live")]
const MIN_DRAW_INTERVAL_MS: u128 = 60;

/// Best-effort multi-line live progress indicator for non-TUI `coffee analyze` runs.
pub(crate) struct ScanProgress {
    #[cfg(feature = "live")]
    inner: Option<LiveState>,
}

#[cfg(feature = "live")]
struct LiveState {
    title: String,
    started: Instant,
    last_draw: Instant,
    drawn_lines: u16,
    total_seen: u64,
    use_color: bool,
    recent_dirs: VecDeque<(String, u64)>,
}

#[cfg(feature = "live")]
impl LiveState {
    fn clear_previous(&mut self, out: &mut impl Write) {
        if self.drawn_lines > 0 {
            let _ = queue!(out, MoveUp(self.drawn_lines));
        }
        let _ = write!(out, "\r");
        let _ = queue!(out, Clear(ClearType::FromCursorDown));
    }

    fn render(&mut self, active_label: &str, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_draw).as_millis() < MIN_DRAW_INTERVAL_MS {
            return;
        }
        self.last_draw = now;

        let cols = crossterm::terminal::size()
            .map(|(c, _)| usize::from(c).saturating_sub(1))
            .unwrap_or(80)
            .max(36);
        let pal = Palette::new(self.use_color);
        let elapsed = self.started.elapsed();
        let frame_idx = (elapsed.as_millis() / 80) as usize % SPINNER_FRAMES.len();
        let spin = pal.cyan(SPINNER_FRAMES[frame_idx]);

        let mut lines = Vec::with_capacity(self.recent_dirs.len() + 1);
        let head = format!(
            "  {} {}  ·  {} items  ·  {:.1}s",
            self.title,
            active_label,
            self.total_seen,
            elapsed.as_secs_f64()
        );
        let head_trimmed = truncate_to_width(&head, cols.saturating_sub(2));
        lines.push(format!("{spin}{}", pal.dim(&head_trimmed)));

        let last_idx = self.recent_dirs.len().saturating_sub(1);
        for (i, (dir, seen)) in self.recent_dirs.iter().enumerate() {
            let branch = if i == last_idx { "└─" } else { "├─" };
            let mark = if i == last_idx {
                pal.cyan(SPINNER_FRAMES[frame_idx])
            } else {
                pal.green("✓")
            };
            let count_str = format!("{seen:>8}");
            let budget = cols.saturating_sub(18).max(10);
            let label = truncate_to_width(&sanitize_terminal(dir), budget);
            let padded = pad_to_width(&label, budget);
            let line = format!(
                "  {} {mark} {padded}  {}",
                pal.dim(branch),
                pal.dim(&count_str)
            );
            lines.push(line);
        }

        let mut out = io::stderr().lock();
        self.clear_previous(&mut out);
        for line in &lines {
            let _ = write!(out, "{line}\r\n");
        }
        let _ = out.flush();
        self.drawn_lines = lines.len() as u16;
    }
}

impl ScanProgress {
    pub(crate) fn disabled() -> Self {
        Self {
            #[cfg(feature = "live")]
            inner: None,
        }
    }

    pub(crate) fn maybe_enable(
        no_progress: bool,
        quiet: bool,
        json: bool,
        no_color: bool,
        title: &str,
        initial_label: &str,
    ) -> Self {
        #[cfg(feature = "live")]
        {
            if no_progress
                || quiet
                || json
                || !io::stderr().is_terminal()
                || ui::style::term_is_dumb_from_env()
            {
                return Self::disabled();
            }
            let use_color = ui::color_enabled(ui::ColorStream::Stderr, no_color);
            let mut out = io::stderr();
            let _ = queue!(out, Hide);
            let _ = out.flush();
            let now = Instant::now();
            let mut state = LiveState {
                title: title.to_string(),
                started: now,
                last_draw: now,
                drawn_lines: 0,
                total_seen: 0,
                use_color,
                recent_dirs: VecDeque::with_capacity(VISIBLE_DIR_SLOTS),
            };
            state.render(initial_label, true);
            Self { inner: Some(state) }
        }
        #[cfg(not(feature = "live"))]
        {
            let _ = (no_progress, quiet, json, no_color, title, initial_label);
            Self::disabled()
        }
    }

    pub(crate) fn update(&mut self, count: u64, detail: impl Into<String>) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let label = detail.into().trim().to_string();
            if label.is_empty() {
                return;
            }
            state.total_seen = count;
            if let Some(last) = state.recent_dirs.back_mut() {
                if last.0 == label {
                    last.1 = count;
                    state.render("Scanning", false);
                    return;
                }
            }
            if state.recent_dirs.len() >= VISIBLE_DIR_SLOTS {
                state.recent_dirs.pop_front();
            }
            state.recent_dirs.push_back((label, count));
            state.render("Scanning", false);
        }
        #[cfg(not(feature = "live"))]
        let _ = (count, detail);
    }

    pub(crate) fn finish(&mut self) {
        #[cfg(feature = "live")]
        if let Some(mut state) = self.inner.take() {
            let mut out = io::stderr().lock();
            state.clear_previous(&mut out);
            let _ = queue!(out, Show);
            let _ = out.flush();
        }
    }
}

impl Drop for ScanProgress {
    fn drop(&mut self) {
        self.finish();
    }
}
