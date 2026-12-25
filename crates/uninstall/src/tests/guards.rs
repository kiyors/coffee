use super::*;

#[test]
fn family_guard_catches_sibling_inverse_name_replacement_and_incomplete_inventory() {
    let dir = TestDir::new("uninstall-family");
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();

    create_fake_app(
        &apps,
        "Acme.app",
        "com.acme.Studio",
        Some("Acme Studio"),
        None,
        None,
    );
    create_fake_app(
        &apps,
        "AcmeHelper.app",
        "com.acme.StudioHelper",
        Some("Acme Helper"),
        None,
        None,
    );
    let inv = scan_test_root(&apps, false);
    let acme = find_app(&inv, "com.acme.Studio");

    // Surviving sibling in same product family.
    match evaluate_family_guard(acme, &inv, true, &[]) {
        FamilyGuardVerdict::Hold { cause, detail } => {
            assert_eq!(cause, FamilyHoldCause::SharedOwner);
            assert!(detail.contains("shared-owner"));
        }
        other => panic!("expected SharedOwner, got {other:?}"),
    }

    // Inverse-name bundle ID (`Studio.acme.com`).
    let mut inv_inverse = AppInventory::from_apps(vec![acme.clone()], vec![], false, vec![]);
    let mut inverse_app = acme.clone();
    inverse_app.path = apps.join("Other.app");
    inverse_app.physical_path = inverse_app.path.clone();
    inverse_app.bundle_id = Some("Studio.acme.com".to_string());
    inverse_app.stem = "Other".to_string();
    inverse_app.family_id = "studio.acme.com".to_string();
    inv_inverse.apps.push(inverse_app);
    assert!(matches!(
        evaluate_family_guard(acme, &inv_inverse, true, &[]),
        FamilyGuardVerdict::Hold {
            cause: FamilyHoldCause::SharedOwner,
            ..
        }
    ));

    // Replacement appeared at original path after removal.
    let single = AppInventory::from_apps(vec![acme.clone()], vec![], false, vec![]);
    match evaluate_family_guard(acme, &single, false, &[]) {
        FamilyGuardVerdict::Hold { cause, detail } => {
            assert_eq!(cause, FamilyHoldCause::AppReappeared);
            assert!(detail.contains("app-reappeared"));
        }
        other => panic!("expected AppReappeared, got {other:?}"),
    }

    // Incomplete inventory fails closed with `owner-unknown`.
    let incomplete = AppInventory::from_apps(vec![], vec![], true, vec!["io error".into()]);
    match evaluate_family_guard(acme, &incomplete, false, &[]) {
        FamilyGuardVerdict::Hold { cause, detail } => {
            assert_eq!(cause, FamilyHoldCause::OwnerUnknown);
            assert!(detail.contains("owner-unknown"));
        }
        other => panic!("expected OwnerUnknown, got {other:?}"),
    }
}

#[test]
fn running_app_guard_matches_literal_exe_and_bundle_id() {
    let dir = TestDir::new("uninstall-running");
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();
    let app_path = create_fake_app(
        &apps,
        "Runner.app",
        "com.example.Runner",
        Some("Runner"),
        Some("Runner"),
        None,
    );
    let inv = scan_test_root(&apps, false);
    let app = find_app(&inv, "com.example.Runner");

    // Unrelated substring does NOT match.
    let snap_clear = ProcessSnapshot::from_records(vec![ProcessRecord {
        pid: 100,
        exe: Some(PathBuf::from("/usr/bin/echo")),
        args: vec!["echo".into(), "com.example.RunnerExtra".into()],
        ..Default::default()
    }]);
    assert!(running_holders_for_app(app, &snap_clear).is_empty());

    // Exact executable inside bundle matches.
    let snap_exe = ProcessSnapshot::from_records(vec![ProcessRecord {
        pid: 200,
        exe: Some(app_path.join("Contents/MacOS/Runner")),
        ..Default::default()
    }]);
    assert!(!running_holders_for_app(app, &snap_exe).is_empty());

    // Literal bundle ID flag matches.
    let snap_bid = ProcessSnapshot::from_records(vec![ProcessRecord {
        pid: 300,
        args: vec![
            "/usr/bin/open".into(),
            "--bundle-id=com.example.Runner".into(),
        ],
        ..Default::default()
    }]);
    assert!(!running_holders_for_app(app, &snap_bid).is_empty());
}

#[test]
fn launchd_matches_exact_user_agents_and_defers_system_daemons() {
    let dir = TestDir::new("uninstall-launchd");
    let home = dir.path().join("home");
    let apps = dir.path().join("Applications");
    let user_la = home.join("Library/LaunchAgents");
    let sys_ld = dir.path().join("SystemLaunchDaemons");
    fs::create_dir_all(&apps).unwrap();
    fs::create_dir_all(&user_la).unwrap();
    fs::create_dir_all(&sys_ld).unwrap();

    let app_path = create_fake_app(
        &apps,
        "AgentApp.app",
        "com.example.AgentApp",
        Some("AgentApp"),
        Some("AgentApp"),
        None,
    );
    let inv = scan_test_root(&apps, false);
    let app = find_app(&inv, "com.example.AgentApp");

    let matched_label = user_la.join("com.example.AgentApp.plist");
    write_plist(
        &matched_label,
        "<key>Label</key><string>com.example.AgentApp</string>",
    );
    let matched_prog = user_la.join("helper.plist");
    write_plist(
        &matched_prog,
        &format!(
            "<key>Label</key><string>custom.label</string><key>Program</key><string>{}</string>",
            app_path.join("Contents/MacOS/AgentApp").display()
        ),
    );
    let unrelated = user_la.join("unrelated.plist");
    write_plist(
        &unrelated,
        "<key>Label</key><string>com.example.AgentApp.Other</string>",
    );
    let sys_daemon = sys_ld.join("com.example.AgentApp.daemon.plist");
    write_plist(
        &sys_daemon,
        "<key>Label</key><string>com.example.AgentApp</string>",
    );

    let res = inspect_app_launchd(
        &home,
        app,
        Some(&user_la),
        &[(&sys_ld, "system-launch-daemon")],
    );
    assert_eq!(res.user_agents.len(), 2);
    assert!(res.user_agents.iter().any(|a| a.path == matched_label));
    assert!(res.user_agents.iter().any(|a| a.path == matched_prog));
    assert_eq!(res.deferred.len(), 1);
    assert_eq!(res.deferred[0].path, sys_daemon);
}
