use super::*;

#[test]
fn registry_has_exact_34_enabled_and_8_deferred_unique_entries() {
    assert_eq!(ENABLED_TARGET_COUNT, 34);
    assert_eq!(DEFERRED_TARGET_COUNT, 8);
    assert_eq!(PURGE_TARGETS.len(), TOTAL_TARGET_COUNT);
    assert_eq!(enabled_targets().count(), 34);
    assert_eq!(deferred_targets().count(), 8);

    let mut names = BTreeSet::new();
    for entry in PURGE_TARGETS {
        assert!(names.insert(entry.name), "duplicate name: {}", entry.name);
        assert!(!entry.proof_summary.trim().is_empty());
        assert!(!entry.non_targets.is_empty());
    }

    let expected_deferred = [
        "out",
        ".vite",
        ".cache",
        "cmake-build-debug",
        "cmake-build-release",
        "_build",
        ".bloop",
        ".metals",
    ];
    let actual_deferred: Vec<&str> = deferred_targets().map(|e| e.name).collect();
    assert_eq!(actual_deferred, expected_deferred);

    assert_eq!(
        lookup_target("node_modules").map(|e| e.status),
        Some(TargetStatus::Enabled)
    );
    assert_eq!(
        lookup_target("out").map(|e| e.status),
        Some(TargetStatus::Deferred)
    );
    assert!(lookup_target("nonexistent-target").is_none());

    let err_unknown = resolve_target_filter(&["bogus".into()]).unwrap_err();
    assert!(err_unknown.starts_with("coffee:"));
    let err_deferred = resolve_target_filter(&[".vite".into()]).unwrap_err();
    assert!(err_deferred.starts_with("coffee:"));
    assert!(err_deferred.contains("deferred"));

    let selected = resolve_target_filter(&["node_modules".into(), "target".into()]).unwrap();
    assert_eq!(selected.len(), 2);

    let table = format_targets_table(false).unwrap();
    assert!(table.contains("node_modules"));
    assert!(table.contains("deferred"));
    let json = format_targets_table(true).unwrap();
    let decoded: Vec<TargetInfo> = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.len(), TOTAL_TARGET_COUNT);
}

#[test]
fn purge_args_validate_bounds_and_parse_subcommands() {
    let parsed = TestCli::try_parse_from([
        "purge",
        "--dry-run",
        "--yes",
        "--min-age",
        "14d",
        "--max-depth",
        "8",
        "--include-empty",
        "--allow-cloud",
        "--target",
        "node_modules",
        "--target",
        "target",
        "--json",
        "--quiet",
        "--no-progress",
        "--no-color",
        "--verbose",
        "/tmp/projects",
    ])
    .expect("parse args");
    let v = parsed.purge.validate().expect("valid");
    assert_eq!(v.min_age, Duration::from_secs(14 * ONE_DAY_SECS));
    assert_eq!(v.max_depth, 8);
    assert_eq!(v.targets.len(), 2);
    assert!(parsed.purge.dry_run && parsed.purge.yes && parsed.purge.include_empty);
    assert!(parsed.purge.allow_cloud && parsed.purge.json && parsed.purge.verbose);

    let defaults = config::PurgeConfig {
        min_age: Some("4d".into()),
        max_depth: 2,
    };
    let inherited = PurgeArgs::default()
        .validate_with_config(&defaults)
        .unwrap();
    assert_eq!(inherited.min_age, Duration::from_secs(4 * ONE_DAY_SECS));
    assert_eq!(inherited.max_depth, 2);
    assert_eq!(
        parsed
            .purge
            .validate_with_config(&defaults)
            .unwrap()
            .max_depth,
        8
    );

    let mut zero = PurgeArgs {
        min_age: Some("0".into()),
        ..Default::default()
    };
    assert!(zero.validate().unwrap_err().starts_with("coffee:"));
    zero.min_age = Some("0h".into());
    assert!(zero.validate().unwrap_err().starts_with("coffee:"));
    zero.min_age = Some("30m".into());
    assert!(zero.validate().unwrap_err().starts_with("coffee:"));

    let mut bad_depth = PurgeArgs {
        max_depth: Some(0),
        ..Default::default()
    };
    assert!(bad_depth.validate().unwrap_err().starts_with("coffee:"));
    bad_depth.max_depth = Some(13);
    assert!(bad_depth.validate().unwrap_err().starts_with("coffee:"));

    let list_cli = TestCli::try_parse_from(["purge", "--list-targets"]).unwrap();
    assert!(list_cli.purge.list_targets);

    let roots_cli = TestCli::try_parse_from(["purge", "roots", "add", "/tmp/work"]).unwrap();
    assert!(matches!(
        roots_cli.purge.command,
        Some(PurgeCommand::Roots(PurgeRootsArgs {
            action: PurgeRootsCommand::Add { .. }
        }))
    ));
}

#[test]
fn purge_roots_subcommands_manage_config_atomically() {
    let dir = TestDir::new("purge-roots");
    if dir.path().starts_with("/nix") {
        return;
    }
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let dev = home.join("dev");
    let cloud = home.join("Dropbox/myproj");
    fs::create_dir_all(&dev).unwrap();
    fs::create_dir_all(&cloud).unwrap();

    let cfg_path = config::config_path_from(Some(&xdg), Some(&home)).unwrap();
    assert!(cfg_path.to_string_lossy().contains("coffee/config.toml"));
    assert!(!cfg_path.to_string_lossy().contains("mole"));

    // Reject home and system roots.
    assert!(roots_add(&cfg_path, &home, &home).is_err());
    assert!(roots_add(&cfg_path, &home, Path::new("/")).is_err());

    let added_dev = roots_add(&cfg_path, &home, &dev).expect("add dev");
    assert!(!added_dev.is_cloud);
    let added_cloud = roots_add(&cfg_path, &home, &cloud).expect("add cloud");
    assert!(added_cloud.is_cloud);

    let list = roots_list(&cfg_path, &home).expect("list");
    assert_eq!(list.len(), 2);
    let rendered = format_roots_list(&list);
    assert!(rendered.contains("[cloud]"));

    assert!(roots_remove(&cfg_path, &home, &dev).expect("remove dev"));
    assert!(!roots_remove(&cfg_path, &home, &dev).expect("remove again"));

    // Unknown key in config must fail closed.
    fs::write(&cfg_path, "version = 1\nbogus_key = 123\n").unwrap();
    assert!(roots_list(&cfg_path, &home).is_err());
}

#[test]
fn effective_roots_precedence_and_cloud_validation() {
    assert_eq!(DEFAULT_PROJECT_ROOTS.len(), 15);
    let dir = TestDir::new("effective-roots");
    if dir.path().starts_with("/nix") {
        return;
    }
    let home = dir.path().join("home");
    let default_dev = home.join("dev");
    let cfg_root = home.join("cfg_projects");
    let cli_root = home.join("cli_projects");
    let cloud_root = home.join("Dropbox/work");
    for p in [&default_dev, &cfg_root, &cli_root, &cloud_root] {
        fs::create_dir_all(p).unwrap();
    }

    let empty_cfg = Config::default();
    let defaults = resolve_effective_roots(&[], &empty_cfg, &home, false).unwrap();
    assert_eq!(defaults.roots.len(), 1);
    assert_eq!(defaults.roots[0].source, RootSource::Default);

    let mut cfg = Config::default();
    cfg.projects
        .roots
        .push(cfg_root.to_string_lossy().into_owned());
    let from_cfg = resolve_effective_roots(&[], &cfg, &home, false).unwrap();
    assert_eq!(from_cfg.roots.len(), 1);
    assert_eq!(from_cfg.roots[0].source, RootSource::Config);

    let from_cli =
        resolve_effective_roots(std::slice::from_ref(&cli_root), &cfg, &home, false).unwrap();
    assert_eq!(from_cli.roots.len(), 1);
    assert_eq!(from_cli.roots[0].source, RootSource::Cli);

    let err_cloud =
        resolve_effective_roots(std::slice::from_ref(&cloud_root), &cfg, &home, false).unwrap_err();
    assert!(err_cloud.starts_with("coffee:"));
    assert!(err_cloud.contains("--allow-cloud"));

    let allowed_cloud = resolve_effective_roots(&[cloud_root], &cfg, &home, true).unwrap();
    assert_eq!(allowed_cloud.roots.len(), 1);
    assert!(allowed_cloud.roots[0].is_cloud);
    assert!(!allowed_cloud.warnings.is_empty());
}

#[test]
fn purge_module_contains_no_forbidden_calls() {
    fn walk(dir: &Path, forbidden: &[&str]) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().and_then(|n| n.to_str());
            if path.is_dir() {
                if name == Some("tests") {
                    continue;
                }
                walk(&path, forbidden);
                continue;
            }
            if name == Some("tests.rs") {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            for (idx, line) in text.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//")
                    || trimmed.starts_with("/*")
                    || trimmed.starts_with('*')
                {
                    continue;
                }
                for pat in forbidden {
                    assert!(
                        !line.contains(pat),
                        "forbidden pattern `{pat}` in {}:{}: {line}",
                        path.display(),
                        idx + 1
                    );
                }
            }
        }
    }

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        concat!("remove_dir", "_all"),
        concat!("nix-collect", "-garbage"),
        concat!("mo ", "purge"),
        concat!("brew ", "cleanup"),
        concat!("nb ", "cleanup"),
        concat!("pnpm store ", "prune"),
    ];
    walk(&dir, &forbidden);
}

#[test]
fn roots_command_dispatcher_formats_output_and_handles_missing_remove() {
    let dir = TestDir::new("roots-dispatch");
    if dir.path().starts_with("/nix") {
        return;
    }
    let home = dir.path().join("home");
    let xdg = dir.path().join("xdg");
    let work = home.join("work");
    let cloud = home.join("OneDrive/proj");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&cloud).unwrap();
    let cfg_path = config::config_path_from(Some(&xdg), Some(&home)).unwrap();

    let empty = run_roots_command(&PurgeRootsCommand::List, &cfg_path, &home).unwrap();
    assert!(empty.contains("compiled defaults"));

    let add_msg = run_roots_command(
        &PurgeRootsCommand::Add { path: work.clone() },
        &cfg_path,
        &home,
    )
    .unwrap();
    assert!(add_msg.contains("Added"));

    let cloud_msg =
        run_roots_command(&PurgeRootsCommand::Add { path: cloud }, &cfg_path, &home).unwrap();
    assert!(cloud_msg.contains("[cloud]"));

    let rem_msg = run_roots_command(
        &PurgeRootsCommand::Remove { path: work.clone() },
        &cfg_path,
        &home,
    )
    .unwrap();
    assert!(rem_msg.contains("Removed"));

    let rem_err =
        run_roots_command(&PurgeRootsCommand::Remove { path: work }, &cfg_path, &home).unwrap_err();
    assert!(rem_err.starts_with("coffee:"));
}

#[test]
fn recent_artifacts_require_the_picker_or_an_explicit_age() {
    let args = PurgeArgs::default();
    let mut defaults = config::PurgeConfig::default();
    let age = |args: &PurgeArgs, cfg: &config::PurgeConfig, picker| {
        args.validate_for_run(cfg, picker)
            .unwrap()
            .min_age
            .as_secs()
    };
    assert_eq!(age(&args, &defaults, true), 3600);
    assert_eq!(age(&args, &defaults, false), 7 * ONE_DAY_SECS);
    defaults.min_age = Some("7d".into());
    assert_eq!(age(&args, &defaults, true), 7 * ONE_DAY_SECS);
    let custom = PurgeArgs {
        min_age: Some("2d".into()),
        ..args
    };
    assert_eq!(age(&custom, &defaults, true), 2 * ONE_DAY_SECS);
    assert_eq!(age(&custom, &defaults, false), 2 * ONE_DAY_SECS);
}
