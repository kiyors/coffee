use super::*;

#[cfg(feature = "live")]
use std::sync::{Arc, Mutex};

/// Task ID for the root-level process snapshot check.
pub(super) const PROC_TASK_ID: u64 = 1;

/// Task ID for a scope's parent row.
#[cfg(feature = "live")]
pub(super) fn scope_task_id(scope: Scope) -> u64 {
    100 + u64::from(scope.order_rank())
}

/// Task ID for the scan child row under a scope parent.
#[cfg(feature = "live")]
pub(super) fn scan_task_id(scope: Scope) -> u64 {
    200 + u64::from(scope.order_rank())
}

/// Optional live progress hook (no-op when `live` feature is off or disabled).
pub struct ProgressSink {
    #[cfg(feature = "live")]
    inner: Option<LiveProgressState>,
}

#[cfg(feature = "live")]
struct LiveProgressState {
    events: ui::live::EventSender,
    renderer: Option<std::thread::JoinHandle<()>>,
    tracker: Arc<Mutex<ScopeTracker>>,
}

#[cfg(feature = "live")]
#[derive(Default)]
struct ScopeTracker {
    managed: BTreeSet<Scope>,
    scopes: BTreeMap<Scope, ScopeState>,
    child_owner: BTreeMap<u64, Scope>,
    fallback: BTreeSet<Scope>,
}

#[cfg(feature = "live")]
#[derive(Default)]
struct ScopeState {
    pending: usize,
    total_children: usize,
    started_children: usize,
    started: bool,
    finished: bool,
    failed: bool,
    cancelled: bool,
    skipped: bool,
}

#[cfg(feature = "live")]
impl ScopeTracker {
    fn note(state: &mut ScopeState, outcome: ui::progress::TaskOutcome) {
        match outcome {
            ui::progress::TaskOutcome::Failed => state.failed = true,
            ui::progress::TaskOutcome::Cancelled => state.cancelled = true,
            ui::progress::TaskOutcome::Skipped => state.skipped = true,
            ui::progress::TaskOutcome::Done => {}
        }
    }

    fn finish(&mut self, scope: Scope, events: &ui::live::EventSender, at: SystemTime) {
        let Some(state) = self.scopes.get_mut(&scope) else {
            return;
        };
        if state.finished {
            return;
        }
        state.finished = true;
        let outcome = if state.failed {
            ui::progress::TaskOutcome::Failed
        } else if state.cancelled {
            ui::progress::TaskOutcome::Cancelled
        } else if state.skipped {
            ui::progress::TaskOutcome::Skipped
        } else {
            ui::progress::TaskOutcome::Done
        };
        events.send(ui::progress::ProgressEvent::TaskFinished {
            id: ui::progress::TaskId(scope_task_id(scope)),
            outcome,
            detail: None,
            at,
        });
    }

    fn child_finished(
        &mut self,
        id: u64,
        outcome: ui::progress::TaskOutcome,
        events: &ui::live::EventSender,
        at: SystemTime,
    ) {
        let Some(scope) = self.child_owner.remove(&id) else {
            return;
        };
        let fallback = self.fallback.contains(&scope);
        let mut ready = false;
        if let Some(state) = self.scopes.get_mut(&scope) {
            state.pending = state.pending.saturating_sub(1);
            Self::note(state, outcome);
            ready = state.pending == 0 && !state.finished && !fallback;
        }
        if ready {
            self.finish(scope, events, at);
        }
    }
}

impl ProgressSink {
    pub fn disabled() -> Self {
        Self {
            #[cfg(feature = "live")]
            inner: None,
        }
    }

    /// Build an enabled sink that writes into a caller-owned event channel
    /// without starting a terminal renderer.
    #[cfg(feature = "live")]
    #[doc(hidden)]
    pub fn with_events(events: ui::live::EventSender) -> Self {
        Self {
            inner: Some(LiveProgressState {
                events,
                renderer: None,
                tracker: Arc::new(Mutex::new(ScopeTracker::default())),
            }),
        }
    }

    pub fn maybe_enable(
        no_progress: bool,
        quiet: bool,
        json: bool,
        no_color: bool,
        title: &str,
    ) -> Self {
        #[cfg(feature = "live")]
        {
            let activation = ui::live::detect_os_activation(no_progress, quiet, json, no_color);
            if ui::live::decide_mode(activation) == ui::live::LiveMode::Disabled {
                return Self::disabled();
            }
            let terminal = ui::live::CrosstermTerminal::stderr();
            let driver = ui::live::LiveDriver::new(terminal, activation);
            if driver.is_retired() || driver.mode() == ui::live::LiveMode::Disabled {
                return Self::disabled();
            }
            let mut model = ui::progress::ProgressModel::new(ui::progress::RunId(1), title);
            model.apply(ui::progress::ProgressEvent::RunStarted {
                run_id: ui::progress::RunId(1),
                title: title.to_string(),
                at: SystemTime::now(),
            });
            // A blocked filesystem probe must not freeze the spinner. Only this
            // thread writes the live region, and finish joins it before any prompt.
            let (events, receiver) = ui::live::event_channel();
            let tracker = Arc::new(Mutex::new(ScopeTracker::default()));
            let renderer = std::thread::spawn(move || {
                let mut driver = driver;
                loop {
                    let batch = receiver.wait_and_drain(ui::live::FRAME_INTERVAL);
                    let mut dirty = false;
                    let mut done = false;
                    for event in batch {
                        dirty |= event.is_state_change();
                        done |= matches!(event, ui::progress::ProgressEvent::RunFinished { .. });
                        model.apply(event);
                    }
                    if done || SignalGuard::received().is_some() {
                        break;
                    }
                    let _ = driver.render(&model, SystemTime::now(), dirty, false);
                }
                let _ = driver.finish();
            });
            Self {
                inner: Some(LiveProgressState {
                    events,
                    renderer: Some(renderer),
                    tracker,
                }),
            }
        }
        #[cfg(not(feature = "live"))]
        {
            let _ = (no_progress, quiet, json, no_color, title);
            Self::disabled()
        }
    }

    #[cfg(feature = "live")]
    fn finish_task(&mut self, id: u64, outcome: ui::progress::TaskOutcome, detail: Option<String>) {
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let at = SystemTime::now();
            state
                .events
                .send(ui::progress::ProgressEvent::TaskFinished {
                    id: ui::progress::TaskId(id),
                    outcome,
                    detail,
                    at,
                });
            tracker.child_finished(id, outcome, &state.events, at);
        }
    }

    pub fn task_queued_in(&mut self, parent: Option<u64>, id: u64, label: &str, total: u64) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let _guard = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.events.send(ui::progress::ProgressEvent::TaskQueued {
                id: ui::progress::TaskId(id),
                parent: parent.map(ui::progress::TaskId),
                label: label.to_string(),
                progress: (total > 0).then(|| {
                    ui::progress::Progress::determinate(0, total, ui::progress::ProgressUnit::Items)
                }),
                detail: None,
            });
        }
        #[cfg(not(feature = "live"))]
        let _ = (parent, id, label, total);
    }

    pub fn task_started(&mut self, id: u64, label: &str, current: u64, total: u64) {
        self.task_started_in(None, id, label, current, total);
    }

    pub fn task_started_in(
        &mut self,
        parent: Option<u64>,
        id: u64,
        label: &str,
        current: u64,
        total: u64,
    ) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let _guard = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            state.events.send(ui::progress::ProgressEvent::TaskStarted {
                id: ui::progress::TaskId(id),
                parent: parent.map(ui::progress::TaskId),
                label: label.to_string(),
                progress: (total > 0).then(|| {
                    ui::progress::Progress::determinate(
                        current,
                        total,
                        ui::progress::ProgressUnit::Items,
                    )
                }),
                detail: None,
                at: now,
            });
        }
        #[cfg(not(feature = "live"))]
        let _ = (parent, id, label, current, total);
    }

    pub fn task_progress(&mut self, id: u64, current: u64, total: u64) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let _guard = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            state
                .events
                .send(ui::progress::ProgressEvent::TaskProgress {
                    id: ui::progress::TaskId(id),
                    progress: ui::progress::Progress::determinate(
                        current,
                        total,
                        ui::progress::ProgressUnit::Items,
                    ),
                    detail: None,
                    at: now,
                });
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, current, total);
    }

    pub fn task_detail(&mut self, id: u64, detail: Option<&str>) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let _guard = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            state.events.send(ui::progress::ProgressEvent::TaskDetail {
                id: ui::progress::TaskId(id),
                detail: detail.map(str::to_owned),
                at: now,
            });
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, detail);
    }

    pub fn task_done(&mut self, id: u64, has_error: bool) {
        self.task_done_with_detail(id, has_error, None);
    }

    pub fn task_done_with_detail(&mut self, id: u64, has_error: bool, detail: Option<&str>) {
        #[cfg(feature = "live")]
        {
            let outcome = if has_error {
                ui::progress::TaskOutcome::Failed
            } else {
                ui::progress::TaskOutcome::Done
            };
            self.finish_task(id, outcome, detail.map(str::to_owned));
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, has_error, detail);
    }

    pub fn task_skipped(&mut self, id: u64, detail: Option<&str>) {
        #[cfg(feature = "live")]
        self.finish_task(
            id,
            ui::progress::TaskOutcome::Skipped,
            detail.map(str::to_owned),
        );
        #[cfg(not(feature = "live"))]
        let _ = (id, detail);
    }

    pub fn task_finished(&mut self, id: u64, outcome: &Outcome) {
        #[cfg(feature = "live")]
        {
            let task_outcome = match outcome {
                Outcome::Removed { .. }
                | Outcome::Trashed { .. }
                | Outcome::Unlinked
                | Outcome::OwnerCompleted { .. } => ui::progress::TaskOutcome::Done,
                Outcome::Skipped { .. } => ui::progress::TaskOutcome::Skipped,
                Outcome::Failed { .. } | Outcome::TimedOut { .. } => {
                    ui::progress::TaskOutcome::Failed
                }
                Outcome::Cancelled { .. } => ui::progress::TaskOutcome::Cancelled,
            };
            self.finish_task(id, task_outcome, None);
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, outcome);
    }

    /// Pre-queue a scope's parent row as pending under the run root.
    pub fn scope_prepare(&mut self, scope: Scope) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !tracker.managed.contains(&scope) {
                tracker.managed.insert(scope);
                tracker.scopes.entry(scope).or_default();
                let label = scope.display_label().to_string();
                state.events.send(ui::progress::ProgressEvent::TaskQueued {
                    id: ui::progress::TaskId(scope_task_id(scope)),
                    parent: None,
                    label,
                    progress: None,
                    detail: None,
                });
            }
        }
        #[cfg(not(feature = "live"))]
        let _ = scope;
    }

    /// Start a prepared scope parent and attach its `Scanning` child.
    pub fn scope_start(&mut self, scope: Scope) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let already_started = tracker
                .scopes
                .get(&scope)
                .is_some_and(|scope_state| scope_state.started);
            if already_started {
                return;
            }
            let label = scope.display_label().to_string();
            if tracker.managed.insert(scope) {
                state.events.send(ui::progress::ProgressEvent::TaskQueued {
                    id: ui::progress::TaskId(scope_task_id(scope)),
                    parent: None,
                    label: label.clone(),
                    progress: None,
                    detail: None,
                });
            }
            let now = SystemTime::now();
            let parent_id = scope_task_id(scope);
            state.events.send(ui::progress::ProgressEvent::TaskStarted {
                id: ui::progress::TaskId(parent_id),
                parent: None,
                label: label.clone(),
                progress: None,
                detail: None,
                at: now,
            });
            state.events.send(ui::progress::ProgressEvent::TaskStarted {
                id: ui::progress::TaskId(scan_task_id(scope)),
                parent: Some(ui::progress::TaskId(parent_id)),
                label: "Scanning".to_string(),
                progress: None,
                detail: None,
                at: now,
            });
            let scope_state = tracker.scopes.entry(scope).or_default();
            scope_state.started = true;
            scope_state.pending = 1;
        }
        #[cfg(not(feature = "live"))]
        let _ = scope;
    }

    /// Finish a scope's scan child, record its count detail on the parent, and
    /// register how many action children the executor will run under it.
    pub fn scope_scan_done(
        &mut self,
        scope: Scope,
        failed: bool,
        skipped: bool,
        detail: &str,
        count_detail: &str,
        pending_children: usize,
    ) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            let started = tracker
                .scopes
                .get(&scope)
                .is_some_and(|scope_state| scope_state.started);
            if started {
                state.events.send(ui::progress::ProgressEvent::TaskDetail {
                    id: ui::progress::TaskId(scope_task_id(scope)),
                    detail: Some(count_detail.to_string()),
                    at: now,
                });
            }
            if let Some(scope_state) = tracker.scopes.get_mut(&scope) {
                if started {
                    scope_state.pending = scope_state.pending.saturating_sub(1);
                }
                scope_state.pending += pending_children;
                scope_state.total_children = pending_children;
                scope_state.started_children = 0;
                if failed {
                    scope_state.failed = true;
                }
                if skipped {
                    scope_state.skipped = true;
                }
            }
            if started {
                let scan_outcome = if skipped {
                    ui::progress::TaskOutcome::Skipped
                } else if failed {
                    ui::progress::TaskOutcome::Failed
                } else {
                    ui::progress::TaskOutcome::Done
                };
                state
                    .events
                    .send(ui::progress::ProgressEvent::TaskFinished {
                        id: ui::progress::TaskId(scan_task_id(scope)),
                        outcome: scan_outcome,
                        detail: Some(detail.to_string()),
                        at: now,
                    });
            }
            let fallback = tracker.fallback.contains(&scope);
            let ready = !fallback
                && tracker
                    .scopes
                    .get(&scope)
                    .is_some_and(|scope_state| scope_state.pending == 0 && !scope_state.finished);
            if ready {
                tracker.finish(scope, &state.events, now);
            }
        }
        #[cfg(not(feature = "live"))]
        let _ = (
            scope,
            failed,
            skipped,
            detail,
            count_detail,
            pending_children,
        );
    }

    /// Start a child task under a scope parent, creating a fallback scope when
    /// execution runs without prior discovery on this sink.
    pub fn scope_child_started(
        &mut self,
        scope: Scope,
        id: u64,
        label: &str,
        current: u64,
        total: u64,
    ) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            if !tracker.managed.contains(&scope) {
                if tracker.fallback.insert(scope) {
                    let parent_id = scope_task_id(scope);
                    let scope_label = scope.display_label().to_string();
                    let scope_state = tracker.scopes.entry(scope).or_default();
                    scope_state.started = true;
                    state.events.send(ui::progress::ProgressEvent::TaskQueued {
                        id: ui::progress::TaskId(parent_id),
                        parent: None,
                        label: scope_label.clone(),
                        progress: None,
                        detail: None,
                    });
                    state.events.send(ui::progress::ProgressEvent::TaskStarted {
                        id: ui::progress::TaskId(parent_id),
                        parent: None,
                        label: scope_label,
                        progress: None,
                        detail: None,
                        at: now,
                    });
                }
                if let Some(scope_state) = tracker.scopes.get_mut(&scope) {
                    scope_state.pending += 1;
                }
            } else {
                let need_start = tracker
                    .scopes
                    .get(&scope)
                    .is_none_or(|scope_state| !scope_state.started);
                if need_start {
                    let parent_id = scope_task_id(scope);
                    let scope_state = tracker.scopes.entry(scope).or_default();
                    scope_state.started = true;
                    scope_state.pending += 1;
                    state.events.send(ui::progress::ProgressEvent::TaskStarted {
                        id: ui::progress::TaskId(parent_id),
                        parent: None,
                        label: scope.display_label().to_string(),
                        progress: None,
                        detail: None,
                        at: now,
                    });
                }
            }
            let (child_current, child_total) =
                if let Some(scope_state) = tracker.scopes.get_mut(&scope) {
                    if scope_state.total_children > 0 {
                        scope_state.started_children += 1;
                        (
                            scope_state.started_children as u64,
                            scope_state.total_children as u64,
                        )
                    } else {
                        (current, total)
                    }
                } else {
                    (current, total)
                };
            tracker.child_owner.insert(id, scope);
            state.events.send(ui::progress::ProgressEvent::TaskStarted {
                id: ui::progress::TaskId(id),
                parent: Some(ui::progress::TaskId(scope_task_id(scope))),
                label: label.to_string(),
                progress: (child_total > 0).then(|| {
                    ui::progress::Progress::determinate(
                        child_current,
                        child_total,
                        ui::progress::ProgressUnit::Items,
                    )
                }),
                detail: None,
                at: now,
            });
        }
        #[cfg(not(feature = "live"))]
        let _ = (scope, id, label, current, total);
    }

    /// Finish any fallback scope parents created during execution without
    /// discovery on this sink.
    pub fn finish_fallback_scopes(&mut self) {
        #[cfg(feature = "live")]
        if let Some(state) = self.inner.as_mut() {
            let mut tracker = state
                .tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = SystemTime::now();
            let scopes = tracker.fallback.iter().copied().collect::<Vec<_>>();
            for scope in scopes {
                tracker.finish(scope, &state.events, now);
            }
        }
    }

    // The caller owns the renderer. A scan or batch can finish independently
    // without clearing the active run or joining the renderer.
    pub(super) fn worker(&self) -> Self {
        Self {
            #[cfg(feature = "live")]
            inner: self.inner.as_ref().map(|state| LiveProgressState {
                events: state.events.clone(),
                renderer: None,
                tracker: Arc::clone(&state.tracker),
            }),
        }
    }

    pub fn finish(&mut self) {
        #[cfg(feature = "live")]
        if let Some(LiveProgressState {
            events,
            renderer: Some(renderer),
            ..
        }) = self.inner.take()
        {
            let now = SystemTime::now();
            events.send(ui::progress::ProgressEvent::RunFinished {
                run_id: ui::progress::RunId(1),
                status: ui::progress::RunStatus::Completed,
                at: now,
            });
            let _ = renderer.join();
        }
    }
}

impl Drop for ProgressSink {
    fn drop(&mut self) {
        self.finish();
    }
}
