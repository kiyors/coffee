use super::*;

#[test]
fn cli_defaults_and_scope_constraints() {
    let def = parse_clean(&[]).validate().expect("default clean valid");
    let mut scopes = vec![Scope::Nix, Scope::Caches, Scope::Tmp, Scope::Clutter];
    if cfg!(target_os = "macos") {
        scopes.insert(1, Scope::System);
        scopes.push(Scope::Orphans);
    }
    scopes.push(Scope::Tools);
    assert_eq!(def.scopes, scopes);
    for args in [vec![], vec!["all"], vec!["--all"]] {
        let full = parse_clean(&args).validate().unwrap();
        assert_eq!(full.scopes, scopes);
        let nix = full.nix.unwrap();
        assert!(nix.system && nix.all_users && nix.direnv && !nix.no_gc);
        assert_eq!((nix.keep, nix.keep_since.as_secs()), (1, 0));
    }
    for args in [
        vec!["--user-only"],
        vec!["--no-system"],
        vec!["--no-nix", "--user-only"],
    ] {
        assert!(!parse_clean(&args)
            .validate()
            .unwrap()
            .scopes
            .contains(&Scope::System));
    }
    assert_eq!(
        parse_clean(&["system"]).validate().is_ok(),
        cfg!(target_os = "macos")
    );
    if !cfg!(target_os = "macos") {
        let err = parse_clean(&["system"]).validate().unwrap_err();
        assert!(err.contains("macOS"), "{err}");
    }
    let user_only_system = parse_clean(&["system", "--user-only"])
        .validate()
        .unwrap_err();
    assert!(user_only_system.contains("macOS"), "{user_only_system}");
    assert!(!parse_clean(&["all", "--no-system"])
        .validate()
        .unwrap()
        .scopes
        .contains(&Scope::System));
    assert_eq!(
        parse_clean(&["--no-nix"])
            .validate()
            .unwrap()
            .scopes
            .contains(&Scope::System),
        cfg!(target_os = "macos")
    );
    let user = parse_clean(&["--user-only", "--no-direnv"])
        .validate()
        .unwrap()
        .nix
        .unwrap();
    assert!(!user.system && !user.all_users && !user.direnv);
    assert!(parse_clean(&["--no-nix"]).validate().unwrap().nix.is_none());
    assert!(!parse_clean(&["--no-tools"])
        .validate()
        .unwrap()
        .scopes
        .contains(&Scope::Tools));
    assert_eq!(
        parse_clean(&["tools"]).validate().unwrap().scopes,
        vec![Scope::Tools]
    );
    let explicit = parse_clean(&["nix"]).validate().unwrap().nix.unwrap();
    assert_eq!(
        (explicit.keep, explicit.keep_since.as_secs()),
        (5, 14 * 86400)
    );
    assert_eq!(def.tmp_min_age, Duration::from_secs(86_400));

    // Invalid combinations rejected with coffee: errors.
    let bad_cases: &[(&[&str], &str)] = &[
        (
            &["external", "caches", "--path", "/Volumes/Ext"],
            "exclusive",
        ),
        (&["external"], "--path"),
        (&["caches", "--path", "/Volumes/Ext"], "--path"),
        (&["trash", "orphans"], "trash"),
        (&["caches", "--permanent"], "--permanent"),
        (&["trash", "--permanent"], "--permanent"),
        (&["nix", "--keep", "0"], "at least 1"),
        (&["nix", "--profile", "/p", "--system"], "conflicts"),
        (&["nix", "--profile", "/p", "--all-users"], "conflicts"),
        (&["nix", "--keep-one"], "--direnv"),
        (&["nix", "--max", "1G", "--no-gc"], "--no-gc"),
        (&["caches", "--keep", "3"], "nix"),
        (&["caches", "--optimise"], "--optimise"),
        (&["caches", "--keep-generations", "3"], "deprecated"),
        (&["caches", "--user-only"], "--user-only"),
        (&["system", "--no-system"], "without other scopes"),
        (&["caches", "--no-system"], "without other scopes"),
        (&["tmp", "--min-age", "0"], "0"),
        (&["tmp", "--min-age", "30m"], "1h"),
        (&["caches", "--min-age", "2h"], "tmp"),
    ];
    for (argv, needle) in bad_cases {
        let err = parse_clean(argv)
            .validate()
            .expect_err(&format!("expected rejection for {argv:?}"));
        assert!(err.starts_with("coffee:"), "missing prefix: {err}");
        assert!(
            err.to_lowercase().contains(&needle.to_lowercase()),
            "error for {argv:?} did not mention {needle:?}: {err}"
        );
    }

    // Valid Nix grammar accepted.
    let nix = parse_clean(&[
        "nix",
        "--keep",
        "3",
        "--keep-since",
        "7d",
        "--direnv",
        "--keep-one",
        "--optimise",
        "--max",
        "2G",
    ])
    .validate()
    .expect("valid nix args");
    assert_eq!(nix.scopes, vec![Scope::Nix]);
    let nix_opts = nix.nix.expect("nix options present");
    assert_eq!(nix_opts.keep, 3);
    assert!(nix_opts.direnv && nix_opts.keep_one && nix_opts.optimise);
    assert_eq!(nix_opts.max.as_deref(), Some("2G"));

    // Deprecated aliases emit warnings.
    let dep_nix = parse_clean(&["nix", "--keep-generations", "4"])
        .validate()
        .expect("deprecated keep-generations valid with nix");
    assert!(dep_nix
        .deprecation_warnings
        .iter()
        .any(|w| w.contains("--keep-generations")));

    let dep_tmp = parse_clean(&["tmp", "--tmp-min-age", "7200"])
        .validate()
        .expect("deprecated tmp-min-age valid with tmp");
    assert_eq!(dep_tmp.tmp_min_age, Duration::from_secs(7200));
    assert!(dep_tmp
        .deprecation_warnings
        .iter()
        .any(|w| w.contains("--tmp-min-age")));

    // Legacy CLI alias conversions.
    let tmp_alias = LegacyTmpArgs {
        dry_run: true,
        min_age: Some("2h".into()),
        ..LegacyTmpArgs::default()
    }
    .into_clean_args();
    assert_eq!(tmp_alias.scopes, vec![CleanScope::Tmp]);
    assert_eq!(
        tmp_alias.validate().unwrap().tmp_min_age,
        Duration::from_secs(7200)
    );

    let clutter_err = LegacyClutterArgs {
        paths: vec![PathBuf::from("/tmp")],
        ..LegacyClutterArgs::default()
    }
    .into_clean_args()
    .expect_err("clean-clutter --paths rejected");
    assert!(clutter_err.starts_with("coffee:"));
}

#[test]
fn legacy_migration_flags_produce_actionable_errors() {
    let cases: &[(&[&str], &str)] = &[
        (&["-d"], "nix-collect-garbage -d"),
        (&["--collect-garbage"], "coffee clean nix"),
        (&["--clean-gcroots"], "--no-gcroots"),
        (&["--clean-tmp"], "coffee clean tmp"),
        (&["--clean-clutter"], "coffee clean clutter"),
        (&["--clean-files"], "coffee clean clutter"),
        (&["--deep"], "coffee purge"),
        (&["--purge-projects"], "coffee purge"),
        (&["all", "trash"], "without other scopes"),
        (&["--no-stats"], "--quiet"),
        (&["--delete-current"], "switch the profile"),
        (&["--select", "caches"], "Mole removed"),
        (&["--categories", "foo"], "Mole removed"),
        (&["--exclude", "bar"], "Mole removed"),
        (&["--whitelist"], "coffee clean whitelist"),
    ];
    for (argv, needle) in cases {
        let err = parse_clean(argv)
            .validate()
            .expect_err(&format!("expected migration error for {argv:?}"));
        assert!(err.starts_with("coffee:"), "missing prefix: {err}");
        assert!(
            err.contains(needle),
            "migration error for {argv:?} missing {needle:?}: {err}"
        );
    }
    assert!(clean::args::REMOVED_SYSTEM_CLEANUP_ERROR.contains("coffee system-cleanup"));
}

#[test]
fn confirmation_root_and_nontty_guards() {
    assert!(engine::check_not_root_for_user_scopes(0).is_err());
    assert!(engine::check_not_root_for_user_scopes(501).is_ok());

    assert!(engine::check_confirmation_allowed(false, false, false).is_err());
    assert!(engine::check_confirmation_allowed(true, false, false).is_ok());
    assert!(engine::check_confirmation_allowed(false, true, false).is_ok());
    assert!(engine::check_confirmation_allowed(false, false, true).is_ok());

    let sb = TempSandbox::new("confirm");
    let home = sb.mkdir("home");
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
    .unwrap();

    // Normal scope accepts Enter or `y`; `n` cancels.
    let mut out = Vec::new();
    assert_eq!(
        engine::confirm_plan(&built.plan, false, &mut Cursor::new("\n"), &mut out),
        ConfirmDecision::Confirmed
    );
    assert_eq!(
        engine::confirm_plan(&built.plan, false, &mut Cursor::new("y\n"), &mut out),
        ConfirmDecision::Confirmed
    );
    assert_eq!(
        engine::confirm_plan(&built.plan, false, &mut Cursor::new("n\n"), &mut out),
        ConfirmDecision::Cancelled
    );
    // Irreversible scope rejects Enter and `y`, requiring typed `yes`.
    assert_eq!(
        engine::confirm_plan(&built.plan, true, &mut Cursor::new("\n"), &mut out),
        ConfirmDecision::Cancelled
    );
    assert_eq!(
        engine::confirm_plan(&built.plan, true, &mut Cursor::new("y\n"), &mut out),
        ConfirmDecision::Cancelled
    );
    assert_eq!(
        engine::confirm_plan(&built.plan, true, &mut Cursor::new("yes\n"), &mut out),
        ConfirmDecision::Confirmed
    );
    assert!(engine::requires_typed_yes(&[Scope::Trash], false));
    assert!(engine::requires_typed_yes(&[Scope::Orphans], true));
    assert!(!engine::requires_typed_yes(&[Scope::Caches], false));
}

#[test]
fn whitelist_subcommands_validate_and_write_atomically() {
    let sb = TempSandbox::new("whitelist-cli");
    let home = sb.mkdir("home");
    let cfg_path = sb.path().join("coffee/config.toml");

    assert_eq!(
        clean::run_whitelist_at(
            &WhitelistCommand::Add {
                pattern: "~/Library/Caches/JetBrains*".into()
            },
            &cfg_path,
            &home
        ),
        CleanExitCode::Complete
    );
    // Invalid traversal pattern rejected.
    assert_eq!(
        clean::run_whitelist_at(
            &WhitelistCommand::Add {
                pattern: "~/../escape".into()
            },
            &cfg_path,
            &home
        ),
        CleanExitCode::UsageOrConfig
    );

    let snap = config::load_from_path(&cfg_path, &home).expect("config written");
    assert_eq!(
        snap.config.clean.whitelist,
        vec!["~/Library/Caches/JetBrains*"]
    );

    assert_eq!(
        clean::run_whitelist_at(&WhitelistCommand::List, &cfg_path, &home),
        CleanExitCode::Complete
    );
    assert_eq!(
        clean::run_whitelist_at(
            &WhitelistCommand::Remove {
                pattern: "~/Library/Caches/JetBrains*".into()
            },
            &cfg_path,
            &home
        ),
        CleanExitCode::Complete
    );
    let snap2 = config::load_from_path(&cfg_path, &home).expect("config rewritten");
    assert!(snap2.config.clean.whitelist.is_empty());
    // Removing missing pattern returns UsageOrConfig (exit 2).
    assert_eq!(
        clean::run_whitelist_at(
            &WhitelistCommand::Remove {
                pattern: "~/missing".into()
            },
            &cfg_path,
            &home
        ),
        CleanExitCode::UsageOrConfig
    );
}
