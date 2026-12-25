//! Feature-gated live terminal progress driver (stderr, no alternate screen).
//!
//! All core rendering, scheduling, and lifecycle logic operates against the
//! [`LiveTerminal`] trait and an injected clock, so tests never need a real TTY
//! or sleeps. [`CrosstermTerminal`] adapts real stderr using `crossterm` with
//! `default-features = false`.

use crate::progress::{
    coalesce_into, EnqueueOutcome, LiveRow, Progress, ProgressEvent, ProgressModel, ProgressUnit,
    TaskState,
};
use crate::text::{sanitize_terminal, truncate_to_width};
use crossterm::cursor::{Hide, MoveUp, Show};
use crossterm::terminal::{Clear, ClearType};
use crossterm::QueueableCommand;
use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// DEC synchronized-output begin marker.
pub const SYNC_START: &str = "\x1b[?2026h";
/// DEC synchronized-output end marker.
pub const SYNC_END: &str = "\x1b[?2026l";

/// Minimum terminal columns required for any live rendering.
pub const MIN_COLS: u16 = 20;
/// Minimum terminal rows required for any live rendering.
pub const MIN_ROWS: u16 = 8;

/// Below this width or height, the task tree collapses to a single status line.
pub const COMPACT_COLS: u16 = 40;
pub const COMPACT_ROWS: u16 = 10;

/// Target interval between intermediate progress frames (10 fps).
pub const FRAME_INTERVAL: Duration = Duration::from_millis(100);

/// Default bounded capacity for the progress event channel.
pub const EVENT_CHANNEL_CAPACITY: usize = 64;

/// Inputs that govern whether live rendering activates and in which mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivationInput {
    pub stderr_is_tty: bool,
    pub term_is_dumb: bool,
    pub no_progress: bool,
    pub quiet: bool,
    pub json: bool,
    pub no_color: bool,
    pub cols: u16,
    pub rows: u16,
}

/// Active rendering mode chosen from [`ActivationInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveMode {
    Disabled,
    SingleLine,
    Tree,
}

/// Decide the live mode according to the terminal and CLI flags.
///
/// `no_color` disables ANSI styling but does not disable progress rendering.
pub fn decide_mode(input: ActivationInput) -> LiveMode {
    if !input.stderr_is_tty
        || input.term_is_dumb
        || input.no_progress
        || input.quiet
        || input.json
        || input.cols < MIN_COLS
        || input.rows < MIN_ROWS
    {
        return LiveMode::Disabled;
    }
    if input.cols < COMPACT_COLS || input.rows < COMPACT_ROWS {
        LiveMode::SingleLine
    } else {
        LiveMode::Tree
    }
}

/// Detect whether `TERM` is set to `dumb`.
pub fn term_is_dumb_from_env() -> bool {
    std::env::var_os("TERM").is_some_and(|term| term == "dumb")
}

/// Detect whether `NO_COLOR` is set to a non-empty value.
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Gather live activation inputs from the current process environment and stderr.
pub fn detect_os_activation(
    no_progress: bool,
    quiet: bool,
    json: bool,
    no_color: bool,
) -> ActivationInput {
    let stderr_is_tty = io::stderr().is_terminal();
    let (cols, rows) = if stderr_is_tty {
        crossterm::terminal::size().unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    ActivationInput {
        stderr_is_tty,
        term_is_dumb: term_is_dumb_from_env(),
        no_progress,
        quiet,
        json,
        no_color: no_color || no_color_from_env(),
        cols,
        rows,
    }
}

/// Abstraction over a writable terminal with size and TTY queries.
pub trait LiveTerminal: Write {
    fn size(&self) -> io::Result<(u16, u16)>;
    fn is_tty(&self) -> bool;
}

/// `crossterm`-backed stderr adapter for real terminal runs.
pub struct CrosstermTerminal {
    stderr: io::Stderr,
}

impl CrosstermTerminal {
    /// Create an adapter targeting process stderr.
    pub fn stderr() -> Self {
        Self {
            stderr: io::stderr(),
        }
    }
}

impl Write for CrosstermTerminal {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stderr.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stderr.flush()
    }
}

impl LiveTerminal for CrosstermTerminal {
    fn size(&self) -> io::Result<(u16, u16)> {
        crossterm::terminal::size()
    }

    fn is_tty(&self) -> bool {
        self.stderr.is_terminal()
    }
}

/// Result of attempting to render or update the live region.
#[derive(Debug)]
pub enum RenderOutcome {
    Rendered,
    Skipped,
    /// Live rendering retired after an I/O failure; caller should continue work.
    Retired(io::Error),
}

/// Clock-injected frame throttler for the 100 ms target interval.
#[derive(Debug, Clone)]
pub struct FrameScheduler {
    interval: Duration,
    last_frame: Option<SystemTime>,
}

impl FrameScheduler {
    /// Create a scheduler with the given minimum interval between throttled frames.
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_frame: None,
        }
    }

    /// Return `true` when a frame should be emitted at `now`.
    ///
    /// Structural state changes bypass throttling so transitions appear promptly;
    /// intermediate progress and spinner ticks respect `interval`.
    pub fn should_draw(&self, now: SystemTime, state_changed: bool, progress_dirty: bool) -> bool {
        if state_changed {
            return true;
        }
        if !progress_dirty {
            return false;
        }
        match self.last_frame {
            None => true,
            Some(last) => match now.duration_since(last) {
                Ok(elapsed) => elapsed >= self.interval,
                Err(_) => true,
            },
        }
    }

    /// Record that a frame was rendered at `now`.
    pub fn mark_drawn(&mut self, now: SystemTime) {
        self.last_frame = Some(now);
    }
}

impl Default for FrameScheduler {
    fn default() -> Self {
        Self::new(FRAME_INTERVAL)
    }
}
mod channel;
mod driver;
mod render;

pub use channel::{event_channel, event_channel_with_capacity, EventReceiver, EventSender};
pub use driver::LiveDriver;
pub use render::compose_frame_lines;

#[cfg(test)]
mod tests;
