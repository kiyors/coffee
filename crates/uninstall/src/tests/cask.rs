use super::*;

fn ok_out(stdout: &[u8]) -> Result<BrewCommandOutput, String> {
    Ok(BrewCommandOutput {
        exit_code: Some(0),
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
        timed_out: false,
        cancelled: false,
        not_found: false,
    })
}

#[test]
fn cask_parsers_and_no_zap_guard() {
    let renamed = r#"{"casks":[{"token":"editor","artifacts":[{"app":["Source.app",{"target":"Installed.app"}]}]}]}"#;
    assert_eq!(
        parse_brew_cask_info_json(renamed).unwrap()["editor"],
        ["Installed.app"]
    );
    for broken in [
        r#"{"casks":[{"token":"editor"}]}"#,
        r#"{"casks":[{"token":"editor","artifacts":[{"app":[]}]}]}"#,
        &renamed.replace("Installed.app", "../Hidden.app"),
    ] {
        assert!(parse_brew_cask_info_json(broken).is_err());
    }
    let casks =
        parse_brew_list_cask_versions("visual-studio-code 1.95.0\nfirefox 132.0\n").unwrap();
    assert_eq!(casks.len(), 2);
    assert_eq!(casks[0].token, "visual-studio-code");
    assert_eq!(casks[0].version.as_deref(), Some("1.95.0"));
    assert!(parse_brew_list_cask_versions("--evil 1.0").is_err());

    let info = r#"{"casks":[{"token":"firefox","artifacts":[{"app":["Firefox.app"]}]}]}"#;
    let map = parse_brew_cask_info_json(info).unwrap();
    assert_eq!(
        map.get("firefox").unwrap(),
        &vec!["Firefox.app".to_string()]
    );

    assert!(validate_brew_args(&[
        "uninstall".into(),
        "--cask".into(),
        "--zap".into(),
        "foo".into()
    ])
    .is_err());
    assert!(validate_brew_args(&["cleanup".into()]).is_err());
}

#[test]
fn cask_managed_app_uses_owner_command_probes_afresh_and_never_falls_back() {
    let dir = TestDir::new("uninstall-cask");
    let home = dir.path().join("home");
    let apps = dir.path().join("Applications");
    let trash = dir.path().join(".Trash");
    fs::create_dir_all(&apps).unwrap();
    let app_path = create_fake_app(
        &apps,
        "BrewApp.app",
        "com.example.BrewApp",
        Some("BrewApp"),
        Some("BrewApp"),
        None,
    );
    let cache = home.join("Library/Caches/com.example.BrewApp");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("c"), b"cache").unwrap();

    let inv = scan_test_root(&apps, false);
    let app = find_app(&inv, "com.example.BrewApp");
    let cfg = empty_config_snapshot();
    let denylist = Denylist::for_home(&home);

    let cask_list = b"brewapp 1.0.0\n";
    let cask_info = br#"{"casks":[{"token":"brewapp","artifacts":[{"app":["BrewApp.app"]}]}]}"#;

    // Case 1: brew uninstall succeeds AND fresh probe confirms absent -> data runs.
    let runner_ok = FakeCaskRunner::with_responses(vec![
        ok_out(cask_list),
        ok_out(cask_info),
        // Recheck the same cask and artifact immediately before execution.
        ok_out(cask_list),
        ok_out(cask_info),
        ok_out(b""),
        // Fresh post-uninstall probe shows cask absent.
        ok_out(b""),
    ]);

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
            cask_runner: &runner_ok,
            user_launch_agents_dir: Some(&home.join("Library/LaunchAgents")),
            system_launchd_dirs: &[],
            now: UNIX_EPOCH,
        },
        &mut probe,
    )
    .expect("build plan");

    let bundle_action = built
        .plan
        .actions
        .iter()
        .find(|a| matches!(a.sink, Sink::OwnerCommand { .. }))
        .expect("cask app must use OwnerCommand sink");
    assert_eq!(bundle_action.kind, ActionKind::OwnerCommand);
    assert!(
        !bundle_action
            .owner
            .as_ref()
            .unwrap()
            .args
            .iter()
            .any(|a| a == "--zap"),
        "brew uninstall must never use --zap"
    );

    let empty_inv = AppInventory::from_apps(vec![], vec![apps.clone()], false, vec![]);
    let outcomes = execute_uninstall_plan(
        &built,
        &UninstallExecuteInput {
            home: &home,
            expected_uid: current_uid(),
            config: &cfg,
            denylist: &denylist,
            inventory_provider: &StaticInventoryProvider(empty_inv),
            cask_runner: &runner_ok,
            trash_dir: &trash,
            now: UNIX_EPOCH,
        },
        &mut probe,
        None,
    )
    .expect("execute");

    assert!(matches!(
        outcomes.get(&bundle_action.id),
        Some(Outcome::OwnerCompleted { .. })
    ));
    let calls = runner_ok.recorded_calls();
    assert!(calls
        .iter()
        .any(|c| c == &["uninstall", "--cask", "brewapp"]));
    assert!(
        calls.last().unwrap() == &["list", "--cask", "--versions"],
        "must re-probe Homebrew afresh after removal"
    );
    assert!(
        !cache.exists(),
        "dependent cache should have moved to Trash"
    );

    // Case 2: brew uninstall exits 0, but fresh probe STILL lists cask -> Failed & data skipped!
    let cache2 = home.join("Library/Caches/com.example.BrewApp");
    fs::create_dir_all(&cache2).unwrap();
    fs::write(cache2.join("c"), b"keep").unwrap();
    let runner_still_there = FakeCaskRunner::with_responses(vec![
        ok_out(cask_list),
        ok_out(cask_info),
        // Recheck the same cask and artifact immediately before execution.
        ok_out(cask_list),
        ok_out(cask_info),
        // uninstall exits 0
        ok_out(b""),
        // fresh probe STILL lists brewapp!
        ok_out(cask_list),
        ok_out(cask_info),
    ]);

    let built2 = build_uninstall_plan(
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
            cask_runner: &runner_still_there,
            user_launch_agents_dir: Some(&home.join("Library/LaunchAgents")),
            system_launchd_dirs: &[],
            now: UNIX_EPOCH,
        },
        &mut probe,
    )
    .expect("build plan 2");

    let outcomes2 = execute_uninstall_plan(
        &built2,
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
            cask_runner: &runner_still_there,
            trash_dir: &trash,
            now: UNIX_EPOCH,
        },
        &mut probe,
        None,
    )
    .expect("execute 2");

    assert!(app_path.exists(), "must never fall back to direct delete");
    assert!(
        cache2.exists(),
        "data action must be skipped when cask remains"
    );
    assert!(outcomes2
        .values()
        .any(|o| matches!(o, Outcome::Failed { .. })));
    assert!(outcomes2
        .values()
        .any(|o| matches!(o, Outcome::Skipped { .. })));
}
