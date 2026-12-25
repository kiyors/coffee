use super::*;

#[test]
fn data_modes_holdbacks_uuid_containers_and_native_messaging() {
    let dir = TestDir::new("uninstall-data");
    let home = dir.path().join("home");
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();

    let app_path = create_fake_app(
        &apps,
        "Widget.app",
        "com.example.Widget",
        Some("Widget"),
        Some("Widget"),
        Some("1.0"),
    );
    write_plist(
        &app_path.join("Contents/PlugIns/Helper.appex/Contents/Info.plist"),
        "<key>CFBundleIdentifier</key><string>com.example.Widget.Helper</string>",
    );

    // Owned cache, prefs, savedState, extension cache.
    let cache = home.join("Library/Caches/com.example.Widget");
    let ext_cache = home.join("Library/Caches/com.example.Widget.Helper");
    let app_support = home.join("Library/Application Support/com.example.Widget");
    let name_matched = home.join("Library/Application Support/Widget");
    let prefs = home.join("Library/Preferences/com.example.Widget.plist");
    let saved = home.join("Library/Saved Application State/com.example.Widget.savedState");
    let group = home.join("Library/Group Containers/TEAM123.com.example.Widget");

    for d in [
        &cache,
        &ext_cache,
        &app_support,
        &name_matched,
        &saved,
        &group,
    ] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("data"), b"12345").unwrap();
    }
    fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    fs::write(&prefs, b"plist").unwrap();

    // UUID containers: one matching, one mismatched, one missing metadata.
    let uuid_ok = home.join("Library/Containers/11111111-2222-3333-4444-555555555555");
    let uuid_other = home.join("Library/Containers/AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE");
    let uuid_missing = home.join("Library/Containers/99999999-8888-7777-6666-555555555555");
    fs::create_dir_all(&uuid_ok).unwrap();
    fs::create_dir_all(&uuid_other).unwrap();
    fs::create_dir_all(&uuid_missing).unwrap();
    write_plist(
        &uuid_ok.join(".com.apple.containermanagerd.metadata.plist"),
        "<key>MCMMetadataIdentifier</key><string>com.example.Widget</string>",
    );
    write_plist(
        &uuid_other.join(".com.apple.containermanagerd.metadata.plist"),
        "<key>MCMMetadataIdentifier</key><string>com.other.App</string>",
    );

    // Native messaging manifests: one pointing inside bundle, one escaping outside.
    let nm_dir = home.join("Library/Application Support/Google/Chrome/NativeMessagingHosts");
    fs::create_dir_all(&nm_dir).unwrap();
    let nm_in = nm_dir.join("com.example.widget.json");
    let nm_out = nm_dir.join("com.other.host.json");
    let app_canon = fs::canonicalize(&app_path).unwrap();
    fs::write(
        &nm_in,
        format!(
            "{{\"path\": \"{}\"}}",
            app_canon.join("Contents/MacOS/Widget").display()
        ),
    )
    .unwrap();
    fs::write(&nm_out, "{\"path\": \"/usr/bin/true\"}").unwrap();
    assert!(native_messaging_points_into_bundle(&nm_in, &app_canon));
    assert!(!native_messaging_points_into_bundle(&nm_out, &app_canon));

    let inv = scan_test_root(&apps, false);
    let app = find_app(&inv, "com.example.Widget");

    // `keep-data` returns no rows.
    assert!(discover_app_data(&home, app, DataMode::KeepData)
        .rows
        .is_empty());

    // `own` selects exact bundle/ext ID leaves, prefs, savedState, UUID ok, native messaging ok;
    // leaves Application Support (Personal), name-matched, and Group Container unselected.
    let mut spoof = app.clone();
    spoof.bundle_id = Some("../Documents".into());
    assert!(discover_app_data(&home, &spoof, DataMode::WithData)
        .rows
        .is_empty());
    let own = discover_app_data(&home, app, DataMode::Own);
    let is_selected = |p: &Path| own.rows.iter().any(|r| r.path == p && r.selected);
    let is_listed = |p: &Path| own.rows.iter().any(|r| r.path == p);
    assert!(is_selected(&cache));
    assert!(is_selected(&ext_cache));
    assert!(is_selected(&prefs));
    assert!(is_selected(&saved));
    assert!(is_selected(&uuid_ok));
    assert!(!is_listed(&uuid_other));
    assert!(!is_listed(&uuid_missing));
    assert!(is_selected(&nm_in));
    assert!(!is_listed(&nm_out));
    assert!(is_listed(&name_matched));
    assert!(!is_selected(&name_matched));
    assert!(is_listed(&app_support));
    assert!(!is_selected(&app_support));
    assert!(is_listed(&group));
    assert!(!is_selected(&group));
    assert!(own
        .rows
        .iter()
        .find(|r| r.path == group)
        .is_some_and(|r| r.class == DataClass::Holdback));

    // `--with-data` preselects owned Personal (`Application Support/<bundle-id>`),
    // STILL never selects Group Container or name-matched rows.
    let with_data = discover_app_data(&home, app, DataMode::WithData);
    assert!(with_data
        .rows
        .iter()
        .any(|r| r.path == app_support && r.selected));
    assert!(with_data
        .rows
        .iter()
        .any(|r| r.path == group && !r.selected));
    assert!(with_data
        .rows
        .iter()
        .any(|r| r.path == name_matched && !r.selected));
}

#[test]
fn holdbacks_protect_browsers_games_vms_models_steam_unity_epic_and_group_containers() {
    let dir = TestDir::new("uninstall-holdbacks");
    let home = dir.path().join("home");
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();
    create_fake_app(
        &apps,
        "Google Chrome.app",
        "com.google.Chrome",
        Some("Google Chrome"),
        None,
        None,
    );
    let inv = scan_test_root(&apps, false);
    let chrome = find_app(&inv, "com.google.Chrome");

    for path in [
        home.join("Library/Application Support/Google/Chrome"),
        home.join("Library/WebKit/com.google.Chrome"),
        home.join("Library/HTTPStorages/com.google.Chrome"),
        home.join("Library/Cookies/Cookies.binarycookies"),
        home.join("Library/Group Containers/TEAM.com.example.App"),
        home.join("Library/Application Support/Steam"),
        home.join("Library/Application Support/Steam/steamapps/common/Game"),
        home.join("Library/Unity/Asset Store-5.x"),
        home.join("Library/Application Support/Epic/UnrealEngine"),
        home.join("Library/Application Support/CrossOver/Bottles"),
        home.join("Library/Application Support/OpenEmu"),
        home.join("Library/Containers/com.utmapp.UTM"),
        home.join("Library/Application Support/VirtualBuddy"),
        home.join("Library/Application Support/LM Studio"),
    ] {
        assert!(
            holdback_reason(&home, &path, chrome).is_some(),
            "expected holdback for `{}`",
            path.display()
        );
    }

    assert_eq!(
        jetbrains_product_version_dir("com.jetbrains.intellij", Some("2024.3.1")),
        Some("IntelliJIdea2024.3".to_string())
    );
    assert_eq!(
        jetbrains_product_version_dir("com.example.notjb", Some("1.0")),
        None
    );
}
