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
    assert!(CACHE_REGISTRY
        .iter()
        .any(|s| s.id == "t3-preview-cache-macos"
            && matches!(s.match_kind, CacheMatchKind::PartitionCacheSubtrees { .. })));
    assert!(CACHE_REGISTRY
        .iter()
        .any(|s| s.id == "brave-app-support-cache-macos"
            && s.match_kind == CacheMatchKind::BrowserCacheSubtrees));
    assert!(
        CACHE_REGISTRY
            .iter()
            .any(|s| s.id == "brave-crx-cache-macos"
                && s.match_kind == CacheMatchKind::DirectChildren)
    );
    assert!(CACHE_REGISTRY
        .iter()
        .any(|s| s.id == "mac-geod-tmp" && s.match_kind == CacheMatchKind::DirectChildren));
}

#[test]
fn caches_scope_per_target_process_browser_symlink_and_whitelist() {
    let sb = TempSandbox::new("caches-scope");
    let home = sb.mkdir("home");

    sb.write("home/.cache/nvim/luac/foo", b"cache");
    sb.write("home/.cache/nvim/snacks/image/thumb", b"cache");
    sb.write("home/.cache/nvim/snacks/history", b"keep");
    sb.write("home/.cache/vicinae/clipboard-example", b"keep");
    sb.write("home/.cache/vicinae/images/icon", b"cache");
    sb.write("home/.zcompdump/work", b"keep");
    #[cfg(target_os = "macos")]
    {
        sb.write(
            "home/Library/Application Support/obsidian/DawnGraphiteCache/data",
            b"cache",
        );
        sb.write(
            "home/Library/Application Support/obsidian/Local Storage/data",
            b"keep",
        );
        sb.write(
            "home/Library/Caches/com.apple.parsecd/spotlight_stopword.map",
            b"cache",
        );
        sb.write(
            "home/Library/Caches/com.apple.parsecd/CustomFeedback/note",
            b"keep",
        );
        sb.write(
            "home/Library/Caches/t3code-updater/pending/update.zip",
            b"keep",
        );
    }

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
    assert!(!home.join(".cache/nvim/luac").exists());
    assert!(!home.join(".cache/nvim/snacks/image").exists());
    assert!(home.join(".cache/nvim/snacks/history").exists());
    assert!(home.join(".cache/vicinae/clipboard-example").exists());
    assert!(!home.join(".cache/vicinae/images").exists());
    assert!(home.join(".zcompdump/work").exists());
    #[cfg(target_os = "macos")]
    {
        assert!(!home
            .join("Library/Application Support/obsidian/DawnGraphiteCache")
            .exists());
        assert!(home
            .join("Library/Application Support/obsidian/Local Storage/data")
            .exists());
        assert!(!home
            .join("Library/Caches/com.apple.parsecd/spotlight_stopword.map")
            .exists());
        assert!(home
            .join("Library/Caches/com.apple.parsecd/CustomFeedback/note")
            .exists());
        assert!(home
            .join("Library/Caches/t3code-updater/pending/update.zip")
            .exists());
    }
    let mut bytes = Vec::new();
    report::ReportMode::Human { verbose: false }
        .write_to(
            &mut bytes,
            &built.plan,
            &res.outcomes,
            &res.accounting,
            res.status,
        )
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(
        text.contains("Google Chrome cache") && text.contains("in use"),
        "{text}"
    );
}

#[test]
fn cache_tree_unlinks_symlinks_to_protected_paths_without_deleting_targets() {
    let sb = TempSandbox::new("caches-symlink-inside");
    let home = sb.mkdir("home");
    let docs = sb.mkdir("home/Documents");
    let notes = sb.write("home/Documents/notes.md", b"keep notes");
    let cache = sb.mkdir("home/.npm/_cacache");
    sb.write("home/.npm/_cacache/content", b"cache data");

    std::os::unix::fs::symlink(&docs, cache.join("link-docs")).expect("create docs symlink");
    std::os::unix::fs::symlink("/etc/hosts", cache.join("link-hosts")).expect("create etc symlink");

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let built = engine::discover_and_seal_plan(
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
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan built");
    assert!(built
        .plan
        .actions
        .iter()
        .any(|a| a.target.full_path().ends_with(".npm/_cacache")));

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
    assert!(!cache.exists());
    assert!(notes.exists(), "symlinked Documents directory must survive");
    assert!(std::fs::symlink_metadata(&docs).is_ok());
    assert!(Path::new("/etc/hosts").exists());
}

#[test]
fn cache_tree_with_regular_whitelisted_descendant_is_not_planned() {
    let sb = TempSandbox::new("caches-protected-descendant");
    let home = sb.mkdir("home");
    let cache = sb.mkdir("home/.npm/_cacache");
    let keep = sb.write("home/.npm/_cacache/keep.txt", b"keep");

    let mut cfg = Config::default();
    cfg.add_whitelist_pattern("~/.npm/_cacache/keep.txt", &home)
        .expect("add whitelist");
    let wl = cfg.validate(&home).expect("validate");
    let cfg_snap = ConfigSnapshot {
        fingerprint: cfg.fingerprint(),
        config: cfg,
        whitelist: wl,
        source_path: None,
        loaded_from_disk: false,
    };
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let built = engine::discover_and_seal_plan(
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
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan built");

    assert!(!built
        .plan
        .actions
        .iter()
        .any(|a| a.target.full_path().ends_with(".npm/_cacache")));
    assert!(built.plan.exclusions.iter().any(|e| {
        e.path.ends_with(".npm/_cacache") && e.reason == ExclusionReason::Whitelisted
    }));
    assert!(keep.exists());
    assert!(cache.join("keep.txt").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn t3_preview_brave_support_and_geod_tmp_respect_leaves_and_owners() {
    let sb = TempSandbox::new("caches-new-macos-targets");
    let home = sb.mkdir("home");

    // T3 Code preview partitions: only Cache & Code Cache inside t3code-preview-*.
    sb.write(
        "home/Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Cache/entry",
        b"cache",
    );
    sb.write(
        "home/Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Code Cache/js",
        b"code",
    );
    sb.write(
        "home/Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Cookies",
        b"keep",
    );
    sb.write(
        "home/Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Service Worker/CacheStorage/x",
        b"keep",
    );
    sb.write(
        "home/Library/Application Support/t3code-v2/Partitions/other-partition/Cache/entry",
        b"keep",
    );

    // Brave Application Support: browser cache subtrees + component_crx_cache children.
    sb.write(
        "home/Library/Application Support/BraveSoftware/Brave-Browser/Default/GPUCache/data",
        b"gpu",
    );
    sb.write(
        "home/Library/Application Support/BraveSoftware/Brave-Browser/GraphiteDawnCache/data",
        b"dawn",
    );
    sb.write(
        "home/Library/Application Support/BraveSoftware/Brave-Browser/Default/Cookies",
        b"keep",
    );
    sb.write(
        "home/Library/Application Support/BraveSoftware/Brave-Browser/Default/Service Worker/CacheStorage/x",
        b"keep",
    );
    sb.write(
        "home/Library/Application Support/BraveSoftware/Brave-Browser/component_crx_cache/item",
        b"crx",
    );

    // Geod temp files: direct children only, keep tmp directory itself.
    sb.write(
        "home/Library/Containers/com.apple.geod/Data/tmp/temp.dat",
        b"tmp",
    );

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let input = PlanBuildInput {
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
        now: SystemTime::now(),
        nix: None,
        external_path: None,
    };

    // Running owners must block their respective caches.
    let mut busy_probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![
        ProcessRecord {
            pid: 2001,
            exe: Some(PathBuf::from(
                "/Applications/T3 Code (Nightly).app/Contents/MacOS/T3 Code (Nightly)",
            )),
            ..Default::default()
        },
        ProcessRecord {
            pid: 2002,
            exe: Some(PathBuf::from(
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            )),
            ..Default::default()
        },
        ProcessRecord {
            pid: 2003,
            exe: Some(PathBuf::from(
                "/System/Library/PrivateFrameworks/GeoServices.framework/Versions/A/XPCServices/com.apple.geod.xpc/Contents/MacOS/com.apple.geod",
            )),
            ..Default::default()
        },
    ]));
    let blocked = engine::discover_and_seal_plan(&input, &mut busy_probe).expect("plan built");
    assert!(blocked.plan.actions.is_empty());
    assert!(blocked
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::ActiveProcess
            && e.path.to_string_lossy().contains("t3code-preview-abc123")));
    assert!(blocked
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::ActiveProcess
            && e.path.to_string_lossy().contains("component_crx_cache")));
    assert!(blocked
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::ActiveProcess
            && e.path.to_string_lossy().contains("com.apple.geod/Data/tmp")));

    // When owners are idle, only exact safe leaves/children are deleted.
    let mut idle_probe =
        StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let built = engine::discover_and_seal_plan(&input, &mut idle_probe).expect("plan built");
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
        &mut idle_probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(res.exit_code, CleanExitCode::Complete);

    assert!(!home
        .join("Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Cache")
        .exists());
    assert!(!home
        .join("Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Code Cache")
        .exists());
    assert!(home
        .join("Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Cookies")
        .exists());
    assert!(home
        .join("Library/Application Support/t3code-v2/Partitions/t3code-preview-abc123/Service Worker/CacheStorage/x")
        .exists());
    assert!(home
        .join("Library/Application Support/t3code-v2/Partitions/other-partition/Cache/entry")
        .exists());

    assert!(!home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/Default/GPUCache")
        .exists());
    assert!(!home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/GraphiteDawnCache")
        .exists());
    assert!(home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/Default/Cookies")
        .exists());
    assert!(home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/Default/Service Worker/CacheStorage/x")
        .exists());
    assert!(home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/component_crx_cache")
        .is_dir());
    assert!(!home
        .join("Library/Application Support/BraveSoftware/Brave-Browser/component_crx_cache/item")
        .exists());

    assert!(home
        .join("Library/Containers/com.apple.geod/Data/tmp")
        .is_dir());
    assert!(!home
        .join("Library/Containers/com.apple.geod/Data/tmp/temp.dat")
        .exists());
}
