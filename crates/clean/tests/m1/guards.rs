use super::*;

#[test]
fn ownership_mismatch_and_unknown_process_probe_fail_closed() {
    let sb = TempSandbox::new("fail-closed");
    let home = sb.mkdir("home");
    sb.write("home/.cache/pnpm/meta.json", b"meta");

    let cfg_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let wrong_uid = current_uid().wrapping_add(1);

    // Wrong UID excludes target.
    let mut ok_probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let built_uid = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Caches],
            dry_run: true,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: wrong_uid,
            config: &cfg_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: None,
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut ok_probe,
    )
    .expect("plan built");
    assert!(built_uid.plan.actions.is_empty());
    assert!(built_uid
        .plan
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::NotOwned));

    // Process probe failure keeps all targets and marks discovery incomplete (exit 1 on execute).
    let mut fail_probe =
        StaticProcessProbe::with_error(ProcessProbeError::timeout(Duration::from_secs(3)));
    let built_fail = engine::discover_and_seal_plan(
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
        &mut fail_probe,
    )
    .expect("plan built");
    assert!(built_fail.plan.actions.is_empty());
    assert!(built_fail.discovery_incomplete);
    let res = engine::execute_plan(
        &built_fail,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg_snap,
            denylist: &deny,
            verbose: false,
            sample_volumes: false,
            helper_client: None,
        },
        &mut fail_probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert_eq!(res.exit_code, CleanExitCode::Partial);
}

#[test]
fn config_drift_and_identity_drift_protect_targets() {
    let sb = TempSandbox::new("drift");
    if sb.path().starts_with("/nix") {
        return;
    }
    let home = sb.mkdir("home");
    let cfg_path = sb.path().join("config.toml");
    let mut cfg = Config::default();
    cfg.write_atomic(&cfg_path, &home).expect("write config");
    let snap = config::load_from_path(&cfg_path, &home).expect("load config");

    let proj = sb.mkdir("home/dev/p");
    let ds = sb.write("home/dev/p/.DS_Store", b"old");

    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));
    let built = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Clutter],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: Some(vec![ResolvedProjectRoot {
                path: proj,
                is_cloud: false,
            }]),
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan built");
    assert_eq!(built.plan.actions.len(), 1);

    // Modify config on disk after planning -> execution refused with exit code 4.
    cfg.add_whitelist_pattern("~/dev/p/.DS_Store", &home)
        .unwrap();
    cfg.write_atomic(&cfg_path, &home).unwrap();
    let err = engine::execute_plan(
        &built,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &snap,
            denylist: &deny,
            verbose: false,
            sample_volumes: false,
            helper_client: None,
        },
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect_err("config drift must refuse execution");
    assert_eq!(err.0, CleanExitCode::Refused);
    assert!(ds.exists());

    // Now re-plan with fresh config, then modify the file bytes (exact identity drift) -> skipped!
    let fresh_snap = default_config_snap(&home);
    let built2 = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Clutter],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &fresh_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: Some(vec![ResolvedProjectRoot {
                path: sb.path().join("home/dev/p"),
                is_cloud: false,
            }]),
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan2");
    std::fs::write(&ds, b"replaced-with-longer-content").unwrap();
    let res2 = engine::execute_plan(
        &built2,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &fresh_snap,
            denylist: &deny,
            verbose: false,
            sample_volumes: false,
            helper_client: None,
        },
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute2");
    assert!(matches!(
        res2.outcomes.values().next(),
        Some(Outcome::Skipped { .. })
    ));
    assert!(ds.exists());
}

#[test]
fn rename_over_inode_replacement_is_skipped() {
    let sb = TempSandbox::new("rename-over");
    if sb.path().starts_with("/nix") {
        return;
    }
    let home = sb.mkdir("home");
    let proj = sb.mkdir("home/dev/p");
    let ds = sb.write("home/dev/p/.DS_Store", b"old");
    let replacement = sb.write("home/dev/p/.DS_Store.new", b"new");
    let fresh_snap = default_config_snap(&home);
    let deny = Denylist::for_home(&home);
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(Vec::new()));

    let built = engine::discover_and_seal_plan(
        &PlanBuildInput {
            home: &home,
            scopes: &[Scope::Clutter],
            dry_run: false,
            permanent: false,
            tmp_min_age: Duration::from_secs(86_400),
            expected_uid: current_uid(),
            config: &fresh_snap,
            denylist: &deny,
            cache_registry: None,
            tmp_roots: None,
            project_roots: Some(vec![ResolvedProjectRoot {
                path: proj,
                is_cloud: false,
            }]),
            now: SystemTime::now(),
            nix: None,
            external_path: None,
        },
        &mut probe,
    )
    .expect("plan built");
    assert_eq!(built.plan.actions.len(), 1);

    // Replace the planned file via atomic rename (new inode, same path and size).
    std::fs::rename(&replacement, &ds).expect("rename replacement over target");

    let res = engine::execute_plan(
        &built,
        &ExecuteOptions {
            home: &home,
            expected_uid: current_uid(),
            config: &fresh_snap,
            denylist: &deny,
            verbose: false,
            sample_volumes: false,
            helper_client: None,
        },
        &mut probe,
        &mut ProgressSink::disabled(),
    )
    .expect("execute");
    assert!(matches!(
        res.outcomes.values().next(),
        Some(Outcome::Skipped { .. })
    ));
    assert_eq!(std::fs::read(&ds).unwrap(), b"new");
}

#[test]
fn source_contains_no_forbidden_external_commands_or_mole_config() {
    let crates_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .to_path_buf();
    let mut files = Vec::new();
    for krate in ["clean-core", "clean-nix", "clean", "purge", "uninstall"] {
        let src_root = crates_dir.join(krate).join("src");
        if src_root.is_dir() {
            collect_rs_files(&src_root, &mut files);
        }
    }
    assert!(!files.is_empty());

    let forbidden = [
        "Command::new(\"nh\")",
        "Command::new(\"mo\")",
        "Command::new(\"sudo\")",
        "Command::new(\"brew\")",
        "Command::new(\"nb\")",
        "Command::new(\"nix-collect-garbage\")",
        "remove_dir_all",
        "space::total_free",
        "space::dir_size",
        ".config/mole",
        "dscacheutil",
        "qlmanage",
    ];
    for file in files {
        let text = std::fs::read_to_string(&file).expect("read source file");
        // Only inspect code lines (ignore doc comments mentioning why they are banned).
        let code_lines: String = text
            .lines()
            .filter(|l| {
                let t = l.trim_start();
                !t.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n");
        for pat in forbidden {
            assert!(
                !code_lines.contains(pat),
                "forbidden pattern `{pat}` found in {}",
                file.display()
            );
        }
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read dir").flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}
