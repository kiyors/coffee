use super::*;
use clap::Parser;

#[test]
fn trash_default_reports_moved_not_freed_and_permanent_deletes_directly() {
    let dir = TestDir::new("uninstall-sinks");
    let home = dir.path().join("home");
    let apps = dir.path().join("Applications");
    let trash = dir.path().join(".Trash");
    fs::create_dir_all(&apps).unwrap();
    let app_path = create_fake_app(
        &apps,
        "TrashMe.app",
        "com.example.TrashMe",
        Some("TrashMe"),
        Some("TrashMe"),
        None,
    );
    let cache = home.join("Library/Caches/com.example.TrashMe");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("blob"), vec![0u8; 4096]).unwrap();

    let inv = scan_test_root(&apps, false);
    let app = find_app(&inv, "com.example.TrashMe");
    let cfg = empty_config_snapshot();
    let denylist = Denylist::for_home(&home);
    let brew = FakeCaskRunner::unavailable();
    let mut probe = StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![]));

    let built = build_uninstall_plan(
        &UninstallPlanInput {
            home: &home,
            selected_apps: std::slice::from_ref(app),
            initial_inventory: &inv,
            data_mode: DataMode::Own,
            dry_run: false,
            permanent: false,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &denylist,
            cask_runner: &brew,
            user_launch_agents_dir: Some(&home.join("Library/LaunchAgents")),
            system_launchd_dirs: &[],
            now: UNIX_EPOCH,
        },
        &mut probe,
    )
    .expect("build trash plan");

    assert!(built
        .plan
        .actions
        .iter()
        .all(|a| matches!(a.sink, Sink::Trash)));

    let empty_inv = AppInventory::from_apps(vec![], vec![apps.clone()], false, vec![]);
    let outcomes = execute_uninstall_plan(
        &built,
        &UninstallExecuteInput {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &denylist,
            inventory_provider: &StaticInventoryProvider(empty_inv),
            cask_runner: &brew,
            trash_dir: &trash,
            now: UNIX_EPOCH,
        },
        &mut probe,
        None,
    )
    .expect("execute trash");

    assert!(!app_path.exists());
    assert!(!cache.exists());
    assert!(trash.join("TrashMe.app").exists());
    assert!(trash.join("com.example.TrashMe").exists());

    let acc = accounting::summarize_run(&built.plan.actions, &outcomes, &[], &[]);
    assert_eq!(
        acc.removed_allocated, 0,
        "Trash bytes must NOT count as freed"
    );
    assert_eq!(acc.removed_logical, 0);
    assert!(acc.trashed_logical > 0);
    let render = |mode: report::ReportMode| {
        let mut bytes = Vec::new();
        mode.write_to(
            &mut bytes,
            &built.plan,
            &outcomes,
            &acc,
            RunStatusKind::Complete,
        )
        .unwrap();
        String::from_utf8(bytes).unwrap()
    };
    let human = render(report::ReportMode::Human { verbose: false });
    let json: report::CleanJsonDocument =
        serde_json::from_str(&render(report::ReportMode::Json)).unwrap();
    assert!(!json.plan.dry_run);
    assert_eq!(json.command, "uninstall");
    assert_eq!(json.summary.removed_allocated, 0);
    assert_eq!(json.summary.trashed_allocated, acc.trashed_allocated);
    assert!(human.contains("moved to Trash (not freed)"));

    // Now test `--permanent` uses direct fd-relative deletion and reports Removed.
    let perm_app_path = create_fake_app(
        &apps,
        "NukeMe.app",
        "com.example.NukeMe",
        Some("NukeMe"),
        Some("NukeMe"),
        None,
    );
    let perm_inv = scan_test_root(&apps, false);
    let perm_app = find_app(&perm_inv, "com.example.NukeMe");
    let perm_built = build_uninstall_plan(
        &UninstallPlanInput {
            home: &home,
            selected_apps: std::slice::from_ref(perm_app),
            initial_inventory: &perm_inv,
            data_mode: DataMode::KeepData,
            dry_run: false,
            permanent: true,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &denylist,
            cask_runner: &brew,
            user_launch_agents_dir: Some(&home.join("Library/LaunchAgents")),
            system_launchd_dirs: &[],
            now: UNIX_EPOCH,
        },
        &mut probe,
    )
    .expect("build permanent plan");

    let mut out_buf = Vec::new();
    let mut y_reader = Cursor::new("y\n");
    assert_eq!(
        confirm_plan(&perm_built.plan, true, &mut y_reader, &mut out_buf),
        ConfirmDecision::Cancelled,
        "--permanent must require typed `yes`"
    );
    let mut yes_reader = Cursor::new("yes\n");
    assert_eq!(
        confirm_plan(&perm_built.plan, true, &mut yes_reader, &mut out_buf),
        ConfirmDecision::Confirmed
    );

    let perm_outcomes = execute_uninstall_plan(
        &perm_built,
        &UninstallExecuteInput {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &denylist,
            inventory_provider: &StaticInventoryProvider(AppInventory::from_apps(
                vec![],
                vec![],
                false,
                vec![],
            )),
            cask_runner: &brew,
            trash_dir: &trash,
            now: UNIX_EPOCH,
        },
        &mut probe,
        None,
    )
    .expect("execute permanent");
    assert!(!perm_app_path.exists());
    assert!(perm_outcomes
        .values()
        .all(|o| matches!(o, Outcome::Removed { .. })));
}

#[test]
fn cli_args_and_interactive_selector_and_engine_guards() {
    #[derive(Parser)]
    struct Wrap {
        #[command(flatten)]
        args: UninstallArgs,
    }

    assert!(Wrap::try_parse_from(["uninstall", "--list", "Chrome"]).is_err());
    assert!(Wrap::try_parse_from(["uninstall", "--with-data", "--keep-data", "Chrome"]).is_err());
    let parsed = Wrap::try_parse_from(["uninstall", "--yes", "--", "-Dash.app"]).unwrap();
    assert_eq!(parsed.args.apps, vec!["-Dash.app"]);
    assert!(parsed.args.yes);

    let empty = Wrap::try_parse_from(["uninstall"]).unwrap();
    assert!(
        empty.args.validate(false).is_err(),
        "non-TTY without app must error"
    );
    assert!(empty.args.validate(true).is_ok());

    assert!(clean::engine::check_not_root_for_user_scopes(0).is_err());
    assert!(clean::engine::check_confirmation_allowed(false, false, false).is_err());
    assert!(clean::engine::check_confirmation_allowed(false, true, false).is_ok());
    assert!(clean::engine::check_confirmation_allowed(true, false, false).is_ok());

    let mut out = Vec::new();
    let mut empty_in = Cursor::new("\n");
    assert_eq!(prompt_app_selection(&[], &mut empty_in, &mut out), None);

    // Interactive picker excludes protected, read-only, and Nix-managed apps.
    let dir = TestDir::new("picker-filter");
    let apps_dir = dir.path().join("Applications");
    let sys_dir = dir.path().join("SystemApps");
    fs::create_dir_all(&apps_dir).unwrap();
    fs::create_dir_all(&sys_dir).unwrap();
    create_fake_app(
        &sys_dir,
        "SystemApp.app",
        "com.apple.sys",
        Some("SystemApp"),
        None,
        None,
    );
    create_fake_app(
        &apps_dir,
        "NixApp.app",
        "org.nix.app",
        Some("NixApp"),
        None,
        None,
    );
    create_fake_app(
        &apps_dir,
        "UserApp.app",
        "com.example.user",
        Some("UserApp"),
        None,
        None,
    );
    let mut inv = scan_roots(
        &[
            AppScanRoot {
                path: sys_dir,
                protected: true,
                read_only: true,
            },
            AppScanRoot {
                path: apps_dir,
                protected: false,
                read_only: false,
            },
        ],
        &[],
        false,
    );
    for app in &mut inv.apps {
        if app.display_name == "NixApp" {
            app.physical_path = PathBuf::from("/nix/store/abc-nix-app/Applications/NixApp.app");
        }
    }
    let user_idx = inv
        .apps
        .iter()
        .position(|a| a.display_name == "UserApp")
        .unwrap();
    let mut pick_out = Vec::new();
    let mut pick_in = Cursor::new("1\n");
    let picked = prompt_app_selection(&inv.apps, &mut pick_in, &mut pick_out);
    let rendered = String::from_utf8(pick_out).unwrap();
    assert_eq!(picked, Some(user_idx));
    assert!(rendered.contains("UserApp"));
    assert!(!rendered.contains("SystemApp"));
    assert!(!rendered.contains("NixApp"));
}

#[test]
fn uninstall_sources_contain_no_forbidden_commands() {
    let sources = [
        include_str!("../args.rs"),
        include_str!("../cask.rs"),
        include_str!("../cask/execute.rs"),
        include_str!("../cask/probe.rs"),
        include_str!("../data.rs"),
        include_str!("../engine.rs"),
        include_str!("../engine/execute.rs"),
        include_str!("../engine/plan.rs"),
        include_str!("../engine/plan/data.rs"),
        include_str!("../launchd.rs"),
        include_str!("../matching.rs"),
        include_str!("../lib.rs"),
        include_str!("../run.rs"),
        include_str!("../run/icon.rs"),
        include_str!("../run/output.rs"),
        include_str!("../run/selector.rs"),
        include_str!("../../../clean-core/src/apps/family.rs"),
        include_str!("../../../clean-core/src/apps/inventory.rs"),
        include_str!("../../../clean-core/src/apps/plist.rs"),
        include_str!("../../../clean-core/src/safety/trash.rs"),
    ];
    for src in sources {
        for forbidden in [
            concat!("remove_dir", "_all"),
            concat!("nix-collect", "-garbage"),
            concat!("Command::new(\"", "mo\")"),
            concat!("Command::new(\"", "sudo\")"),
            concat!("Command::new(\"", "sh\")"),
        ] {
            assert!(
                !src.contains(forbidden),
                "uninstall source unexpectedly contains forbidden pattern `{forbidden}`"
            );
        }
    }
    // Verify no uninstall module constructs a `--zap` or `cleanup` argv.
    assert!(validate_brew_args(&[
        "uninstall".into(),
        "--cask".into(),
        "--zap".into(),
        "x".into()
    ])
    .is_err());
    assert!(validate_brew_args(&["cleanup".into()]).is_err());
}

#[test]
fn report_status_json_supports_uninstall_command() {
    let doc = report::status_json_for(
        clean::plan::CommandKind::Uninstall,
        &[clean::plan::Scope::Uninstall],
        RunStatusKind::Refused,
        "coffee: refused",
    );
    assert_eq!(doc.command, "uninstall");
    assert_eq!(doc.status, "refused");
    assert_eq!(doc.plan.scopes, vec!["uninstall"]);
}
