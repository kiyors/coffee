use super::*;

impl ProgressModel {
    /// Project the task tree into at most [`MAX_LIVE_DEPTH`] levels for live rendering:
    /// run (`depth = 0`) -> scope (`depth = 1`) -> action (`depth = 2`).
    ///
    /// Deeper descendants and older completed actions are aggregated into
    /// `aggregated_hidden` rather than emitted as rows. Hidden tasks never animate.
    pub fn live_rows(&self, now: SystemTime, max_completed_per_scope: usize) -> Vec<LiveRow> {
        let run_state = match self.status {
            RunStatus::Pending => TaskState::Pending,
            RunStatus::Running => TaskState::Running,
            RunStatus::Completed => TaskState::Done,
            RunStatus::CompletedWithErrors | RunStatus::Failed => TaskState::Failed,
            RunStatus::Cancelled => TaskState::Cancelled,
        };

        let mut rows = Vec::new();
        rows.push(LiveRow {
            depth: 0,
            task_id: None,
            label: self.title.clone(),
            state: run_state,
            progress: None,
            detail: None,
            eta: None,
            elapsed: self.elapsed(now),
            animating: self.is_animating(),
            aggregated_hidden: 0,
        });

        for scope in self.tasks.iter().filter(|t| t.parent.is_none()) {
            let mut running_children = Vec::new();
            let mut finished_children = Vec::new();
            let mut deeper_count = 0usize;
            let mut has_running_descendant = false;

            for &child_id in &scope.children {
                if let Some(child) = self.task(child_id) {
                    let sub_count = self.count_descendants(child_id);
                    deeper_count += sub_count;
                    let sub_running = self.has_running_descendant(child_id);
                    if child.state == TaskState::Running || sub_running {
                        has_running_descendant = true;
                        running_children.push((child, sub_count, sub_running));
                    } else if child.state.is_terminal() {
                        finished_children.push((child, sub_count));
                    }
                }
            }

            let hidden_finished = finished_children
                .len()
                .saturating_sub(max_completed_per_scope);
            let visible_finished = &finished_children[hidden_finished..];

            let scope_animating = self.status == RunStatus::Running
                && (scope.should_animate() || has_running_descendant);

            rows.push(LiveRow {
                depth: 1,
                task_id: Some(scope.id),
                label: scope.label.clone(),
                state: scope.state,
                progress: scope.progress,
                detail: scope.detail.clone(),
                eta: scope.eta(now),
                elapsed: scope.elapsed(now),
                animating: scope_animating,
                aggregated_hidden: hidden_finished + deeper_count,
            });

            for (child, sub_count, sub_running) in running_children {
                rows.push(LiveRow {
                    depth: 2,
                    task_id: Some(child.id),
                    label: child.label.clone(),
                    state: child.state,
                    progress: child.progress,
                    detail: child.detail.clone(),
                    eta: child.eta(now),
                    elapsed: child.elapsed(now),
                    animating: self.status == RunStatus::Running
                        && (child.should_animate() || sub_running),
                    aggregated_hidden: sub_count,
                });
            }

            for (child, sub_count) in visible_finished {
                rows.push(LiveRow {
                    depth: 2,
                    task_id: Some(child.id),
                    label: child.label.clone(),
                    state: child.state,
                    progress: child.progress,
                    detail: child.detail.clone(),
                    eta: None,
                    elapsed: child.elapsed(now),
                    animating: false,
                    aggregated_hidden: *sub_count,
                });
            }
        }

        rows
    }

    fn count_descendants(&self, id: TaskId) -> usize {
        let Some(task) = self.task(id) else {
            return 0;
        };
        let mut count = task.children.len();
        for &child in &task.children {
            count += self.count_descendants(child);
        }
        count
    }

    fn has_running_descendant(&self, id: TaskId) -> bool {
        let Some(task) = self.task(id) else {
            return false;
        };
        for &child_id in &task.children {
            if let Some(child) = self.task(child_id) {
                if child.state == TaskState::Running || self.has_running_descendant(child_id) {
                    return true;
                }
            }
        }
        false
    }
}
