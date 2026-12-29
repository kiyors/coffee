use super::*;

#[test]
fn dead_gcroot_recreated_after_planning_is_skipped() {
    let dir = TestDir::new("nix-dead-revive");
    let roots_dir = dir.path().join("gcroots");
    std::fs::create_dir_all(&roots_dir).unwrap();
    let missing = dir.path().join("recreated-target");
    let root_link = roots_dir.join("dead-root");
    symlink(&missing, &root_link).unwrap();

    let whitelist = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let policy = NixPolicy {
        gc: false,
        gcroots: true,
        keep_since_secs: 0,
        ..NixPolicy::default()
    };
    let mut ctx = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        policy.clone(),
        test_roots(
            &dir.path().join("no-profiles"),
            vec![roots_dir],
            &dir.path().join("store"),
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &whitelist,
        &denylist,
    );
    ctx.now = SystemTime::now();
    let res = discover_nix(&ctx).expect("discover");
    let plan = build_nix_plan(res, &policy, "sha256:test", false, SystemTime::now()).expect("seal");
    assert_eq!(plan.actions.len(), 1);

    // Target is recreated before execution: the root is now live and must stay.
    std::fs::write(&missing, b"recreated").unwrap();
    let runner = FakeRunner::ok(b"");
    let outcomes = execute_nix_plan(
        &plan,
        path::current_uid(),
        &whitelist,
        &denylist,
        &runner,
        None,
    );
    let outcome = outcomes.get(&plan.actions[0].id).expect("outcome");
    assert!(
        matches!(outcome, Outcome::Skipped { .. }),
        "got {outcome:?}"
    );
    assert!(root_link.symlink_metadata().is_ok());
    assert!(missing.exists());
}

#[test]
fn refreshed_direnv_root_target_is_skipped_by_age_recheck() {
    let dir = TestDir::new("nix-direnv-refresh");
    let roots_dir = dir.path().join("gcroots");
    let proj_direnv = dir.path().join("proj/.direnv");
    std::fs::create_dir_all(&roots_dir).unwrap();
    std::fs::create_dir_all(&proj_direnv).unwrap();
    let target = proj_direnv.join("flake-profile");
    std::fs::write(&target, b"profile").unwrap();
    let now = SystemTime::now();
    set_symlink_mtime(&target, now - Duration::from_secs(30 * 86_400));
    let root_link = roots_dir.join("direnv-root");
    symlink(&target, &root_link).unwrap();

    let whitelist = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let policy = NixPolicy {
        gc: false,
        gcroots: true,
        direnv: true,
        keep_since_secs: 14 * 86_400,
        ..NixPolicy::default()
    };
    let mut ctx = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        policy.clone(),
        test_roots(
            &dir.path().join("no-profiles"),
            vec![roots_dir],
            &dir.path().join("store"),
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &whitelist,
        &denylist,
    );
    ctx.now = now;
    let res = discover_nix(&ctx).expect("discover");
    let plan = build_nix_plan(res, &policy, "sha256:test", false, now).expect("seal");
    assert_eq!(plan.actions.len(), 1);

    // Project profile is refreshed after planning; age guard must now fail.
    set_symlink_mtime(&target, SystemTime::now());
    let runner = FakeRunner::ok(b"");
    let outcomes = execute_nix_plan(
        &plan,
        path::current_uid(),
        &whitelist,
        &denylist,
        &runner,
        None,
    );
    let outcome = outcomes.get(&plan.actions[0].id).expect("outcome");
    assert!(
        matches!(outcome, Outcome::Skipped { .. }),
        "got {outcome:?}"
    );
    assert!(root_link.symlink_metadata().is_ok());
}

#[test]
fn gcroots_dead_live_direnv_keep_one_and_whitelist() {
    let dir = TestDir::new("nix-gcroots");
    let roots_dir = dir.path().join("gcroots");
    let store_dir = dir.path().join("store");
    let proj_a = dir.path().join("proj-a/.direnv");
    let proj_b = dir.path().join("proj-b/.direnv");
    std::fs::create_dir_all(&roots_dir).unwrap();
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
    let old = now - Duration::from_secs(30 * 86_400);
    let mid = now - Duration::from_secs(20 * 86_400);

    // Dead root -> candidate even without --direnv
    symlink(
        dir.path().join("does-not-exist"),
        roots_dir.join("dead-root"),
    )
    .unwrap();

    // Live indirect root whose target is a dangling symlink -> dead candidate
    let indirect_dead = dir.path().join("indirect-dead");
    symlink(dir.path().join("gc-collected-store-path"), &indirect_dead).unwrap();
    symlink(&indirect_dead, roots_dir.join("indirect-dead-root")).unwrap();

    // Live non-direnv root -> always kept
    let live_file = dir.path().join("live-target");
    std::fs::write(&live_file, b"keep").unwrap();
    symlink(&live_file, roots_dir.join("live-normal")).unwrap();

    // Live direnv roots in proj-a (two old roots: older and newer)
    let direnv_a_old = proj_a.join("flake-profile-old");
    let direnv_a_new = proj_a.join("flake-profile-new");
    std::fs::write(&direnv_a_old, b"a-old").unwrap();
    std::fs::write(&direnv_a_new, b"a-new").unwrap();
    set_symlink_mtime(&direnv_a_old, old);
    set_symlink_mtime(&direnv_a_new, mid);
    symlink(&direnv_a_old, roots_dir.join("direnv-a-old")).unwrap();
    symlink(&direnv_a_new, roots_dir.join("direnv-a-new")).unwrap();

    // Live direnv root in proj-b (single old root)
    let direnv_b = proj_b.join("flake-profile-only");
    std::fs::write(&direnv_b, b"b-only").unwrap();
    set_symlink_mtime(&direnv_b, old);
    symlink(&direnv_b, roots_dir.join("direnv-b-only")).unwrap();

    // Whitelisted dead root -> kept
    symlink(dir.path().join("missing-wl"), roots_dir.join("wl-dead")).unwrap();
    let wl = Whitelist::compile(
        &[
            format!("{}/*", roots_dir.join("wl-dead").display()),
            roots_dir.join("wl-dead").display().to_string(),
        ],
        dir.path(),
    )
    .unwrap();
    let denylist = Denylist::for_home(dir.path());

    // 1. Default (--direnv off): only dead roots are candidates.
    let mut ctx_default = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        NixPolicy {
            gc: false,
            gcroots: true,
            direnv: false,
            ..NixPolicy::default()
        },
        test_roots(
            &dir.path().join("no-profiles"),
            vec![roots_dir.clone()],
            &store_dir,
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );
    ctx_default.now = now;
    let res_default = discover_nix(&ctx_default).expect("discover default");
    let names_default: Vec<String> = res_default
        .actions
        .iter()
        .map(|a| a.target.relative.to_string_lossy().into_owned())
        .collect();
    assert_eq!(names_default, vec!["dead-root", "indirect-dead-root"]);

    // 2. --direnv + --keep-one: dead roots + direnv-a-old only! (direnv-a-new & direnv-b-only kept)
    let mut ctx_keep_one = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        NixPolicy {
            gc: false,
            gcroots: true,
            direnv: true,
            keep_one: true,
            keep_since_secs: 14 * 86_400,
            ..NixPolicy::default()
        },
        test_roots(
            &dir.path().join("no-profiles"),
            vec![roots_dir.clone()],
            &store_dir,
        ),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );
    ctx_keep_one.now = now;
    let res_keep_one = discover_nix(&ctx_keep_one).expect("discover keep-one");
    let names_keep_one: Vec<String> = res_keep_one
        .actions
        .iter()
        .map(|a| a.target.relative.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names_keep_one,
        vec!["dead-root", "direnv-a-old", "indirect-dead-root"]
    );

    // 3. --no-gcroots skips GC-root discovery completely.
    let mut ctx_no_roots = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        NixPolicy {
            gc: false,
            gcroots: false,
            ..NixPolicy::default()
        },
        test_roots(&dir.path().join("no-profiles"), vec![roots_dir], &store_dir),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );
    ctx_no_roots.now = now;
    let res_no_roots = discover_nix(&ctx_no_roots).expect("discover no-gcroots");
    assert!(res_no_roots.actions.is_empty());
}

#[test]
fn result_registration_needs_both_a_build_name_and_a_direct_store_target() {
    let dir = TestDir::new("nix-build-result");
    let source = dir.path().join("gcroots/auto/registration");
    for (name, dest, eligible) in [
        ("result", "/nix/store/example", true),
        ("result-dev", "/nix/store/example", true),
        ("current-home", "/nix/store/example", false),
        ("result-bin", "/nix/store/example/bin", false),
        ("result-user", "/home/user", false),
    ] {
        let link = dir.path().join(name);
        symlink(dest, &link).unwrap();
        assert_eq!(gcroots::is_build_result(&source, &link), eligible);
        assert!(!gcroots::is_build_result(
            &dir.path().join("gcroots/manual"),
            &link
        ));
    }
}
