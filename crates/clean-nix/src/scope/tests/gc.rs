use super::*;

#[test]
fn gc_preview_never_executes_gc_and_respects_max() {
    let build = |max| {
        build_gc_action(
            ActionId("gc".into()),
            Path::new("nix"),
            Path::new("/nix/store"),
            max,
            Duration::from_secs(1),
            vec![],
            false,
        )
        .unwrap()
    };
    let mut a = build(None);
    let runner = FakeRunner::ok(b"2 store paths would be deleted\n");
    preview_gc(&mut a, &runner).unwrap();
    assert!(a.owner.unwrap().expected_effect.contains("2 unreachable"));
    assert_eq!(
        runner.calls.lock().unwrap()[0].args,
        ["store", "gc", "--dry-run"]
    );
    let mut noisy = FakeRunner::ok(b"");
    noisy.response.stderr =
        b"finding garbage collector roots...\n1 store path would be deleted\n".to_vec();
    let mut one = build(None);
    preview_gc(&mut one, &noisy).unwrap();
    assert!(one.owner.unwrap().expected_effect.contains("1 unreachable"));
    noisy.response.stdout = b"2 store paths would be deleted\n".to_vec();
    assert!(preview_gc(&mut build(None), &noisy).is_err());
    preview_gc(&mut build(Some("1G")), &runner).unwrap();
    assert_eq!(runner.calls.lock().unwrap().len(), 1);
    assert!(preview_gc(&mut build(None), &FakeRunner::ok(b"unexpected")).is_err());
}

#[test]
fn no_gc_skips_gc_and_optimise_failure_honours_gc_dependency() {
    let dir = TestDir::new("nix-deps");
    let wl = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let now = SystemTime::now();

    // --no-gc with --optimise: only optimise planned.
    let ctx_no_gc = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        NixPolicy {
            gc: false,
            gcroots: false,
            optimise: true,
            ..NixPolicy::default()
        },
        test_roots(
            &dir.path().join("no-profiles"),
            vec![],
            &dir.path().join("store"),
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );
    let res_no_gc = discover_nix(&ctx_no_gc).expect("discover");
    assert_eq!(res_no_gc.actions.len(), 1);
    assert_eq!(res_no_gc.actions[0].display, "nix-store --optimise");

    // GC fails -> optimise MUST be skipped due to dependency.
    let policy_both = NixPolicy {
        gc: true,
        gcroots: false,
        optimise: true,
        ..NixPolicy::default()
    };
    let ctx_both = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        policy_both.clone(),
        test_roots(
            &dir.path().join("no-profiles"),
            vec![],
            &dir.path().join("store"),
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );
    let plan = build_nix_plan(
        discover_nix(&ctx_both).unwrap(),
        &policy_both,
        "sha256:test",
        false,
        now,
    )
    .expect("seal");
    let fail_runner = FakeRunner::fail(1, b"gc boom");
    let outcomes = execute_nix_plan(
        &plan,
        path::current_uid(),
        &wl,
        &denylist,
        &fail_runner,
        None,
    );
    assert_eq!(fail_runner.calls.lock().unwrap().len(), 1);

    let gc_id = &plan
        .actions
        .iter()
        .find(|a| a.display == "nix store gc")
        .unwrap()
        .id;
    let opt_id = &plan
        .actions
        .iter()
        .find(|a| a.display == "nix-store --optimise")
        .unwrap()
        .id;
    assert!(matches!(outcomes[gc_id], Outcome::Failed { .. }));
    assert!(matches!(outcomes[opt_id], Outcome::Skipped { .. }));
}
