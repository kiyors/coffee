use super::*;

/// Optional live progress hook (no-op when `live` feature is off or disabled).
pub struct ProgressSink {
    #[cfg(feature = "live")]
    inner: Option<LiveProgressState>,
}

#[cfg(feature = "live")]
struct LiveProgressState {
    events: ui::live::EventSender,
    renderer: Option<std::thread::JoinHandle<()>>,
}

impl ProgressSink {
    pub fn disabled() -> Self {
        Self {
            #[cfg(feature = "live")]
            inner: None,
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
            let mut driver = ui::live::LiveDriver::new(terminal, activation);
            if matches!(title, "coffee clean" | "coffee purge") {
                driver.focus_current_task();
            }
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
            let renderer = std::thread::spawn(move || {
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
                }),
            }
        }
        #[cfg(not(feature = "live"))]
        {
            let _ = (no_progress, quiet, json, no_color, title);
            Self::disabled()
        }
    }

    pub fn task_queued_in(&mut self, parent: Option<u64>, id: u64, label: &str, total: u64) {
        #[cfg(feature = "live")]
        if let Some(ref mut state) = self.inner {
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
        if let Some(ref mut state) = self.inner {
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
        if let Some(ref mut state) = self.inner {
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

    pub fn task_done(&mut self, id: u64, has_error: bool) {
        self.task_done_with_detail(id, has_error, None);
    }

    pub fn task_done_with_detail(&mut self, id: u64, has_error: bool, detail: Option<&str>) {
        #[cfg(feature = "live")]
        if let Some(ref mut state) = self.inner {
            let now = SystemTime::now();
            state
                .events
                .send(ui::progress::ProgressEvent::TaskFinished {
                    id: ui::progress::TaskId(id),
                    outcome: if has_error {
                        ui::progress::TaskOutcome::Failed
                    } else {
                        ui::progress::TaskOutcome::Done
                    },
                    detail: detail.map(str::to_owned),
                    at: now,
                });
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, has_error, detail);
    }

    pub fn task_skipped(&mut self, id: u64, detail: Option<&str>) {
        #[cfg(feature = "live")]
        if let Some(ref mut state) = self.inner {
            let now = SystemTime::now();
            state
                .events
                .send(ui::progress::ProgressEvent::TaskFinished {
                    id: ui::progress::TaskId(id),
                    outcome: ui::progress::TaskOutcome::Skipped,
                    detail: detail.map(str::to_owned),
                    at: now,
                });
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, detail);
    }

    pub fn task_finished(&mut self, id: u64, outcome: &Outcome) {
        #[cfg(feature = "live")]
        if let Some(ref mut state) = self.inner {
            let now = SystemTime::now();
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
            state
                .events
                .send(ui::progress::ProgressEvent::TaskFinished {
                    id: ui::progress::TaskId(id),
                    outcome: task_outcome,
                    detail: None,
                    at: now,
                });
        }
        #[cfg(not(feature = "live"))]
        let _ = (id, outcome);
    }

    // The caller owns the renderer. A scan or batch can finish independently
    // without clearing the active run or joining the renderer.
    pub(super) fn worker(&self) -> Self {
        Self {
            #[cfg(feature = "live")]
            inner: self.inner.as_ref().map(|state| LiveProgressState {
                events: state.events.clone(),
                renderer: None,
            }),
        }
    }

    pub fn finish(&mut self) {
        #[cfg(feature = "live")]
        if let Some(LiveProgressState {
            events,
            renderer: Some(renderer),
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
