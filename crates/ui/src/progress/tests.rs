use super::*;

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
}

#[test]
fn transitions_update_counters_and_return_changed_ids() {
    let mut model = ProgressModel::new(RunId(1), "clean");
    assert_eq!(model.status(), RunStatus::Pending);
    assert!(!model.is_animating());

    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at(0),
    });
    assert_eq!(model.status(), RunStatus::Running);

    let changed = model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: Some(Progress::determinate(0, 10, ProgressUnit::Items)),
        detail: None,
        at: at(1),
    });
    assert_eq!(changed, vec![TaskId(1)]);
    assert!(model.is_animating());
    assert_eq!(model.counters().tasks_running, 1);

    let changed = model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1),
        outcome: TaskOutcome::Done,
        detail: Some("finished".into()),
        at: at(5),
    });
    assert_eq!(changed, vec![TaskId(1)]);
    assert_eq!(model.counters().tasks_running, 0);
    assert_eq!(model.counters().tasks_done, 1);
    assert!(!model.is_animating());
    assert_eq!(model.spinner_frame(at(6)), None);

    model.apply(ProgressEvent::RunFinished {
        run_id: RunId(1),
        status: RunStatus::Completed,
        at: at(6),
    });
    assert_eq!(model.status(), RunStatus::Completed);
    assert_eq!(model.elapsed(at(10)), Some(Duration::from_secs(6)));
}

#[test]
fn counters_are_monotonic_and_terminal_states_do_not_fake_100_percent() {
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "tmp".into(),
        progress: Some(Progress::determinate(2, 10, ProgressUnit::Items)),
        detail: None,
        at: at(0),
    });

    // Regression goes backwards; counter stays at 2.
    let changed = model.apply(ProgressEvent::TaskProgress {
        id: TaskId(1),
        progress: Progress::determinate(1, 10, ProgressUnit::Items),
        detail: None,
        at: at(1),
    });
    assert!(changed.is_empty());
    assert_eq!(model.task(TaskId(1)).unwrap().progress.unwrap().current, 2);

    // Advance to 5, then fail — progress stays at 5/10 (50%), not 10/10.
    model.apply(ProgressEvent::TaskProgress {
        id: TaskId(1),
        progress: Progress::determinate(5, 10, ProgressUnit::Items),
        detail: None,
        at: at(2),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1),
        outcome: TaskOutcome::Failed,
        detail: Some("permission denied".into()),
        at: at(3),
    });
    let task = model.task(TaskId(1)).unwrap();
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(task.progress.unwrap().current, 5);
    assert_eq!(task.progress.unwrap().total, Some(10));

    // Progress after terminal state is ignored.
    let ignored = model.apply(ProgressEvent::TaskProgress {
        id: TaskId(1),
        progress: Progress::determinate(10, 10, ProgressUnit::Items),
        detail: None,
        at: at(4),
    });
    assert!(ignored.is_empty());
    assert_eq!(model.task(TaskId(1)).unwrap().progress.unwrap().current, 5);

    // Verify skipped and cancelled counters.
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(2),
        parent: None,
        label: "skip".into(),
        progress: None,
        detail: None,
        at: at(4),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(2),
        outcome: TaskOutcome::Skipped,
        detail: None,
        at: at(5),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(3),
        parent: None,
        label: "cancel".into(),
        progress: None,
        detail: None,
        at: at(5),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(3),
        outcome: TaskOutcome::Cancelled,
        detail: None,
        at: at(6),
    });
    assert_eq!(model.counters().tasks_failed, 1);
    assert_eq!(model.counters().tasks_skipped, 1);
    assert_eq!(model.counters().tasks_cancelled, 1);
    assert_eq!(model.counters().tasks_finished(), 3);
}

#[test]
fn indeterminate_progress_has_no_fraction_or_eta_and_animates_spinner() {
    let mut model = ProgressModel::new(RunId(7), "nix");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(7),
        title: "nix gc".into(),
        at: at(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "nix store gc".into(),
        progress: Some(Progress::indeterminate(0, ProgressUnit::Bytes)),
        detail: None,
        at: at(0),
    });
    for sec in 1..=5 {
        model.apply(ProgressEvent::TaskProgress {
            id: TaskId(1),
            progress: Progress::indeterminate(sec * 100, ProgressUnit::Bytes),
            detail: None,
            at: at(sec),
        });
    }
    let task = model.task(TaskId(1)).unwrap();
    assert!(task.progress.unwrap().is_indeterminate());
    assert_eq!(task.progress.unwrap().fraction(), None);
    assert_eq!(task.eta(at(5)), None);
    assert!(model.spinner_frame(at(5)).is_some());
    let f0 = model.spinner_frame(SystemTime::UNIX_EPOCH);
    let f_before = model.spinner_frame(SystemTime::UNIX_EPOCH + Duration::from_millis(79));
    let f1 = model.spinner_frame(SystemTime::UNIX_EPOCH + Duration::from_millis(80));
    assert_eq!(f0, f_before);
    assert_ne!(f0, f1);
    let mut frame = f0.unwrap();
    let mut seen = vec![frame];
    for step in 1..8 {
        let next = model
            .spinner_frame(SystemTime::UNIX_EPOCH + Duration::from_millis(80 * step))
            .unwrap();
        assert_ne!(frame, next);
        if step < 7 {
            assert!(!seen.contains(&next));
        }
        seen.push(next);
        frame = next;
    }
    assert_eq!(
        model.spinner_frame(SystemTime::UNIX_EPOCH + Duration::from_millis(640)),
        f0
    );
}

#[test]
fn eta_requires_enough_samples_and_known_total() {
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "scan".into(),
        progress: Some(Progress::determinate(0, 100, ProgressUnit::Items)),
        detail: None,
        at: at(0),
    });
    // Sample 1 (start): suppressed.
    assert_eq!(model.task(TaskId(1)).unwrap().eta(at(0)), None);

    // Sample 2: still below MIN_ETA_SAMPLES (3).
    model.apply(ProgressEvent::TaskProgress {
        id: TaskId(1),
        progress: Progress::determinate(10, 100, ProgressUnit::Items),
        detail: None,
        at: at(1),
    });
    assert_eq!(model.task(TaskId(1)).unwrap().eta(at(1)), None);

    // Sample 3: rate is 20 items / 2s = 10 items/s, 80 remaining => 8s ETA.
    model.apply(ProgressEvent::TaskProgress {
        id: TaskId(1),
        progress: Progress::determinate(20, 100, ProgressUnit::Items),
        detail: None,
        at: at(2),
    });
    assert_eq!(
        model.task(TaskId(1)).unwrap().eta(at(2)),
        Some(Duration::from_secs(8))
    );

    // After finishing, ETA is suppressed.
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1),
        outcome: TaskOutcome::Done,
        detail: None,
        at: at(10),
    });
    assert_eq!(model.task(TaskId(1)).unwrap().eta(at(10)), None);
}

#[test]
fn coalesce_replaces_progress_and_never_drops_start_or_finish() {
    let mut queue = VecDeque::new();
    assert_eq!(
        coalesce_into(
            &mut queue,
            ProgressEvent::TaskProgress {
                id: TaskId(1),
                progress: Progress::determinate(1, 10, ProgressUnit::Items),
                detail: None,
                at: at(1),
            },
            2
        ),
        EnqueueOutcome::Enqueued
    );
    assert_eq!(
        coalesce_into(
            &mut queue,
            ProgressEvent::TaskProgress {
                id: TaskId(1),
                progress: Progress::determinate(5, 10, ProgressUnit::Items),
                detail: None,
                at: at(2),
            },
            2
        ),
        EnqueueOutcome::Coalesced
    );
    assert_eq!(queue.len(), 1);
    assert_eq!(
        coalesce_into(
            &mut queue,
            ProgressEvent::LogLine {
                task: None,
                line: "info".into(),
                at: at(2),
            },
            2
        ),
        EnqueueOutcome::Enqueued
    );
    assert_eq!(queue.len(), 2);

    // Queue is full; TaskProgress for a different task is dropped.
    assert_eq!(
        coalesce_into(
            &mut queue,
            ProgressEvent::TaskProgress {
                id: TaskId(2),
                progress: Progress::determinate(1, 5, ProgressUnit::Items),
                detail: None,
                at: at(3),
            },
            2
        ),
        EnqueueOutcome::Dropped
    );

    // Critical finish event evicts the log line instead of being dropped.
    assert_eq!(
        coalesce_into(
            &mut queue,
            ProgressEvent::TaskFinished {
                id: TaskId(1),
                outcome: TaskOutcome::Done,
                detail: None,
                at: at(4),
            },
            2
        ),
        EnqueueOutcome::Enqueued
    );
    assert_eq!(queue.len(), 2);
    assert!(queue
        .iter()
        .any(|e| matches!(e, ProgressEvent::TaskFinished { id, .. } if *id == TaskId(1))));
    assert!(!queue
        .iter()
        .any(|e| matches!(e, ProgressEvent::LogLine { .. })));
}

#[test]
fn live_rows_cap_depth_at_three_and_do_not_animate_hidden_rows() {
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: None,
        detail: None,
        at: at(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(2),
        parent: Some(TaskId(1)),
        label: "action-1".into(),
        progress: None,
        detail: None,
        at: at(1),
    });
    // Depth 3 (fourth level including run) must roll up into action-1.
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(3),
        parent: Some(TaskId(2)),
        label: "deep-child".into(),
        progress: None,
        detail: None,
        at: at(2),
    });
    // Add several completed siblings to verify aggregation.
    for i in 10..15 {
        model.apply(ProgressEvent::TaskStarted {
            id: TaskId(i),
            parent: Some(TaskId(1)),
            label: format!("done-{i}"),
            progress: None,
            detail: None,
            at: at(i),
        });
        model.apply(ProgressEvent::TaskFinished {
            id: TaskId(i),
            outcome: TaskOutcome::Done,
            detail: None,
            at: at(i),
        });
    }

    let rows = model.live_rows(at(20), 2);
    assert!(rows.iter().all(|r| r.depth < MAX_LIVE_DEPTH));
    assert!(!rows.iter().any(|r| r.label == "deep-child"));

    let scope = rows.iter().find(|r| r.task_id == Some(TaskId(1))).unwrap();
    assert_eq!(scope.depth, 1);
    assert!(scope.animating);
    assert_eq!(scope.aggregated_hidden, 4); // 3 older finished + 1 deep child

    let action = rows.iter().find(|r| r.task_id == Some(TaskId(2))).unwrap();
    assert_eq!(action.depth, 2);
    assert!(action.animating);
    assert_eq!(action.aggregated_hidden, 1);

    let completed_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.depth == 2 && r.state == TaskState::Done)
        .collect();
    assert_eq!(completed_rows.len(), 2);
    assert!(completed_rows.iter().all(|r| !r.animating));
}

#[test]
fn task_detail_updates_parent_without_faking_progress_and_marks_state_change() {
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at(0),
    });
    model.apply(ProgressEvent::TaskQueued {
        id: TaskId(102),
        parent: None,
        label: "App caches".into(),
        progress: None,
        detail: None,
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(102),
        parent: None,
        label: "App caches".into(),
        progress: None,
        detail: None,
        at: at(1),
    });
    let progress_before = model.task(TaskId(102)).unwrap().progress;
    let detail_event = ProgressEvent::TaskDetail {
        id: TaskId(102),
        detail: Some("3 items".into()),
        at: at(2),
    };
    assert!(detail_event.is_critical());
    assert!(detail_event.is_state_change());
    assert_eq!(model.apply(detail_event), vec![TaskId(102)]);
    let task = model.task(TaskId(102)).unwrap();
    assert_eq!(task.detail.as_deref(), Some("3 items"));
    assert_eq!(task.progress, progress_before);
    assert_eq!(task.state, TaskState::Running);

    // A repeated detail is a no-op so the caller can skip redrawing.
    assert_eq!(
        model.apply(ProgressEvent::TaskDetail {
            id: TaskId(102),
            detail: Some("3 items".into()),
            at: at(3),
        }),
        Vec::<TaskId>::new()
    );
    assert_eq!(
        model.apply(ProgressEvent::TaskDetail {
            id: TaskId(102),
            detail: None,
            at: at(4),
        }),
        vec![TaskId(102)]
    );
    assert_eq!(model.task(TaskId(102)).unwrap().detail, None);
}
