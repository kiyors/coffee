use super::*;

impl ProgressModel {
    /// Create a new pending progress model.
    pub fn new(run_id: RunId, title: impl Into<String>) -> Self {
        Self {
            run_id,
            title: title.into(),
            started_at: None,
            ended_at: None,
            tasks: Vec::new(),
            index: HashMap::new(),
            status: RunStatus::Pending,
            counters: Counters::default(),
            recent_logs: VecDeque::new(),
            recent_warnings: VecDeque::new(),
        }
    }

    /// Run identifier.
    pub fn run_id(&self) -> RunId {
        self.run_id
    }

    /// Run title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Current overall run status.
    pub fn status(&self) -> RunStatus {
        self.status
    }

    /// Summary counters.
    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    /// Timestamp when the run started, if started.
    pub fn started_at(&self) -> Option<SystemTime> {
        self.started_at
    }

    /// Timestamp when the run finished, if finished.
    pub fn ended_at(&self) -> Option<SystemTime> {
        self.ended_at
    }

    /// All task nodes in insertion order.
    pub fn tasks(&self) -> &[TaskNode] {
        &self.tasks
    }

    /// Look up a task by ID.
    pub fn task(&self, id: TaskId) -> Option<&TaskNode> {
        self.index.get(&id).map(|&idx| &self.tasks[idx])
    }

    /// Recent log lines retained (bounded to [`MAX_RECENT_LOGS`]).
    pub fn recent_logs(&self) -> &VecDeque<String> {
        &self.recent_logs
    }

    /// Recent warnings retained (bounded to [`MAX_RECENT_WARNINGS`]).
    pub fn recent_warnings(&self) -> &VecDeque<String> {
        &self.recent_warnings
    }

    /// Elapsed run time as of `now`.
    pub fn elapsed(&self, now: SystemTime) -> Option<Duration> {
        let start = self.started_at?;
        let end = self.ended_at.unwrap_or(now);
        end.duration_since(start).ok()
    }

    /// Whether the model should animate a spinner right now.
    ///
    /// Animation is disabled once the run finishes or when no task is running.
    pub fn is_animating(&self) -> bool {
        self.status == RunStatus::Running && self.counters.tasks_running > 0
    }

    /// Current spinner frame for timestamp `now`, or `None` when not animating.
    pub fn spinner_frame(&self, now: SystemTime) -> Option<&'static str> {
        if !self.is_animating() {
            return None;
        }
        let elapsed = self.elapsed(now).unwrap_or(Duration::ZERO);
        let step = (elapsed.as_millis() / SPINNER_FRAME_INTERVAL.as_millis()) as usize;
        Some(SPINNER_FRAMES[step % SPINNER_FRAMES.len()])
    }

    /// Apply an event and return the IDs of tasks whose visible state changed.
    pub fn apply(&mut self, event: ProgressEvent) -> Vec<TaskId> {
        match event {
            ProgressEvent::RunStarted { run_id, title, at } => {
                self.run_id = run_id;
                self.title = title;
                self.started_at = Some(at);
                self.ended_at = None;
                self.status = RunStatus::Running;
                Vec::new()
            }
            ProgressEvent::TaskQueued {
                id,
                parent,
                label,
                progress,
                detail,
            } => {
                if self.index.contains_key(&id) {
                    return Vec::new();
                }
                let node = TaskNode {
                    id,
                    parent,
                    label,
                    state: TaskState::Pending,
                    progress,
                    detail,
                    started_at: None,
                    ended_at: None,
                    children: Vec::new(),
                    samples: VecDeque::new(),
                };
                let idx = self.tasks.len();
                self.tasks.push(node);
                self.index.insert(id, idx);
                self.counters.record_transition(None, TaskState::Pending);

                let mut changed = vec![id];
                if let Some(parent_id) = parent {
                    if let Some(&pidx) = self.index.get(&parent_id) {
                        self.tasks[pidx].children.push(id);
                        changed.push(parent_id);
                    }
                }
                changed
            }
            ProgressEvent::TaskStarted {
                id,
                parent,
                label,
                progress,
                detail,
                at,
            } => {
                if let Some(&idx) = self.index.get(&id) {
                    let prev = self.tasks[idx].state;
                    if prev.is_terminal() {
                        return Vec::new();
                    }
                    let task = &mut self.tasks[idx];
                    task.label = label;
                    task.state = TaskState::Running;
                    task.started_at.get_or_insert(at);
                    if let Some(p) = progress {
                        task.progress = Some(p);
                        task.push_sample(at, p.current);
                    }
                    task.detail = detail;
                    self.counters
                        .record_transition(Some(prev), TaskState::Running);
                    return vec![id];
                }

                let mut node = TaskNode {
                    id,
                    parent,
                    label,
                    state: TaskState::Running,
                    progress,
                    detail,
                    started_at: Some(at),
                    ended_at: None,
                    children: Vec::new(),
                    samples: VecDeque::new(),
                };
                if let Some(p) = progress {
                    node.push_sample(at, p.current);
                }
                let idx = self.tasks.len();
                self.tasks.push(node);
                self.index.insert(id, idx);
                self.counters.record_transition(None, TaskState::Running);

                let mut changed = vec![id];
                if let Some(parent_id) = parent {
                    if let Some(&pidx) = self.index.get(&parent_id) {
                        self.tasks[pidx].children.push(id);
                        changed.push(parent_id);
                    }
                }
                changed
            }
            ProgressEvent::TaskProgress {
                id,
                progress,
                detail,
                at,
            } => {
                let Some(&idx) = self.index.get(&id) else {
                    return Vec::new();
                };
                let task = &mut self.tasks[idx];
                if task.state.is_terminal() {
                    return Vec::new();
                }

                let prev_progress = task.progress;
                let monotonic_current = match prev_progress {
                    Some(prev) => progress.current.max(prev.current),
                    None => progress.current,
                };
                let next_progress = Progress {
                    current: monotonic_current,
                    total: progress
                        .total
                        .or_else(|| prev_progress.and_then(|p| p.total)),
                    unit: progress.unit,
                };

                let progress_changed = prev_progress != Some(next_progress);
                let detail_changed = detail.is_some() && task.detail != detail;
                if !progress_changed && !detail_changed {
                    return Vec::new();
                }

                task.progress = Some(next_progress);
                if progress_changed {
                    task.push_sample(at, next_progress.current);
                }
                if detail.is_some() {
                    task.detail = detail;
                }
                vec![id]
            }
            ProgressEvent::TaskDetail { id, detail, at: _ } => {
                let Some(&idx) = self.index.get(&id) else {
                    return Vec::new();
                };
                let task = &mut self.tasks[idx];
                if task.detail == detail {
                    return Vec::new();
                }
                task.detail = detail;
                vec![id]
            }
            ProgressEvent::TaskFinished {
                id,
                outcome,
                detail,
                at,
            } => {
                let Some(&idx) = self.index.get(&id) else {
                    return Vec::new();
                };
                let prev = self.tasks[idx].state;
                if prev.is_terminal() {
                    return Vec::new();
                }
                let next = outcome.into_state();
                let task = &mut self.tasks[idx];
                task.state = next;
                task.ended_at = Some(at);
                if detail.is_some() {
                    task.detail = detail;
                }
                self.counters.record_transition(Some(prev), next);

                let mut changed = vec![id];
                if let Some(parent_id) = task.parent {
                    changed.push(parent_id);
                }
                changed
            }
            ProgressEvent::LogLine { line, .. } => {
                self.counters.logs += 1;
                if self.recent_logs.len() >= MAX_RECENT_LOGS {
                    self.recent_logs.pop_front();
                }
                self.recent_logs.push_back(line);
                Vec::new()
            }
            ProgressEvent::Warning { message, .. } => {
                self.counters.warnings += 1;
                if self.recent_warnings.len() >= MAX_RECENT_WARNINGS {
                    self.recent_warnings.pop_front();
                }
                self.recent_warnings.push_back(message);
                Vec::new()
            }
            ProgressEvent::RunFinished { run_id, status, at } => {
                if run_id != self.run_id {
                    return Vec::new();
                }
                let final_status = if status.is_terminal() {
                    status
                } else {
                    RunStatus::Completed
                };
                self.status = final_status;
                self.ended_at = Some(at);
                Vec::new()
            }
        }
    }
}
