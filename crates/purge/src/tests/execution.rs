use super::*;

#[test]
fn execute_timeout_partial_cancel_and_direct_delete_sink() {
    let dir = TestDir::new("execute");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);

    for name in ["a", "b", "c"] {
        write_old_file(&root.join(name).join("Cargo.toml"), b"x", old);
        write_old_file(&root.join(name).join("Cargo.lock"), b"x", old);
        write_old_file(&root.join(name).join("target/out"), b"hello", old);
        set_mtime(&root.join(name).join("target"), old);
    }

    let wl = Whitelist::empty();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);
    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 3);

    // 1. Timeout on first artifact ends only that artifact with partial=true, then continues.
    struct ScriptedSink {
        step: AtomicUsize,
        cancel_after: Option<usize>,
        cancel_flag: Option<std::sync::Arc<AtomicBool>>,
    }
    impl DeleteSink for ScriptedSink {
        fn delete(
            &self,
            action: &clean::plan::Action,
            _expected_uid: u32,
            _timeout: Duration,
            _cancel: Option<&AtomicBool>,
        ) -> Result<clean::safety::path::DeleteReport, DeleteError> {
            let n = self.step.fetch_add(1, Ordering::SeqCst);
            if let (Some(limit), Some(flag)) = (self.cancel_after, &self.cancel_flag) {
                if n == limit {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            if n == 0 {
                return Err(DeleteError::TimedOut { partial: true });
            }
            Ok(clean::safety::path::DeleteReport {
                estimate: action.estimate,
                unlinked_dirs: 1,
                unlinked_symlinks: 0,
            })
        }
    }

    let plan = build_purge_plan(
        sample_policy(false),
        res.actions.clone(),
        res.exclusions.clone(),
        res.warnings.clone(),
        now,
    )
    .unwrap();

    let timeout_sink = ScriptedSink {
        step: AtomicUsize::new(0),
        cancel_after: None,
        cancel_flag: None,
    };
    let outcomes = execute_purge_plan(&plan, &timeout_sink, None, None).unwrap();
    assert_eq!(
        outcomes.get(&plan.actions[0].id),
        Some(&Outcome::TimedOut { partial: true })
    );
    assert!(matches!(
        outcomes.get(&plan.actions[1].id),
        Some(Outcome::Removed { .. })
    ));
    assert!(matches!(
        outcomes.get(&plan.actions[2].id),
        Some(Outcome::Removed { .. })
    ));
    assert!(has_partial_or_failed(&outcomes));

    // 2. Cancel after first action stops scheduling remaining actions.
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let cancel_sink = ScriptedSink {
        step: AtomicUsize::new(0),
        cancel_after: Some(0),
        cancel_flag: Some(cancel.clone()),
    };
    let cancel_outcomes = execute_purge_plan(&plan, &cancel_sink, None, Some(&cancel)).unwrap();
    assert!(matches!(
        cancel_outcomes.get(&plan.actions[0].id),
        Some(Outcome::TimedOut { partial: true })
    ));
    assert_eq!(
        cancel_outcomes.get(&plan.actions[1].id),
        Some(&Outcome::Cancelled { partial: false })
    );
    assert_eq!(
        cancel_outcomes.get(&plan.actions[2].id),
        Some(&Outcome::Cancelled { partial: false })
    );

    // 3. DirectDeleteSink checks deadline during preflight and reports timeout without deleting.
    let mut timed_actions = res.actions.clone();
    for action in &mut timed_actions {
        action.timeout = Duration::ZERO;
    }
    let timed_plan = build_purge_plan(
        sample_policy(false),
        timed_actions,
        Vec::new(),
        Vec::new(),
        now,
    )
    .unwrap();
    let timed_out = execute_purge_plan(&timed_plan, &DirectDeleteSink, None, None).unwrap();
    assert!(timed_out
        .values()
        .all(|o| matches!(o, Outcome::TimedOut { partial: false })));
    assert!(root.join("a/target/out").exists());

    // 3b. Dry-run never invokes DirectDeleteSink and leaves files intact.
    let dry_plan = build_purge_plan(
        sample_policy(true),
        res.actions,
        res.exclusions,
        res.warnings,
        now,
    )
    .unwrap();
    let dry_out = execute_purge_plan(&dry_plan, &DirectDeleteSink, None, None).unwrap();
    assert!(dry_out
        .values()
        .all(|o| matches!(o, Outcome::Skipped { reason } if reason == "dry-run")));
    assert!(root.join("a/target/out").exists());

    // 4. Real DirectDeleteSink deletes verified target via fd-relative unlinkat.
    let real_out = execute_purge_plan(&plan, &DirectDeleteSink, None, None).unwrap();
    assert!(real_out
        .values()
        .all(|o| matches!(o, Outcome::Removed { .. })));
    assert!(!root.join("a/target").exists());
    assert!(!root.join("b/target").exists());
    assert!(!root.join("c/target").exists());
    assert_eq!(plan.actions[0].scope, Scope::Purge);
}

#[test]
fn package_json_workspaces_and_stray_record_and_failed_partial() {
    let dir = TestDir::new("ws-extra");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);

    // 1. package.json `workspaces` array with yarn.lock + .yarn-integrity.
    let ws = root.join("yarn-ws");
    let app = ws.join("apps/ui");
    let app_nm = app.join("node_modules");
    write_old_file(
        &ws.join("package.json"),
        br#"{"workspaces":["apps/*"]}"#,
        old,
    );
    write_old_file(&ws.join("yarn.lock"), b"# yarn lockfile v1\n", old);
    write_old_file(&app.join("package.json"), b"{}", old);
    write_old_file(&app_nm.join(".yarn-integrity"), b"{}", old);
    write_old_file(&app_nm.join("dep/index.js"), b"x", old);
    set_mtime(&app_nm, old);

    // 2. Install record without matching lockfile.
    let stray = root.join("stray-record");
    write_old_file(&stray.join("package.json"), b"{}", old);
    write_old_file(&stray.join("node_modules/.package-lock.json"), b"{}", old);
    write_old_file(&stray.join("node_modules/a.js"), b"x", old);
    set_mtime(&stray.join("node_modules"), old);

    // 3. Symlinked install record must fail closed.
    let symrec = root.join("sym-record");
    let outside_rec = dir.path().join("outside-lock.json");
    write_old_file(&outside_rec, b"{}", old);
    write_old_file(&symrec.join("package.json"), b"{}", old);
    write_old_file(&symrec.join("package-lock.json"), b"{}", old);
    fs::create_dir_all(symrec.join("node_modules")).unwrap();
    symlink(&outside_rec, symrec.join("node_modules/.package-lock.json")).unwrap();
    write_old_file(&symrec.join("node_modules/a.js"), b"x", old);
    set_mtime(&symrec.join("node_modules"), old);

    // 4. Non-cache newer file inside node_modules keeps candidate.
    let edited = root.join("edited-nm");
    write_old_file(&edited.join("package.json"), b"{}", old);
    write_old_file(&edited.join("package-lock.json"), b"{}", old);
    write_old_file(&edited.join("node_modules/.package-lock.json"), b"{}", old);
    write_old_file(
        &edited.join("node_modules/pkg/index.js"),
        b"edited",
        recent_time(now),
    );
    set_mtime(&edited.join("node_modules"), old);

    let wl = Whitelist::empty();
    let enabled = all_enabled_set();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);
    let res = discover_purge_candidates(&[one_root(&root)], &ctx);

    assert_eq!(res.actions.len(), 1);
    assert!(res.actions[0]
        .display
        .ends_with("yarn-ws/apps/ui/node_modules"));

    let reason_for = |suffix: &str| {
        res.exclusions
            .iter()
            .find(|e| e.path.to_string_lossy().ends_with(suffix))
            .map(|e| e.reason.clone())
    };
    assert_eq!(
        reason_for("stray-record/node_modules"),
        Some(ExclusionReason::NoLockfile)
    );
    assert_eq!(
        reason_for("sym-record/node_modules"),
        Some(ExclusionReason::NoInstallRecord)
    );
    assert_eq!(
        reason_for("edited-nm/node_modules"),
        Some(ExclusionReason::TooYoung)
    );

    // Verify Failed { partial: true } propagates accurately.
    struct PartialFailSink;
    impl DeleteSink for PartialFailSink {
        fn delete(
            &self,
            _action: &clean::plan::Action,
            _expected_uid: u32,
            _timeout: Duration,
            _cancel: Option<&AtomicBool>,
        ) -> Result<clean::safety::path::DeleteReport, DeleteError> {
            Err(DeleteError::Failed {
                error: "permission denied mid-delete".into(),
                partial: true,
            })
        }
    }
    let plan = build_purge_plan(
        sample_policy(false),
        res.actions,
        res.exclusions,
        res.warnings,
        now,
    )
    .unwrap();
    let outcomes = execute_purge_plan(&plan, &PartialFailSink, None, None).unwrap();
    assert_eq!(
        outcomes.get(&plan.actions[0].id),
        Some(&Outcome::Failed {
            error: "permission denied mid-delete".into(),
            partial: true,
        })
    );
    assert!(has_partial_or_failed(&outcomes));
}

#[cfg(feature = "live")]
#[test]
fn execute_with_progress_groups_actions_under_purge_scope() {
    use crate::execute::execute_with_progress;
    use ui::live::event_channel_with_capacity;
    use ui::progress::{ProgressEvent, ProgressModel, RunId, TaskState};

    let dir = TestDir::new("execute-progress-hierarchy");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);

    for name in ["a", "b"] {
        write_old_file(&root.join(name).join("Cargo.toml"), b"x", old);
        write_old_file(&root.join(name).join("Cargo.lock"), b"x", old);
        write_old_file(&root.join(name).join("target/out"), b"hello", old);
        set_mtime(&root.join(name).join("target"), old);
    }

    let wl = Whitelist::empty();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);
    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 2);

    let plan = build_purge_plan(
        sample_policy(false),
        res.actions.clone(),
        Vec::new(),
        Vec::new(),
        now,
    )
    .unwrap();
    let (tx, rx) = event_channel_with_capacity(64);
    let mut sink = clean::engine::ProgressSink::with_events(tx);
    let outcomes = execute_with_progress(&mut sink, &plan, &DirectDeleteSink, None, None).unwrap();
    drop(sink);
    assert!(outcomes
        .values()
        .all(|o| matches!(o, Outcome::Removed { .. })));

    let mut model = ProgressModel::new(RunId(1), "coffee purge");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee purge".into(),
        at: now,
    });
    for event in rx.drain() {
        model.apply(event);
    }

    let parents: Vec<_> = model
        .tasks()
        .iter()
        .filter(|t| t.parent.is_none())
        .collect();
    assert_eq!(parents.len(), 1);
    let parent = parents[0];
    assert_eq!(parent.label, Scope::Purge.display_label());
    assert_eq!(parent.state, TaskState::Done);
    assert_eq!(parent.detail.as_deref(), Some("2 removed"));
    let progress = parent.progress.expect("expected parent progress");
    assert_eq!(progress.current, 2);
    assert_eq!(progress.total, Some(2));

    let children: Vec<_> = model
        .tasks()
        .iter()
        .filter(|t| t.parent == Some(parent.id))
        .collect();
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|t| t.state == TaskState::Done));

    // Dry-run marks actions and parent as skipped without deleting anything.
    let dry_plan = build_purge_plan(
        sample_policy(true),
        res.actions,
        Vec::new(),
        Vec::new(),
        now,
    )
    .unwrap();
    let (tx_dry, rx_dry) = event_channel_with_capacity(64);
    let mut sink_dry = clean::engine::ProgressSink::with_events(tx_dry);
    let dry_outcomes =
        execute_with_progress(&mut sink_dry, &dry_plan, &DirectDeleteSink, None, None).unwrap();
    drop(sink_dry);
    assert!(dry_outcomes
        .values()
        .all(|o| matches!(o, Outcome::Skipped { .. })));

    let mut dry_model = ProgressModel::new(RunId(2), "coffee purge");
    dry_model.apply(ProgressEvent::RunStarted {
        run_id: RunId(2),
        title: "coffee purge".into(),
        at: now,
    });
    for event in rx_dry.drain() {
        dry_model.apply(event);
    }
    let parent = dry_model
        .tasks()
        .iter()
        .find(|t| t.parent.is_none())
        .expect("missing purge parent");
    assert_eq!(parent.state, TaskState::Skipped);
    assert_eq!(parent.detail.as_deref(), Some("2 skipped"));
}
