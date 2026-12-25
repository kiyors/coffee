use super::*;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

#[test]
fn inventory_parses_plist_localized_names_extensions_and_skips_symlinks_and_replacements() {
    let dir = TestDir::new("uninstall-inventory");
    let apps = dir.path().join("Applications");
    let sys_apps = dir.path().join("SystemApps");
    fs::create_dir_all(&apps).unwrap();
    fs::create_dir_all(&sys_apps).unwrap();

    let app_path = create_fake_app(
        &apps,
        "Demo.app",
        "com.example.Demo",
        Some("Plist Display"),
        Some("Demo"),
        Some("2.3.4"),
    );
    // Localized en.lproj/InfoPlist.strings overrides Info.plist display name.
    fs::create_dir_all(app_path.join("Contents/Resources/en.lproj")).unwrap();
    fs::write(
        app_path.join("Contents/Resources/en.lproj/InfoPlist.strings"),
        "\"CFBundleDisplayName\" = \"Localized Demo\";\n",
    )
    .unwrap();
    // Embedded extension bundle ID.
    let ext_plist = app_path.join("Contents/PlugIns/ShareExt.appex/Contents/Info.plist");
    write_plist(
        &ext_plist,
        "<key>CFBundleIdentifier</key><string>com.example.Demo.ShareExt</string>",
    );

    // Symlink app bundle must be skipped.
    let real_other = dir.path().join("Outside.app");
    fs::create_dir_all(&real_other).unwrap();
    std::os::unix::fs::symlink(&real_other, apps.join("Linked.app")).unwrap();

    // Item-replacement folder must be ignored.
    fs::create_dir_all(apps.join("Staging.item-replacement/Evil.app")).unwrap();

    // Protected system app.
    create_fake_app(
        &sys_apps,
        "Finder.app",
        "com.apple.finder",
        Some("Finder"),
        Some("Finder"),
        Some("15.0"),
    );

    // Symlinked root must mark inventory incomplete and skip scanning.
    let link_root = dir.path().join("LinkApps");
    std::os::unix::fs::symlink(&apps, &link_root).unwrap();

    let inv = scan_roots(
        &[
            AppScanRoot {
                path: apps,
                protected: false,
                read_only: false,
            },
            AppScanRoot {
                path: sys_apps,
                protected: true,
                read_only: true,
            },
            AppScanRoot {
                path: link_root,
                protected: false,
                read_only: false,
            },
        ],
        &["en".to_string(), "Base".to_string()],
        true,
    );

    assert!(
        inv.incomplete,
        "symlinked root must mark inventory incomplete"
    );
    assert_eq!(inv.apps.len(), 2);

    let demo = find_app(&inv, "com.example.Demo");
    assert_eq!(demo.display_name, "Localized Demo");
    assert_eq!(demo.version_label().as_deref(), Some("2.3.4"));
    assert_eq!(demo.embedded_bundle_ids, vec!["com.example.Demo.ShareExt"]);
    assert!(!demo.protected);
    assert!(!demo.estimate.unknown);
    assert!(demo.estimate.files >= 2);

    let finder = find_app(&inv, "com.apple.finder");
    assert!(finder.protected);
    assert!(finder.read_only);
}

#[test]
fn inventory_preserves_raw_display_name_bytes_and_handles_unreadable_container_fda() {
    use std::os::unix::fs::PermissionsExt;
    if current_uid() == 0 {
        return;
    }
    let dir = TestDir::new("uninstall-fda");
    let apps = dir.path().join("Applications");
    fs::create_dir_all(&apps).unwrap();
    let app_path = create_fake_app(
        &apps,
        "Weird.app",
        "com.example.Weird",
        Some("Bad\x1b[31mName"),
        Some("Weird"),
        None,
    );
    // Make a subdirectory unreadable to simulate TCC/Full Disk Access denial.
    let locked = app_path.join("Contents/Locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(locked.join("secret"), b"abc").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let inv = scan_test_root(&apps, false);
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o755));

    let app = find_app(&inv, "com.example.Weird");
    assert!(
        app.display_name.contains('\x1b'),
        "raw display name bytes must be preserved for matching"
    );
    assert!(
        app.estimate.unknown,
        "unreadable container must be listed unmeasured"
    );
}

#[test]
fn matching_covers_joined_words_ambiguity_path_query_glob_literal_and_blank_words() {
    let dir = TestDir::new("uninstall-matching");
    let apps = dir.path().join("Applications");
    let apps2 = dir.path().join("UserApps");
    fs::create_dir_all(&apps).unwrap();
    fs::create_dir_all(&apps2).unwrap();

    let a_chrome = create_fake_app(
        &apps,
        "Google Chrome.app",
        "com.google.Chrome",
        Some("Google Chrome"),
        Some("Google Chrome"),
        None,
    );
    let _a_star = create_fake_app(
        &apps,
        "App*One.app",
        "com.example.star",
        Some("App*One"),
        Some("star"),
        None,
    );
    let _a_dup1 = create_fake_app(
        &apps,
        "Notes.app",
        "com.example.notes1",
        Some("Notes"),
        Some("Notes"),
        None,
    );
    let _a_dup2 = create_fake_app(
        &apps2,
        "Notes.app",
        "com.example.notes2",
        Some("Notes"),
        Some("Notes"),
        None,
    );
    let _a_raw = create_fake_app(
        &apps,
        "Raw.app",
        "com.example.raw",
        Some("Alpha\tBeta"),
        Some("Raw"),
        None,
    );

    let inv = scan_roots(
        &[
            AppScanRoot {
                path: apps,
                protected: false,
                read_only: false,
            },
            AppScanRoot {
                path: apps2,
                protected: false,
                read_only: false,
            },
        ],
        &["en".to_string()],
        false,
    );

    // Blank words dropped.
    assert!(matches!(
        match_app_query("   \t  ", &inv.apps),
        MatchOutcome::NotFound { .. }
    ));

    // Joined multi-word exact match with extra whitespace.
    match match_app_query("  Google   Chrome  ", &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(inv.apps[idxs[0]].path, a_chrome);
        }
        other => panic!("expected Chrome match, got {other:?}"),
    }

    // Joined substring before per-word matching.
    match match_app_query("oogle Chr", &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(
                inv.apps[idxs[0]].bundle_id.as_deref(),
                Some("com.google.Chrome")
            );
        }
        other => panic!("expected substring match, got {other:?}"),
    }

    // Per-word fallback when joined string doesn't occur literally.
    match match_app_query("chrome google", &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(
                inv.apps[idxs[0]].bundle_id.as_deref(),
                Some("com.google.Chrome")
            );
        }
        other => panic!("expected per-word match, got {other:?}"),
    }

    // Exact name matching multiple apps is skipped and paths are returned.
    match match_app_query("Notes", &inv.apps) {
        MatchOutcome::Ambiguous { paths, .. } => assert_eq!(paths.len(), 2),
        other => panic!("expected ambiguous Notes match, got {other:?}"),
    }

    // Path query matches ONLY listed/physical path, never display-name substring.
    match match_app_query(&a_chrome.to_string_lossy(), &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(inv.apps[idxs[0]].path, a_chrome);
        }
        other => panic!("expected path match, got {other:?}"),
    }
    assert!(matches!(
        match_app_query("Google Chrome.app", &inv.apps),
        MatchOutcome::Matched(_)
    ));
    assert!(matches!(
        match_app_query("Nonexistent.app", &inv.apps),
        MatchOutcome::NotFound { .. }
    ));

    // Glob characters are literal: `App*` matches only `App*One`, NOT `Alpha\tBeta`.
    match match_app_query("App*", &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(
                inv.apps[idxs[0]].bundle_id.as_deref(),
                Some("com.example.star")
            );
        }
        other => panic!("expected literal glob match, got {other:?}"),
    }

    // Raw bytes preserved for matching.
    match match_app_query_os(OsStr::from_bytes(b"Alpha\tBeta"), &inv.apps) {
        MatchOutcome::Matched(idxs) => {
            assert_eq!(idxs.len(), 1);
            assert_eq!(
                inv.apps[idxs[0]].bundle_id.as_deref(),
                Some("com.example.raw")
            );
        }
        other => panic!("expected raw byte match, got {other:?}"),
    }
}
