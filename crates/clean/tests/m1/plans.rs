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

    let built = engine::discover_and_seal_plan(
        &PlanBuildInput {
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
        },
        &mut probe,
    )
    .expect("plan built");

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

    let res = engine::execute_plan(
        &built,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            sample_volumes: false,
            helper_client: None,
        },
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(res.exit_code, CleanExitCode::Complete);
    assert_eq!(res.accounting.removed_allocated, single_alloc);
    assert_eq!(res.accounting.removed_logical, payload.len() as u64);
}
