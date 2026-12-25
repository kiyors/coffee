use super::*;

#[test]
fn generation_regex_edge_cases() {
    assert_eq!(
        parse_generation_link("profile-1-link"),
        Some(("profile", 1))
    );
    assert_eq!(parse_generation_link("my-app-3-link"), Some(("my-app", 3)));
    assert_eq!(
        parse_generation_link("profile-001-link"),
        Some(("profile", 1))
    );
    assert_eq!(parse_generation_link("-1-link"), Some(("", 1)));
    assert_eq!(
        parse_generation_link("profile--1-link"),
        Some(("profile-", 1))
    );
    assert_eq!(parse_generation_link("profile-abc-link"), None);
    assert_eq!(parse_generation_link("profile-1"), None);
    assert_eq!(parse_generation_link("profile-1-link.bak"), None);
    assert_eq!(
        parse_generation_link("profile-99999999999999999999999999-link"),
        None
    );

    assert_eq!(
        parse_selected_generation("profile", Path::new("profile-42-link")),
        Some(42)
    );
    assert_eq!(
        parse_selected_generation("profile", Path::new("/nix/var/nix/profiles/profile-7-link")),
        Some(7)
    );
    assert_eq!(
        parse_selected_generation("profile", Path::new("other-42-link")),
        None
    );
    assert_eq!(
        parse_selected_generation("profile", Path::new("profile--42-link")),
        None
    );
}

#[test]
fn policy_and_target_validation() {
    let mut p = NixPolicy::default();
    assert_eq!(p.keep, 5);
    assert_eq!(p.keep_since_secs, 14 * 86_400);
    assert!(p.gc);
    assert!(p.gcroots);
    assert!(!p.direnv);
    assert!(p.validate().is_ok());

    p.keep_since_secs = 0; // 0h is allowed
    assert!(p.validate().is_ok());

    p.keep = 0;
    assert!(p.validate().is_err());
    p.keep = 1;

    p.keep_one = true;
    assert!(p.validate().is_err());
    p.direnv = true;
    assert!(p.validate().is_ok());

    p.max_gc_bytes = Some("5G".into());
    assert!(p.validate().is_ok());
    p.gc = false;
    assert!(p.validate().is_err());
    p.gc = true;
    p.max_gc_bytes = Some("--delete-current".into());
    assert!(p.validate().is_err());

    assert!(NixTarget::from_flags(Some(PathBuf::from("/tmp/p")), true, false).is_err());
    assert!(NixTarget::from_flags(Some(PathBuf::from("/tmp/p")), false, true).is_err());
    assert!(NixTarget::from_flags(Some(PathBuf::from("/tmp/p")), false, false).is_ok());
    assert!(reject_delete_current().contains("--delete-current"));
}

#[test]
fn retention_union_protects_selected_newest_and_recent_generations() {
    let dir = TestDir::new("nix-retention");
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
    let old = now - Duration::from_secs(30 * 86_400);
    let recent = now - Duration::from_secs(2 * 86_400);

    // Selected is gen 1 (very old!) -> MUST still be kept!
    // Keep newest 2 -> gens 5 and 6 kept!
    // keep_since 14d -> gen 4 (recent) kept!
    // Only gens 2 and 3 are candidates for removal!
    make_profile(
        dir.path(),
        "profile",
        &[
            (1, old),
            (2, old),
            (3, old),
            (4, recent),
            (5, old),
            (6, old),
        ],
        1,
    );

    let policy = NixPolicy {
        keep: 2,
        keep_since_secs: 14 * 86_400,
        gc: true,
        gcroots: false,
        optimise: true,
        ..NixPolicy::default()
    };
    let whitelist = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let mut ctx = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        policy.clone(),
        test_roots(dir.path(), vec![], &dir.path().join("store")),
        path::current_uid(),
        None,
        "sha256:test".into(),
        &whitelist,
        &denylist,
    );
    ctx.now = now;

    let res = discover_nix(&ctx).expect("discover");
    let unlinks: Vec<&Path> = res
        .actions
        .iter()
        .filter(|a| a.sink == Sink::NixUnlink)
        .map(|a| a.target.relative.as_path())
        .collect();
    assert_eq!(
        unlinks,
        vec![Path::new("profile-2-link"), Path::new("profile-3-link")]
    );

    // Owner commands: one GC depending on unlinks, one optimise depending on GC.
    let gc = res
        .actions
        .iter()
        .find(|a| a.display == "nix store gc")
        .expect("gc action");
    let opt = res
        .actions
        .iter()
        .find(|a| a.display == "nix-store --optimise")
        .expect("optimise action");
    assert_eq!(gc.dependencies.len(), 2);
    assert_eq!(opt.dependencies, vec![gc.id.clone()]);

    // Must seal into a valid immutable Plan with no forbidden commands.
    let plan = build_nix_plan(res, &policy, "sha256:test", true, now).expect("seal plan");
    assert_eq!(plan.actions.len(), 4);
    assert!(plan.validate().is_ok());
}

#[test]
fn stale_selected_generation_skips_unlink() {
    let dir = TestDir::new("nix-stale-selected");
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 86_400);
    let old = now - Duration::from_secs(30 * 86_400);
    make_profile(dir.path(), "profile", &[(1, old), (2, old)], 2);

    let policy = NixPolicy {
        keep: 1,
        keep_since_secs: 0,
        gc: false,
        gcroots: false,
        ..NixPolicy::default()
    };
    let whitelist = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let mut ctx = NixDiscoveryContext::new(
        NixTarget::Profile(dir.path().join("profile")),
        policy.clone(),
        test_roots(dir.path(), vec![], &dir.path().join("store")),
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

    // User switches profile to generation 1 between plan and execution.
    let profile_link = dir.path().join("profile");
    std::fs::remove_file(&profile_link).expect("remove old profile link");
    symlink("profile-1-link", &profile_link).expect("switch profile");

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
    assert!(dir.path().join("profile-1-link").symlink_metadata().is_ok());
}
