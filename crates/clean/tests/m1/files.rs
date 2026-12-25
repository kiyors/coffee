use super::*;

#[test]
fn tmp_scope_enforces_junk_protected_locks_age_symlinks_and_dedupe() {
    let sb = TempSandbox::new("tmp-scope");
    let home = sb.mkdir("home");
    let sys_tmp = sb.mkdir("sys-tmp");
    let user_tmp = sb.mkdir("user-tmp");
    let target_outside = sb.write("keep/real.txt", b"do-not-delete");

    // Shared /tmp entries.
    let old_junk = sb.write("sys-tmp/nix-develop-old", b"junk");
    backdate(&old_junk, Duration::from_secs(2 * 86_400));
    let fresh_junk = sb.write("sys-tmp/dbg.rs", b"fresh");
    let _ = fresh_junk;
    let old_unrelated = sb.write("sys-tmp/random.txt", b"keep");
    backdate(&old_unrelated, Duration::from_secs(2 * 86_400));
    let old_protected = sb.write("sys-tmp/coffee.log", b"protect");
    backdate(&old_protected, Duration::from_secs(2 * 86_400));
    let old_sock_name = sb.write("sys-tmp/foo.sock", b"protect");
    backdate(&old_sock_name, Duration::from_secs(2 * 86_400));

    // $TMPDIR entries.
    for (name, leaf) in [
        ("repo", ".git/config"),
        ("settings", ".env"),
        ("ssh", "id_ed25519"),
        ("tls", "key.pem"),
    ] {
        sb.write(&format!("user-tmp/{name}/{leaf}"), b"keep");
        backdate(&user_tmp.join(name), Duration::from_secs(2 * 86_400));
    }
    let old_user_file = sb.write("user-tmp/scratch.bin", b"data");
    backdate(&old_user_file, Duration::from_secs(2 * 86_400));
    let active_child = sb.write("user-tmp/stale-dir/fresh.txt", b"active");
    backdate(&user_tmp.join("stale-dir"), Duration::from_secs(2 * 86_400));
    let old_lock = sb.write("user-tmp/app.lock", b"lock");
    backdate(&old_lock, Duration::from_secs(2 * 86_400));
    let old_link = user_tmp.join("stale-link");
    std::os::unix::fs::symlink(&target_outside, &old_link).expect("create symlink");
    // Symlink itself is created fresh; only backdate if platform supports, otherwise run with 0s in internal test?
    // Set min_age to 1h and test fresh symlink is skipped; also check protected/lock/junk rules.

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));

    // Duplicate symlink pointing to sys_tmp must be deduped and use SharedSystemTmp rule.
    let alias_tmp = sb.path().join("sys-tmp-alias");
    std::os::unix::fs::symlink(&sys_tmp, &alias_tmp).expect("create root alias");

    let input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Tmp],
        dry_run: false,
        permanent: false,
        tmp_min_age: Duration::from_secs(86_400),
        expected_uid: current_uid(),
        config: &cfg_snap,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: Some(vec![
            TmpRoot {
                path: alias_tmp,
                kind: TmpRootKind::UserTmpDir,
            },
            TmpRoot {
                path: sys_tmp.clone(),
                kind: TmpRootKind::SharedSystemTmp,
            },
            TmpRoot {
                path: user_tmp.clone(),
                kind: TmpRootKind::UserTmpDir,
            },
        ]),
        project_roots: None,
        now: SystemTime::now(),
        nix: None,
        external_path: None,
    };

    let built = engine::discover_and_seal_plan(&input, &mut probe).expect("plan built");
    let names: Vec<String> = built
        .plan
        .actions
        .iter()
        .map(|a| {
            a.target
                .relative
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    // Deduplicated: `random.txt` in sys_tmp MUST NOT be included because SharedSystemTmp wins!
    assert_eq!(names, vec!["nix-develop-old", "scratch.bin"]);
    assert!(!names.contains(&"app.lock".to_string()));
    assert!(!names.contains(&"coffee.log".to_string()));
    assert!(!names.contains(&"foo.sock".to_string()));
    assert!(!names.contains(&"dbg.rs".to_string()));

    // Execute and ensure outside symlink target is untouched.
    let exec_opts = ExecuteOptions {
        home: &home,
        expected_uid: current_uid(),
        config: &cfg_snap,
        denylist: &deny,
        verbose: false,
        sample_volumes: false,
        helper_client: None,
    };
    let res = engine::execute_plan(
        &built,
        &exec_opts,
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(res.exit_code, CleanExitCode::Complete);
    assert!(!old_junk.exists());
    for name in ["repo", "settings", "ssh", "tls"] {
        assert!(user_tmp.join(name).exists());
    }
    assert!(!old_user_file.exists());
    assert!(active_child.exists());
    assert!(old_unrelated.exists());
    assert!(old_lock.exists());
    assert!(target_outside.exists());
}

#[test]
fn clutter_scope_rules_root_validation_cloud_skip_and_symlink_unlink() {
    let sb = TempSandbox::new("clutter-scope");
    // The macOS Nix build sandbox places TMPDIR under `/nix`, which
    // `validate_project_scan_root` intentionally rejects.
    if sb.path().starts_with("/nix") {
        return;
    }
    let home = sb.mkdir("home");
    let proj = sb.mkdir("home/dev/app");
    let cloud = sb.mkdir("home/Dropbox/sync-proj");
    // Exercise a live store path when the fixture runs on Nix.
    let store_fake = if Path::new("/nix/store").is_dir() {
        PathBuf::from("/nix/store/.")
    } else {
        PathBuf::from("/nix/store/0000-test-pkg")
    };

    sb.write("home/dev/app/.DS_Store", b"ds");
    sb.write("home/dev/app/tsconfig.tsbuildinfo", b"ts");
    sb.write("home/dev/app/mod.pyc", b"pyc");
    sb.write("home/dev/app/npm-debug.log", b"log");
    sb.write("home/dev/app/vite.log", b"vlog");
    sb.write("home/dev/app/main.rs", b"keep");
    sb.write("home/dev/app/node_modules/.DS_Store", b"skip-dir");
    sb.write("home/dev/app/cmake-build-debug/.DS_Store", b"skip-cmake");
    sb.write("home/dev/app/__pycache__/a.pyc", b"skip-or-clean");
    sb.write("home/Dropbox/sync-proj/.DS_Store", b"cloud");

    let good_res = proj.join("result");
    std::os::unix::fs::symlink(&store_fake, &good_res).expect("create nix result link");
    let bad_res = proj.join("result-other");
    std::os::unix::fs::symlink("/Users/alice/notes", &bad_res).expect("create non-nix link");

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));

    // Hand-edited invalid roots (`/` and `$HOME`) must be rejected before scanning.
    let roots = vec![
        ResolvedProjectRoot {
            path: PathBuf::from("/"),
            is_cloud: false,
        },
        ResolvedProjectRoot {
            path: home.clone(),
            is_cloud: false,
        },
        ResolvedProjectRoot {
            path: cloud.clone(),
            is_cloud: true,
        },
        ResolvedProjectRoot {
            path: proj.clone(),
            is_cloud: false,
        },
    ];

    let input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Clutter],
        dry_run: false,
        permanent: false,
        tmp_min_age: Duration::from_secs(86_400),
        expected_uid: current_uid(),
        config: &cfg_snap,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: None,
        project_roots: Some(roots),
        now: SystemTime::now(),
        nix: None,
        external_path: None,
    };

    let built = engine::discover_and_seal_plan(&input, &mut probe).expect("plan built");
    let action_names: Vec<String> = built
        .plan
        .actions
        .iter()
        .map(|a| a.target.relative.to_string_lossy().into_owned())
        .collect();

    assert!(action_names.contains(&".DS_Store".into()));
    assert!(action_names.contains(&"tsconfig.tsbuildinfo".into()));
    assert!(action_names.contains(&"mod.pyc".into()));
    assert!(action_names.contains(&"npm-debug.log".into()));
    assert!(action_names.contains(&"vite.log".into()));
    assert!(action_names.contains(&"result".into()));
    // Must not touch source, skipped dirs, or non-/nix/store symlinks.
    assert!(!action_names.contains(&"main.rs".into()));
    assert!(!action_names.iter().any(|n| n.contains("node_modules")));
    assert!(!action_names.iter().any(|n| n.contains("cmake-build-debug")));
    assert!(action_names.contains(&"__pycache__/a.pyc".into()));
    assert!(!action_names.contains(&"result-other".into()));
    // No directory deletions ever planned by clutter.
    assert!(built
        .plan
        .actions
        .iter()
        .all(|a| !matches!(a.target.kind, TargetKind::Directory)));
    // Symlink action uses Unlink kind.
    assert!(built
        .plan
        .actions
        .iter()
        .any(|a| a.target.relative == Path::new("result") && a.kind == ActionKind::Unlink));

    // Cloud root and invalid roots recorded in exclusions/warnings.
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::Cloud));
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::SystemPath));
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.path.ends_with("result-other")));
    assert!(!built.plan.warnings.is_empty());

    // Execute and verify cloud file and non-nix symlink remain.
    let exec_opts = ExecuteOptions {
        home: &home,
        expected_uid: current_uid(),
        config: &cfg_snap,
        denylist: &deny,
        verbose: true,
        sample_volumes: false,
        helper_client: None,
    };
    let res = engine::execute_plan(
        &built,
        &exec_opts,
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(res.exit_code, CleanExitCode::Complete);
    assert!(!proj.join(".DS_Store").exists());
    assert!(std::fs::symlink_metadata(&good_res).is_err());
    assert!(std::fs::symlink_metadata(&bad_res).is_ok());
    assert!(cloud.join(".DS_Store").exists());
    assert!(proj.join("main.rs").exists());
}

#[test]
fn clutter_protects_tracked_files_in_real_git_repo() {
    let sb = TempSandbox::new("clutter-git");
    if sb.path().starts_with("/nix") {
        return;
    }
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let home = sb.mkdir("home");
    let repo = sb.mkdir("home/dev/repo");

    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("HOME", &home)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["config", "commit.gpgsign", "false"]);
    sb.write("home/dev/repo/vite.log", b"tracked vite log");
    sb.write("home/dev/repo/mod.pyc", b"tracked pyc");
    sb.write("home/dev/repo/.DS_Store", b"untracked ds");
    run_git(&["add", "vite.log", "mod.pyc"]);
    run_git(&["commit", "-m", "track artifacts"]);

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let roots = vec![ResolvedProjectRoot {
        path: repo.clone(),
        is_cloud: false,
    }];

    let built = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Clutter],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: Some(roots),
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan built");

    let names: Vec<String> = built
        .plan
        .actions
        .iter()
        .map(|a| a.target.relative.to_string_lossy().into_owned())
        .collect();
    assert!(names.contains(&".DS_Store".into()));
    assert!(!names.contains(&"vite.log".into()));
    assert!(!names.contains(&"mod.pyc".into()));
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.path.ends_with("vite.log") && e.reason == ExclusionReason::Tracked));
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.path.ends_with("mod.pyc") && e.reason == ExclusionReason::Tracked));
}
