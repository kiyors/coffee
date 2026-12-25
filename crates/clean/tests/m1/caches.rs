use super::*;

#[test]
fn cache_registry_has_exact_targets_and_excludes_forbidden_roots() {
    assert!(!CACHE_REGISTRY.is_empty());
    for spec in CACHE_REGISTRY {
        let joined = format!("{}/{}", spec.allowed_root_rel, spec.target_rel);
        assert!(
            !joined.contains("ms-playwright"),
            "playwright must be excluded: {joined}"
        );
        assert!(
            !joined.contains("Homebrew"),
            "Homebrew cache root must be excluded: {joined}"
        );
        assert!(
            !joined.contains("registry/src"),
            "cargo registry/src must be excluded: {joined}"
        );
        assert!(
            !joined.contains("registry/git"),
            "cargo registry/git must be excluded: {joined}"
        );
        assert!(
            !joined.contains("advisory-db"),
            "advisory-db must be excluded: {joined}"
        );
        assert!(
            !joined.contains("pnpm/store"),
            "pnpm store must be excluded: {joined}"
        );
        if spec.match_kind == CacheMatchKind::Exact {
            assert!(
                !spec.target_rel.is_empty(),
                "exact target must be strictly beneath root"
            );
        }
    }
    assert!(CACHE_REGISTRY
        .iter()
        .any(|s| s.id == "npm-npx-sandbox" && s.match_kind == CacheMatchKind::DirectChildren));
    assert!(CACHE_REGISTRY
        .iter()
        .any(|s| s.id == "cargo-registry-cache"));
    assert!(CACHE_REGISTRY.iter().any(|s| s.id == "t3-logs"));
    assert!(CACHE_REGISTRY.iter().any(|s| s.id == "opencode-logs"));
}

#[test]
fn caches_scope_per_target_process_browser_symlink_and_whitelist() {
    let sb = TempSandbox::new("caches-scope");
    let home = sb.mkdir("home");

    // Populate exact targets + forbidden siblings.
    sb.write("home/.cargo/registry/cache/crate.tar.gz", b"tarball");
    sb.write("home/.cargo/registry/src/lib.rs", b"source");
    sb.write("home/.npm/_npx/0123456789abcdef/pkg.json", b"{}");
    sb.write("home/.npm/_npx/abcdef0123456789/pkg.json", b"{}");
    sb.write("home/.t3/userdata/logs/run.log", b"log");
    sb.write("home/.t3/userdata/db.sqlite", b"db");
    #[cfg(target_os = "macos")]
    sb.write(
        "home/Library/Caches/Google/Chrome/Default/Cache/entry",
        b"cache",
    );
    #[cfg(not(target_os = "macos"))]
    sb.write("home/.cache/google-chrome/Default/Cache/entry", b"cache");
    sb.write(
        "home/Library/Caches/Google/Chrome/Default/Cookies",
        b"cookie",
    );
    sb.write("home/Library/Caches/ms-playwright/chromium/bin", b"runtime");
    sb.write("home/Library/Caches/Homebrew/downloads/a.tar", b"brew");

    // Symlinked cache target must NOT be followed or deleted.
    let outside = sb.write("outside/secret.txt", b"keep-me");
    sb.mkdir("home/.cache");
    std::os::unix::fs::symlink(outside.parent().unwrap(), home.join(".cache/nix"))
        .expect("create symlinked cache");

    sb.write("home/.npm/_npx/not-a-hash/work", b"keep");
    sb.write("home/.npm/_npx/aaaaaaaaaaaaaaaa/.env", b"keep");
    // Whitelist abcdef0123456789.
    let mut cfg = Config::default();
    cfg.add_whitelist_pattern("~/.npm/_npx/abcdef0123456789", &home)
        .expect("add whitelist");
    let wl = cfg.validate(&home).expect("validate");
    let snap_cfg = ConfigSnapshot {
        fingerprint: cfg.fingerprint(),
        config: cfg,
        whitelist: wl,
        source_path: None,
        loaded_from_disk: false,
    };

    // rustc reading registry/src must NOT block registry/cache; Chrome exe DOES block Chrome cache.
    let proc_snap = ProcessSnapshot::from_records(vec![
        ProcessRecord {
            pid: 1001,
            exe: Some(PathBuf::from("/usr/bin/rustc")),
            cwd: Some(home.join(".cargo/registry/src")),
            open_fds: vec![home.join(".cargo/registry/src/lib.rs")],
            mappings: vec![],
            args: vec!["rustc".into()],
        },
        ProcessRecord {
            pid: 1002,
            exe: Some(PathBuf::from(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            )),
            cwd: Some(PathBuf::from("/")),
            open_fds: vec![],
            mappings: vec![],
            args: vec!["Google Chrome".into()],
        },
    ]);
    let mut probe = StaticProcessProbe::with_snapshot(proc_snap);
    let deny = Denylist::for_home(&home);

    let input = PlanBuildInput {
        home: &home,
        scopes: &[Scope::Caches],
        dry_run: false,
        permanent: false,
        tmp_min_age: Duration::from_secs(86_400),
        expected_uid: current_uid(),
        config: &snap_cfg,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: None,
        project_roots: None,
        now: SystemTime::now(),
        nix: None,
        external_path: None,
    };

    let built = engine::discover_and_seal_plan(&input, &mut probe).expect("plan built");
    let paths: Vec<PathBuf> = built
        .plan
        .actions
        .iter()
        .map(|a| a.target.full_path())
        .collect();

    assert!(paths.iter().any(|p| p.ends_with(".cargo/registry/cache")));
    assert!(paths
        .iter()
        .any(|p| p.ends_with(".npm/_npx/0123456789abcdef")));
    assert!(paths.iter().any(|p| p.ends_with(".t3/userdata/logs")));

    // Excluded items must never appear in actions.
    assert!(!paths.iter().any(|p| p.ends_with(".cargo/registry/src")));
    assert!(!paths
        .iter()
        .any(|p| p.ends_with(".npm/_npx/abcdef0123456789")));
    assert!(!paths.iter().any(|p| p.ends_with(".t3/userdata/db.sqlite")));
    assert!(!paths
        .iter()
        .any(|p| p.to_string_lossy().contains("Google/Chrome")));
    assert!(!paths
        .iter()
        .any(|p| p.to_string_lossy().contains("Cookies")));
    assert!(!paths
        .iter()
        .any(|p| p.to_string_lossy().contains("ms-playwright")));
    assert!(!paths
        .iter()
        .any(|p| p.to_string_lossy().contains("Homebrew")));
    assert!(!paths.iter().any(|p| p.ends_with(".cache/nix")));

    // Exclusions record reasons accurately.
    assert!(built
        .plan
        .exclusions
        .iter()
        .any(|e| e.path.ends_with(".npm/_npx/abcdef0123456789")
            && e.reason == ExclusionReason::Whitelisted));
    assert!(built.plan.exclusions.iter().any(|e| {
        let p = e.path.to_string_lossy();
        (p.ends_with("Chrome/Default/Cache") || p.ends_with("google-chrome/Default/Cache"))
            && e.reason == ExclusionReason::ActiveProcess
    }));

    // Execute plan and verify protected items survive.
    let exec_opts = ExecuteOptions {
        home: &home,
        expected_uid: current_uid(),
        config: &snap_cfg,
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
    .expect("execute succeeds");
    assert_eq!(res.exit_code, CleanExitCode::Complete);
    assert!(!home.join(".cargo/registry/cache").exists());
    assert!(home.join(".cargo/registry/src/lib.rs").exists());
    assert!(home.join(".npm/_npx/not-a-hash/work").exists());
    assert!(home.join(".npm/_npx/aaaaaaaaaaaaaaaa/.env").exists());
    assert!(!home.join(".npm/_npx/0123456789abcdef").exists());
    assert!(home.join(".npm/_npx/abcdef0123456789/pkg.json").exists());
    assert!(home.join(".t3/userdata/db.sqlite").exists());
    assert!(outside.exists());
}
