//! Pure, deterministic progress tree and event reducer.
//!
//! This module performs no I/O, reads no clock, and talks to no terminal.
//! Callers pass timestamps inside [`ProgressEvent`] and explicit `now` values
//! into elapsed/ETA/spinner queries, keeping state transitions reproducible.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::time::{Duration, SystemTime};

/// Minimum number of monotonic progress samples required before emitting an ETA.
pub const MIN_ETA_SAMPLES: usize = 3;

/// Maximum number of progress samples retained per task for ETA calculation.
pub const MAX_ETA_SAMPLES: usize = 16;

/// Maximum depth rendered in the live task view: run -> scope -> current action.
pub const MAX_LIVE_DEPTH: usize = 3;

/// Interval between spinner frames while at least one visible task is running.
pub const SPINNER_FRAME_INTERVAL: Duration = Duration::from_millis(80);

/// Maximum number of recent log lines retained in memory.
pub const MAX_RECENT_LOGS: usize = 64;

/// Maximum number of recent warnings retained in memory.
pub const MAX_RECENT_WARNINGS: usize = 64;

const SPINNER_FRAMES: [&str; 8] = ["⢹", "⢺", "⢼", "⣸", "⣇", "⡧", "⡗", "⡏"];

/// Identifier for a run tracked by [`ProgressModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunId(pub u64);

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "run-{}", self.0)
    }
}

/// Identifier for a task node inside [`ProgressModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(pub u64);

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "task-{}", self.0)
    }
}

/// Overall lifecycle state of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Pending,
    Running,
    Completed,
    CompletedWithErrors,
    Failed,
    Cancelled,
}

impl RunStatus {
    /// Whether the run has reached a terminal state.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

/// Lifecycle state of a single task node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
    Cancelled,
}

impl TaskState {
    /// Whether the task has finished (done, skipped, failed, or cancelled).
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Skipped | Self::Failed | Self::Cancelled
        )
    }
}

/// Terminal outcome carried by [`ProgressEvent::TaskFinished`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskOutcome {
    Done,
    Skipped,
    Failed,
    Cancelled,
}

impl TaskOutcome {
    /// Convert this terminal outcome to the corresponding [`TaskState`].
    pub fn into_state(self) -> TaskState {
        match self {
            Self::Done => TaskState::Done,
            Self::Skipped => TaskState::Skipped,
            Self::Failed => TaskState::Failed,
            Self::Cancelled => TaskState::Cancelled,
        }
    }
}

/// Unit associated with a task's progress counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressUnit {
    Items,
    Bytes,
    Steps,
}

/// Progress measurement for a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub current: u64,
    /// `None` represents indeterminate progress (spinner only, no percentage).
    pub total: Option<u64>,
    pub unit: ProgressUnit,
}

impl Progress {
    /// Create a determinate progress value.
    pub const fn determinate(current: u64, total: u64, unit: ProgressUnit) -> Self {
        Self {
            current,
            total: Some(total),
            unit,
        }
    }

    /// Create an indeterminate progress value.
    pub const fn indeterminate(current: u64, unit: ProgressUnit) -> Self {
        Self {
            current,
            total: None,
            unit,
        }
    }

    /// Whether the total is unknown.
    pub const fn is_indeterminate(&self) -> bool {
        self.total.is_none()
    }

    /// Completion fraction in `0.0..=1.0`, or `None` when indeterminate or zero total.
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total?;
        if total == 0 {
            return None;
        }
        Some((self.current.min(total) as f64) / (total as f64))
    }
}

/// A timestamped counter observation used for ETA estimation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgressSample {
    pub at: SystemTime,
    pub current: u64,
}

/// Aggregate counters maintained by [`ProgressModel`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counters {
    pub tasks_total: usize,
    pub tasks_running: usize,
    pub tasks_done: usize,
    pub tasks_skipped: usize,
    pub tasks_failed: usize,
    pub tasks_cancelled: usize,
    pub logs: usize,
    pub warnings: usize,
}

impl Counters {
    /// Total tasks in any terminal state.
    pub fn tasks_finished(&self) -> usize {
        self.tasks_done + self.tasks_skipped + self.tasks_failed + self.tasks_cancelled
    }

    fn record_transition(&mut self, from: Option<TaskState>, to: TaskState) {
        if let Some(prev) = from {
            match prev {
                TaskState::Running => self.tasks_running = self.tasks_running.saturating_sub(1),
                TaskState::Done => self.tasks_done = self.tasks_done.saturating_sub(1),
                TaskState::Skipped => self.tasks_skipped = self.tasks_skipped.saturating_sub(1),
                TaskState::Failed => self.tasks_failed = self.tasks_failed.saturating_sub(1),
                TaskState::Cancelled => {
                    self.tasks_cancelled = self.tasks_cancelled.saturating_sub(1);
                }
                TaskState::Pending => {}
            }
        } else {
            self.tasks_total += 1;
        }
        match to {
            TaskState::Running => self.tasks_running += 1,
            TaskState::Done => self.tasks_done += 1,
            TaskState::Skipped => self.tasks_skipped += 1,
            TaskState::Failed => self.tasks_failed += 1,
            TaskState::Cancelled => self.tasks_cancelled += 1,
            TaskState::Pending => {}
        }
    }
}

/// A single node in the progress tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNode {
    pub id: TaskId,
    pub parent: Option<TaskId>,
    pub label: String,
    pub state: TaskState,
    pub progress: Option<Progress>,
    pub detail: Option<String>,
    pub started_at: Option<SystemTime>,
    pub ended_at: Option<SystemTime>,
    pub children: Vec<TaskId>,
    samples: VecDeque<ProgressSample>,
}

impl TaskNode {
    /// Elapsed time as of `now`, or `None` if the task has not started.
    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        let start = self.started_at?;
        let end = self.ended_at.unwrap_or(now);
        end.duration_since(start).ok()
    }

    /// Estimated remaining duration as of `now`.
    ///
    /// Returns `None` unless the task is running, `total` is known and positive,
    /// at least [`MIN_ETA_SAMPLES`] samples have been collected, and the observed
    /// rate is strictly positive.
    pub fn eta(&self, now: SystemTime) -> Option<Duration> {
        if self.state != TaskState::Running {
            return None;
        }
        let progress = self.progress?;
        let total = progress.total?;
        if total == 0 || self.samples.len() < MIN_ETA_SAMPLES {
            return None;
        }
        if progress.current >= total {
            return Some(Duration::ZERO);
        }
        let first = self.samples.front()?;
        let last = self.samples.back()?;
        let elapsed = last.at.duration_since(first.at).ok()?;
        let elapsed_secs = elapsed.as_secs_f64();
        let gained = last.current.saturating_sub(first.current);
        if elapsed_secs <= 0.0 || gained == 0 {
            return None;
        }
        // Suppress ETA if the caller passed an earlier clock than the last sample.
        if now < last.at {
            return None;
        }
        let rate = gained as f64 / elapsed_secs;
        let remaining = total.saturating_sub(progress.current) as f64;
        let secs = remaining / rate;
        if !secs.is_finite() || secs < 0.0 {
            return None;
        }
        Some(Duration::from_secs_f64(secs))
    }

    /// Whether this task should display a spinner animation.
    pub fn should_animate(&self) -> bool {
        self.state == TaskState::Running
    }

    /// Number of retained ETA samples.
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    fn push_sample(&mut self, at: SystemTime, current: u64) {
        if self.samples.len() >= MAX_ETA_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(ProgressSample { at, current });
    }
}

/// Input event applied to [`ProgressModel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    RunStarted {
        run_id: RunId,
        title: String,
        at: SystemTime,
    },
    TaskQueued {
        id: TaskId,
        parent: Option<TaskId>,
        label: String,
        progress: Option<Progress>,
        detail: Option<String>,
    },
    TaskStarted {
        id: TaskId,
        parent: Option<TaskId>,
        label: String,
        progress: Option<Progress>,
        detail: Option<String>,
        at: SystemTime,
    },
    TaskProgress {
        id: TaskId,
        progress: Progress,
        detail: Option<String>,
        at: SystemTime,
    },
    TaskDetail {
        id: TaskId,
        detail: Option<String>,
        at: SystemTime,
    },
    TaskFinished {
        id: TaskId,
        outcome: TaskOutcome,
        detail: Option<String>,
        at: SystemTime,
    },
    LogLine {
        task: Option<TaskId>,
        line: String,
        at: SystemTime,
    },
    Warning {
        task: Option<TaskId>,
        message: String,
        at: SystemTime,
    },
    RunFinished {
        run_id: RunId,
        status: RunStatus,
        at: SystemTime,
    },
}

impl ProgressEvent {
    /// Whether this event is a lifecycle transition that must never be dropped
    /// during bounded queue coalescing.
    pub fn is_critical(&self) -> bool {
        matches!(
            self,
            Self::RunStarted { .. }
                | Self::TaskQueued { .. }
                | Self::TaskStarted { .. }
                | Self::TaskDetail { .. }
                | Self::TaskFinished { .. }
                | Self::RunFinished { .. }
                | Self::Warning { .. }
        )
    }

    /// Whether this event represents a structural state transition (rather than
    /// an intermediate progress tick or log line) that warrants immediate redraw.
    pub fn is_state_change(&self) -> bool {
        matches!(
            self,
            Self::RunStarted { .. }
                | Self::TaskQueued { .. }
                | Self::TaskStarted { .. }
                | Self::TaskDetail { .. }
                | Self::TaskFinished { .. }
                | Self::RunFinished { .. }
        )
    }
}

/// Outcome of inserting an event into a bounded coalescing queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Enqueued,
    Coalesced,
    Dropped,
}

/// Insert `event` into a bounded queue, coalescing [`ProgressEvent::TaskProgress`]
/// for the same task and never dropping start/finish lifecycle events.
pub fn coalesce_into(
    queue: &mut VecDeque<ProgressEvent>,
    event: ProgressEvent,
    capacity: usize,
) -> EnqueueOutcome {
    if let ProgressEvent::TaskProgress { id, .. } = &event {
        let target_id = *id;
        if let Some(slot) = queue.iter_mut().find(|existing| {
            matches!(existing, ProgressEvent::TaskProgress { id, .. } if *id == target_id)
        }) {
            *slot = event;
            return EnqueueOutcome::Coalesced;
        }
    }

    if queue.len() < capacity {
        queue.push_back(event);
        return EnqueueOutcome::Enqueued;
    }

    if event.is_critical() {
        // Evict the oldest non-critical item first (logs before progress).
        if let Some(idx) = queue
            .iter()
            .position(|existing| matches!(existing, ProgressEvent::LogLine { .. }))
        {
            queue.remove(idx);
            queue.push_back(event);
            return EnqueueOutcome::Enqueued;
        }
        if let Some(idx) = queue
            .iter()
            .position(|existing| matches!(existing, ProgressEvent::TaskProgress { .. }))
        {
            queue.remove(idx);
            queue.push_back(event);
            return EnqueueOutcome::Enqueued;
        }
        // All queued items are critical; never drop start/finish events.
        queue.push_back(event);
        return EnqueueOutcome::Enqueued;
    }

    EnqueueOutcome::Dropped
}

/// A flattened row projected for the live view, capped at [`MAX_LIVE_DEPTH`]
/// levels (`depth` is `0` for run, `1` for scope, `2` for action).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRow {
    pub depth: usize,
    pub task_id: Option<TaskId>,
    pub label: String,
    pub state: TaskState,
    pub progress: Option<Progress>,
    pub detail: Option<String>,
    pub eta: Option<Duration>,
    pub elapsed: Option<Duration>,
    pub animating: bool,
    /// Number of deeper or older completed child tasks rolled up into this row.
    pub aggregated_hidden: usize,
}

/// Pure progress state machine holding the task tree and summary counters.
#[derive(Debug, Clone)]
pub struct ProgressModel {
    run_id: RunId,
    title: String,
    started_at: Option<SystemTime>,
    ended_at: Option<SystemTime>,
    tasks: Vec<TaskNode>,
    index: HashMap<TaskId, usize>,
    status: RunStatus,
    counters: Counters,
    recent_logs: VecDeque<String>,
    recent_warnings: VecDeque<String>,
}
mod reducer;
mod rows;

#[cfg(test)]
mod tests;
