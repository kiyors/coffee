use super::*;

#[test]
fn git_runner_guards_tracked_ignored_timeout_and_error() {
    let dir = TestDir::new("git-guard");
    let repo = dir.path().join("repo");
    let target = repo.join("target");
    fs::create_dir_all(&target).unwrap();
    let repo_phys = repo.canonicalize().unwrap();
    let target_phys = target.canonicalize().unwrap();

    assert!(fixed_git_prefix().contains(&"--no-pager".to_string()));
    assert!(fixed_git_prefix()
        .iter()
        .any(|a| a == "core.fsmonitor=false"));
    assert!(fixed_git_prefix()
        .iter()
        .any(|a| a == "core.hooksPath=/dev/null"));
    let env = reduced_git_env();
    assert!(env.contains(&("GIT_TERMINAL_PROMPT", "0")));
    assert!(env.contains(&("GIT_OPTIONAL_LOCKS", "0")));
    assert!(env.contains(&("LC_ALL", "C")));

    let ignored = FakeGitRunner {
        mode: GitFakeMode::CleanIgnored {
            repo_root: repo_phys.clone(),
        },
        calls: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        check_candidate_git(&ignored, &target_phys, Duration::from_secs(5), None),
        GitVerdict::Clean { ignored: true, .. }
    ));

    let tracked = FakeGitRunner {
        mode: GitFakeMode::Tracked {
            repo_root: repo_phys,
            sample: "target/kept.bin".into(),
        },
        calls: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        check_candidate_git(&tracked, &target_phys, Duration::from_secs(5), None),
        GitVerdict::Tracked { .. }
    ));

    let timed_out = FakeGitRunner {
        mode: GitFakeMode::Timeout,
        calls: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        check_candidate_git(&timed_out, &target_phys, Duration::from_secs(5), None),
        GitVerdict::Unknown { .. }
    ));

    let errored = FakeGitRunner {
        mode: GitFakeMode::Error("boom".into()),
        calls: Mutex::new(Vec::new()),
    };
    assert!(matches!(
        check_candidate_git(&errored, &target_phys, Duration::from_secs(5), None),
        GitVerdict::Unknown { .. }
    ));

    // Confirm discovery emits Proof::GitIgnored when Git reports ignored.
    let home = dir.path().join("home");
    let root = home.join("dev");
    let proj = root.join("app");
    let now = SystemTime::now();
    let old = old_time(now);
    write_old_file(&proj.join("Cargo.toml"), b"x", old);
    write_old_file(&proj.join("Cargo.lock"), b"x", old);
    write_old_file(&proj.join("target/a"), b"x", old);
    set_mtime(&proj.join("target"), old);
    let proj_phys = proj.canonicalize().unwrap();
    let wl = Whitelist::empty();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git_ign = FakeGitRunner {
        mode: GitFakeMode::CleanIgnored {
            repo_root: proj_phys,
        },
        calls: Mutex::new(Vec::new()),
    };
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(
        &home,
        &wl,
        &enabled,
        now,
        &NoProcessProbe,
        &git_ign,
        &launchd,
    );
    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 1);
    assert!(matches!(res.actions[0].proof, Proof::GitIgnored { .. }));
    assert!(!git_ign.calls.lock().unwrap().is_empty());

    let effective = one_root(&root);
    crate::walk::revalidate_candidate(&res.actions[0], &effective, &ctx).unwrap();
    let changed = DiscoveryContext {
        git_runner: &tracked,
        ..ctx
    };
    assert!(crate::walk::revalidate_candidate(&res.actions[0], &effective, &changed).is_err());
    fs::create_dir(proj.join("target/.git")).unwrap();
    assert!(crate::walk::revalidate_candidate(&res.actions[0], &effective, &ctx).is_err());
    fs::remove_dir(proj.join("target/.git")).unwrap();
    set_mtime(&proj.join("target"), old);

    // Non-ignored clean target in a Git repo uses Proof::ManifestRecord and records NoTrackedContent.
    let git_clean = FakeGitRunner {
        mode: GitFakeMode::CleanNotIgnored {
            repo_root: proj.canonicalize().unwrap(),
        },
        calls: Mutex::new(Vec::new()),
    };
    let ctx_clean = default_ctx(
        &home,
        &wl,
        &enabled,
        now,
        &NoProcessProbe,
        &git_clean,
        &launchd,
    );
    let res_clean = discover_purge_candidates(&[one_root(&root)], &ctx_clean);
    assert_eq!(res_clean.actions.len(), 1);
    assert!(matches!(
        res_clean.actions[0].proof,
        Proof::ManifestRecord { .. }
    ));
    assert!(res_clean.actions[0]
        .guards
        .iter()
        .any(|g| matches!(g, clean::plan::Guard::NoTrackedContent { .. })));

    // Unknown process probe must fail closed and keep.
    let ctx_unk = default_ctx(
        &home,
        &wl,
        &enabled,
        now,
        &UnknownProcessProbe,
        &git_ign,
        &launchd,
    );
    let res_unk = discover_purge_candidates(&[one_root(&root)], &ctx_unk);
    assert!(res_unk.actions.is_empty());
    assert_eq!(res_unk.exclusions[0].reason, ExclusionReason::UnknownProbe);
}

#[test]
fn real_git_accepts_ignored_literal_path_and_rechecks_index() {
    // The offline Nix package build does not necessarily provide Git.
    let git = SystemGitRunner::default();
    let repo = TestDir::new("git-literal");
    let run = |args: &[&str]| {
        git.run(
            repo.path(),
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            DEFAULT_GIT_TIMEOUT,
            None,
        )
    };
    let Ok(init) = run(&["init", "-q"]) else {
        return;
    };
    assert!(init.succeeded(), "{init:?}");
    let dir = repo.path().join("project[1]/target");
    fs::create_dir_all(&dir).unwrap();
    fs::write(repo.path().join(".gitignore"), "target/\n").unwrap();
    fs::write(dir.join("keep"), "authored").unwrap();
    let check = || check_candidate_git(&git, &dir, DEFAULT_GIT_TIMEOUT, None);
    assert!(
        matches!(check(), GitVerdict::Clean { ignored: true, .. }),
        "{:?}",
        check()
    );
    assert!(
        run(&["add", "-f", "--", ":(literal)project[1]/target/keep"])
            .unwrap()
            .succeeded()
    );
    assert!(matches!(check(), GitVerdict::Tracked { .. }));
    assert!(matches!(
        clean::scopes::git_protection(&dir.join("keep")),
        Some((ExclusionReason::Tracked, _))
    ));
}
