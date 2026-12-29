use super::*;

#[test]
fn plan_determinism_dry_run_equality_and_report_agreement() {
    let sb = TempSandbox::new("determinism");
    let home = sb.mkdir("home");
    sb.write("home/.cache/pnpm/a", b"123456");
    sb.write("home/.npm/_cacache/b", b"abcdef");

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

    let p1 = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Caches],
            dry_run: true,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: None,
            now,
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .unwrap();
    let p2 = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Caches],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: None,
            now,
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .unwrap();

    // Exact same actions and IDs between dry-run and real mode.
    assert_eq!(p1.plan.actions.len(), p2.plan.actions.len());
    for (a, b) in p1.plan.actions.iter().zip(p2.plan.actions.iter()) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.target, b.target);
        assert_eq!(a.estimate, b.estimate);
    }

    let outcomes = BTreeMap::new();
    let acct = clean::accounting::summarize_run(&p1.plan.actions, &outcomes, &[], &[]);
    let render = |as_json, quiet, verbose| {
        let mut bytes = Vec::new();
        report::ReportMode::from_flags(as_json, quiet, verbose)
            .write_to(
                &mut bytes,
                &p1.plan,
                &outcomes,
                &acct,
                RunStatusKind::Complete,
            )
            .unwrap();
        String::from_utf8(bytes).unwrap()
    };
    let human = render(false, false, false);
    assert!(render(false, true, true).is_empty());
    assert!(!human.contains("proof:"));
    assert!(render(false, false, true).contains("proof:"));
    let document = render(true, false, false);
    assert_eq!(document, render(true, true, true));
    assert!(document.ends_with("}\n"));
    let json: report::CleanJsonDocument = serde_json::from_str(&document).unwrap();
    assert!(json.plan.dry_run);
    assert_eq!(json.schema_version, CLEAN_JSON_SCHEMA_VERSION);
    assert_eq!(json.command, "clean");
    assert_eq!(json.status, "complete");
    assert!(human.contains("status: complete"));
    assert!(human.contains("[planned]"));
    assert!(human.contains("Planned allocation"));
    assert!(!human.contains("[skipped]"));
    assert!(!human.contains("removed_allocated"));
    assert!(human.contains(&p1.plan.id.to_string()));
    assert_eq!(json.summary.removed_allocated, 0);
    assert_eq!(json.summary.trashed_allocated, 0);
    assert_eq!(json.plan.actions.len(), p1.plan.actions.len());
}

#[test]
fn hardlinks_across_scopes_are_counted_once_in_plan_and_outcomes() {
    let sb = TempSandbox::new("cross-scope-hardlink");
    let home = sb.mkdir("home");
    let user_tmp = sb.mkdir("user-tmp");
    let payload = vec![b'x'; 8192];
    let first = sb.write("home/.cache/pnpm/shared.bin", &payload);
    let second = user_tmp.join("shared.bin");
    std::fs::hard_link(&first, &second).expect("create cross-scope hardlink");
    backdate(&second, Duration::from_secs(2 * 86_400));

    let single_alloc =
        std::os::unix::fs::MetadataExt::blocks(&std::fs::metadata(&first).unwrap()) * 512;
    assert!(single_alloc > 0, "expected non-zero allocated bytes");

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let tmp_roots = vec![TmpRoot {
        path: user_tmp.clone(),
        kind: TmpRootKind::UserTmpDir,
    }];

    let input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Caches, Scope::Tmp],
        dry_run: false,
        permanent: false,
        tmp_min_age: Duration::from_secs(86_400),
        expected_uid: current_uid(),
        config: &cfg_snap,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: Some(tmp_roots),
        project_roots: None,
        now: SystemTime::now(),
        nix: None,
        external_path: None,
    };
    let built = engine::discover_and_seal_plan(&input, &mut probe).expect("plan built");

    assert_eq!(built.plan.actions.len(), 2, "both scope actions planned");
    let planned_allocated: u64 = built
        .plan
        .actions
        .iter()
        .map(|a| a.estimate.allocated)
        .sum();
    let planned_logical: u64 = built.plan.actions.iter().map(|a| a.estimate.logical).sum();
    assert_eq!(planned_allocated, single_alloc);
    assert_eq!(planned_logical, payload.len() as u64);

    let (applied, res) = engine::clean_as_discovered(
        &input,
        &mut probe.clone(),
        &mut probe,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            sample_volumes: false,
            helper_client: None,
        },
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(applied.actions.len(), 2);
    assert_eq!(res.accounting.planned.allocated, single_alloc);
    assert_eq!(res.exit_code, CleanExitCode::Complete);
    assert_eq!(res.accounting.removed_allocated, single_alloc);
    assert_eq!(res.accounting.removed_logical, payload.len() as u64);
}

#[test]
fn full_cleanup_executes_only_fixture_links_and_caches_and_runs_the_planned_tool() {
    use clean::scopes::nix::{NixPolicy, NixRoots, NixTarget};
    use std::os::unix::fs::{symlink, PermissionsExt};
    let sb = TempSandbox::new("full-sweep");
    let home = sb.mkdir("home");
    let cfg = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let profiles = sb.mkdir("profiles");
    let store = sb.mkdir("store");
    for n in 1..=2 {
        symlink(&store, profiles.join(format!("test-{n}-link"))).unwrap();
    }
    symlink("test-2-link", profiles.join("test")).unwrap();
    let cache = sb.write("home/.cache/pip/wheels/x", b"cache");
    let keep = sb.write("home/.cache/unknown/work", b"keep");
    let nix = sb.write(
        "nix",
        br#"#!/bin/sh
dir=${0%/*}
echo "$*" >> "$dir/calls"
if [ "$3" = --dry-run ]; then
    echo '1 store path would be deleted'
else
    test ! -L "$dir/profiles/test-1-link" || exit 1
    echo '1 store path deleted, 8 KiB freed'
fi
"#,
    );
    std::fs::set_permissions(&nix, std::fs::Permissions::from_mode(0o755)).unwrap();
    let pnpm = sb.write(
        "home/.local/bin/pnpm",
        b"#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/args\"\n",
    );
    std::fs::set_permissions(&pnpm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let package = sb.write(
        "home/.local/share/pnpm/store/v11/files/package",
        b"owner only",
    );
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![]));
    let mut input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Nix, Scope::Caches, Scope::Tools],
        dry_run: true,
        permanent: false,
        tmp_min_age: Duration::from_secs(86400),
        expected_uid: current_uid(),
        config: &cfg,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: None,
        project_roots: None,
        now: SystemTime::now(),
        external_path: None,
        nix: Some(engine::NixPlanInput {
            automatic: true,
            user_fallback: false,
            target: NixTarget::Default {
                system: false,
                all_users: false,
            },
            policy: NixPolicy {
                keep: 1,
                keep_since_secs: 0,
                gc: true,
                ..NixPolicy::default()
            },
            roots: NixRoots {
                user_xdg_profiles: Some(profiles.clone()),
                user_per_user_profiles: None,
                user_gcroots: vec![],
                store_root: store.clone(),
            },
            current_user: None,
            nix_program: nix,
            nix_store_program: sb.path().join("never"),
            owner_timeout: Duration::from_secs(1),
            helper_client: None,
        }),
    };
    let preview = engine::discover_and_seal_plan(&input, &mut probe).unwrap();
    assert_eq!(
        preview.plan.actions.len(),
        4,
        "{:?}",
        preview.plan.exclusions
    );
    assert!(cache.exists() && profiles.join("test-1-link").exists() && !home.join("args").exists());
    input.dry_run = false;
    let (plan, result) = engine::clean_as_discovered(
        &input,
        &mut probe.clone(),
        &mut probe,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &deny,
            sample_volumes: false,
            helper_client: None,
        },
        &mut ProgressSink::disabled(),
    )
    .unwrap();
    plan.validate().unwrap();
    assert_eq!(plan.actions.len(), 4);
    assert_eq!(result.outcomes.len(), 4);
    let mut bytes = Vec::new();
    report::ReportMode::Human { verbose: false }
        .write_to(
            &mut bytes,
            &plan,
            &result.outcomes,
            &result.accounting,
            result.status,
        )
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    for expected in [
        "Cleanup complete",
        "Unlinked 1 generation",
        "8.0 KiB reported by tools",
        "pnpm store prune",
        "Developer caches",
        "pip downloads",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    for noisy in [
        "owner_completed",
        "removed_allocated",
        "observed free delta",
        "trashed_allocated",
        "--store-dir",
    ] {
        assert!(!text.contains(noisy), "{text}");
    }
    assert_eq!(
        std::fs::read_to_string(sb.path().join("calls")).unwrap(),
        "store gc --dry-run
store gc
"
    );
    for action in &plan.actions {
        let outcome = &result.outcomes[&action.id];
        assert!(matches!(
            (action.scope, outcome),
            (Scope::Tools, Outcome::OwnerCompleted { .. })
                | (Scope::Caches, Outcome::Removed { .. })
                | (Scope::Nix, Outcome::Unlinked)
                | (
                    Scope::Nix,
                    Outcome::OwnerCompleted {
                        reported_bytes: Some(8192),
                        ..
                    }
                )
        ));
    }
    assert!(
        result.outcomes.values().all(Outcome::succeeded),
        "{:?}",
        result.outcomes
    );
    assert!(!cache.exists() && !profiles.join("test-1-link").exists());
    assert!(profiles.join("test").exists() && store.exists() && keep.exists() && package.exists());
    assert_eq!(
        std::fs::read_to_string(home.join("args")).unwrap(),
        format!(
            "store\nprune\n--store-dir\n{}/.local/share/pnpm/store\n",
            home.display()
        )
    );
}

#[test]
fn streaming_keeps_earlier_results_on_late_refusal_and_never_executes_dry_runs() {
    let sb = TempSandbox::new("stream-refusal");
    let home = sb.mkdir("home");
    let cache = sb.write("home/.cache/pip/wheels/test", b"cache");
    let cfg = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![]));
    let opts = ExecuteOptions {
        home: &home,
        expected_uid: current_uid(),
        config: &cfg,
        denylist: &deny,
        sample_volumes: false,
        helper_client: None,
    };
    // An invalid later scope would prevent all work in a plan-first run.
    let mut input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Caches, Scope::Purge],
        dry_run: true,
        permanent: false,
        tmp_min_age: Duration::from_secs(86400),
        expected_uid: current_uid(),
        config: &cfg,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: None,
        project_roots: None,
        now: SystemTime::now(),
        external_path: None,
        nix: None,
    };
    assert!(engine::clean_as_discovered(
        &input,
        &mut probe.clone(),
        &mut probe,
        &opts,
        &mut ProgressSink::disabled()
    )
    .is_err());
    assert!(cache.exists());
    input.dry_run = false;
    let (plan, result) = engine::clean_as_discovered(
        &input,
        &mut probe.clone(),
        &mut probe,
        &opts,
        &mut ProgressSink::disabled(),
    )
    .unwrap();
    assert!(!cache.exists());
    assert_eq!(result.exit_code, CleanExitCode::Partial);
    assert_eq!(result.status, RunStatusKind::Partial);
    assert_eq!(result.outcomes.len(), 1);
    assert!(plan.warnings.iter().any(|w| w.code == "stopped"));
    plan.validate().unwrap();
}

#[cfg(feature = "live")]
#[test]
fn streaming_and_fallback_execution_emit_scope_hierarchy() {
    use ui::live::event_channel_with_capacity;
    use ui::progress::{ProgressEvent, ProgressModel, RunId, TaskState};

    fn apply_all(events: Vec<ProgressEvent>, title: &str) -> ProgressModel {
        let mut model = ProgressModel::new(RunId(1), title);
        model.apply(ProgressEvent::RunStarted {
            run_id: RunId(1),
            title: title.into(),
            at: SystemTime::now(),
        });
        for event in events {
            model.apply(event);
        }
        model
    }

    let sb = TempSandbox::new("stream-hierarchy");
    let home = sb.mkdir("home");
    let cache = sb.write("home/.cache/pip/wheels/test", b"cache");
    let tmp = sb.mkdir("tmp");
    let cfg = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![]));
    let opts = ExecuteOptions {
        home: &home,
        expected_uid: current_uid(),
        config: &cfg,
        denylist: &deny,
        sample_volumes: false,
        helper_client: None,
    };
    let tmp_roots = vec![TmpRoot {
        path: tmp,
        kind: TmpRootKind::UserTmpDir,
    }];
    let input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Caches, Scope::Tmp],
        dry_run: false,
        permanent: false,
        tmp_min_age: Duration::from_secs(86400),
        expected_uid: current_uid(),
        config: &cfg,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: Some(tmp_roots.clone()),
        project_roots: None,
        now: SystemTime::now(),
        external_path: None,
        nix: None,
    };

    let (tx, rx) = event_channel_with_capacity(256);
    let mut sink = ProgressSink::with_events(tx);
    let (plan, result) =
        engine::clean_as_discovered(&input, &mut probe.clone(), &mut probe, &opts, &mut sink)
            .unwrap();
    drop(sink);
    assert!(!cache.exists());
    assert_eq!(result.exit_code, CleanExitCode::Complete);
    assert_eq!(plan.actions.len(), 1);

    let events = rx.drain();
    let model = apply_all(events, "coffee clean");
    let caches_parent = model
        .tasks()
        .iter()
        .find(|t| t.parent.is_none() && t.label == Scope::Caches.display_label())
        .expect("missing App caches parent");
    assert_eq!(caches_parent.state, TaskState::Done);
    assert_eq!(caches_parent.detail.as_deref(), Some("1 item"));
    let caches_children: Vec<_> = model
        .tasks()
        .iter()
        .filter(|t| t.parent == Some(caches_parent.id))
        .collect();
    assert!(caches_children.iter().any(|t| t.label == "Scanning"));
    assert!(caches_children
        .iter()
        .any(|t| t.label != "Scanning" && t.state == TaskState::Done));

    let tmp_parent = model
        .tasks()
        .iter()
        .find(|t| t.parent.is_none() && t.label == Scope::Tmp.display_label())
        .expect("missing Temporary files parent");
    assert_eq!(tmp_parent.state, TaskState::Done);
    assert_eq!(tmp_parent.detail.as_deref(), Some("nothing to clean"));
    assert!(model
        .tasks()
        .iter()
        .any(|t| t.parent == Some(tmp_parent.id) && t.label == "Scanning"));

    // Executing a sealed plan without prior discovery creates and closes a fallback scope.
    let cache2 = sb.write("home/.cache/pip/wheels/test2", b"cache2");
    let built = engine::discover_and_seal_plan(&input, &mut probe.clone()).unwrap();
    let (tx2, rx2) = event_channel_with_capacity(256);
    let mut sink2 = ProgressSink::with_events(tx2);
    let exec_res = engine::execute_plan(&built, &opts, &mut probe, &mut sink2).unwrap();
    drop(sink2);
    assert!(!cache2.exists());
    assert_eq!(exec_res.exit_code, CleanExitCode::Complete);

    let fallback_model = apply_all(rx2.drain(), "coffee clean");
    let fallback_parent = fallback_model
        .tasks()
        .iter()
        .find(|t| t.parent.is_none() && t.label == Scope::Caches.display_label())
        .expect("missing fallback App caches parent");
    assert_eq!(fallback_parent.state, TaskState::Done);
    assert!(fallback_model
        .tasks()
        .iter()
        .any(|t| t.parent == Some(fallback_parent.id) && t.state == TaskState::Done));
}
