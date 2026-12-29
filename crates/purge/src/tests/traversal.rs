use super::*;

#[test]
fn depth_age_empty_whitelist_symlink_and_target_filter() {
    let dir = TestDir::new("walk-policies");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let now = SystemTime::now();
    let old = old_time(now);
    let recent = recent_time(now);
    let future = future_time(now);

    // Valid target at depth 2.
    write_old_file(&root.join("p1/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p1/Cargo.lock"), b"x", old);
    write_old_file(&root.join("p1/target/a"), b"x", old);
    set_mtime(&root.join("p1/target"), old);

    // Empty target dir (skipped unless include_empty).
    write_old_file(&root.join("p2/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p2/Cargo.lock"), b"x", old);
    fs::create_dir_all(root.join("p2/target")).unwrap();
    set_mtime(&root.join("p2/target"), old);

    // Too young target.
    write_old_file(&root.join("p3/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p3/Cargo.lock"), b"x", old);
    write_old_file(&root.join("p3/target/a"), b"x", recent);
    set_mtime(&root.join("p3/target"), recent);

    // Future mtime target (must fail closed).
    write_old_file(&root.join("p4/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p4/Cargo.lock"), b"x", old);
    write_old_file(&root.join("p4/target/a"), b"x", future);
    set_mtime(&root.join("p4/target"), future);

    // Whitelisted target.
    write_old_file(&root.join("p5/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p5/Cargo.lock"), b"x", old);
    write_old_file(&root.join("p5/target/a"), b"x", old);
    set_mtime(&root.join("p5/target"), old);

    // Symlink target candidate (must never be followed or selected).
    let outside = dir.path().join("outside-target");
    write_old_file(&outside.join("keep.txt"), b"important", old);
    write_old_file(&root.join("p6/Cargo.toml"), b"x", old);
    write_old_file(&root.join("p6/Cargo.lock"), b"x", old);
    symlink(&outside, root.join("p6/target")).unwrap();

    // Target deeper than max_depth=2.
    write_old_file(&root.join("a/b/c/Cargo.toml"), b"x", old);
    write_old_file(&root.join("a/b/c/Cargo.lock"), b"x", old);
    write_old_file(&root.join("a/b/c/target/x"), b"x", old);
    set_mtime(&root.join("a/b/c/target"), old);

    let wl = Whitelist::compile(
        &[format!(
            "{}/p5/target",
            root.canonicalize().unwrap().display()
        )],
        &home,
    )
    .unwrap();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));

    let mut ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);
    ctx.max_depth = 2;
    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 1);
    assert_eq!(res.actions[0].target.relative, PathBuf::from("p1/target"));
    assert!(outside.join("keep.txt").exists());

    ctx.include_empty = true;
    let res_empty = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res_empty.actions.len(), 2);

    ctx.max_depth = 5;
    let res_deep = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res_deep.actions.len(), 3);
}

#[test]
fn launchd_snapshot_detects_reference_change_and_corrupt_plist() {
    let dir = TestDir::new("launchd");
    let la_dir = dir.path().join("LaunchAgents");
    fs::create_dir_all(&la_dir).unwrap();
    let plist_path = la_dir.join("com.example.dev.plist");
    let target = Path::new("/tmp/myproj/node_modules");
    let project = Path::new("/tmp/myproj");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.example.dev</string>
    <key>WorkingDirectory</key>
    <string>/tmp/myproj</string>
</dict>
</plist>"#;
    fs::write(&plist_path, xml).unwrap();

    let snap = LaunchAgentSnapshot::capture_dir(&la_dir);
    assert!(snap.error.is_none());
    assert!(matches!(
        snap.check_paths(target, Some(project)),
        LaunchdVerdict::Referenced { .. }
    ));
    assert!(matches!(
        snap.check_paths(
            Path::new("/tmp/myproj2/node_modules"),
            Some(Path::new("/tmp/myproj2"))
        ),
        LaunchdVerdict::Clear { .. }
    ));

    // Mutating plist must invalidate snapshot check.
    fs::write(&plist_path, xml.replace("myproj", "other")).unwrap();
    assert!(snap.verify_unchanged().is_err());

    // Corrupt plist must fail closed.
    fs::write(&plist_path, b"not a plist at all").unwrap();
    let corrupt = LaunchAgentSnapshot::capture_dir(&la_dir);
    assert!(corrupt.error.is_some());
    assert!(matches!(
        corrupt.check_paths(target, Some(project)),
        LaunchdVerdict::Unknown { .. }
    ));

    // Minimal valid bplist00 containing one ASCII string "/tmp/bplistproj" (15 bytes -> 0x5F 0x10 0x0F).
    let s = b"/tmp/bplistproj";
    let mut bp = Vec::new();
    bp.extend_from_slice(b"bplist00");
    let obj_off = bp.len(); // 8
    bp.extend_from_slice(&[0x5F, 0x10, s.len() as u8]);
    bp.extend_from_slice(s);
    let table_off = bp.len();
    bp.push(obj_off as u8);
    let mut trailer = [0u8; 32];
    trailer[6] = 1; // offset_int_size
    trailer[7] = 1; // object_ref_size
    trailer[8..16].copy_from_slice(&1u64.to_be_bytes());
    trailer[24..32].copy_from_slice(&(table_off as u64).to_be_bytes());
    bp.extend_from_slice(&trailer);
    fs::write(&plist_path, bp).unwrap();

    let bsnap = LaunchAgentSnapshot::capture_dir(&la_dir);
    assert!(bsnap.error.is_none());
    assert!(matches!(
        bsnap.check_paths(
            Path::new("/tmp/bplistproj/target"),
            Some(Path::new("/tmp/bplistproj"))
        ),
        LaunchdVerdict::Referenced { .. }
    ));
}

#[test]
fn dataless_helper_detects_sf_dataless_flag() {
    assert!(is_macos_sf_dataless(MACOS_SF_DATALESS));
    assert!(is_macos_sf_dataless(MACOS_SF_DATALESS | 0x2));
    assert!(!is_macos_sf_dataless(0));
}

#[test]
fn hardlink_and_sparse_accounting_during_discovery() {
    let dir = TestDir::new("accounting");
    let home = dir.path().join("home");
    let root = home.join("dev");
    let proj = root.join("app");
    let now = SystemTime::now();
    let old = old_time(now);

    write_old_file(&proj.join("Cargo.toml"), b"x", old);
    write_old_file(&proj.join("Cargo.lock"), b"x", old);
    let f1 = proj.join("target/a");
    let f2 = proj.join("target/b");
    write_old_file(&f1, &vec![42u8; 8192], old);
    fs::hard_link(&f1, &f2).unwrap();

    let sparse = proj.join("target/sparse");
    let sf = fs::File::create(&sparse).unwrap();
    sf.set_len(2 * 1024 * 1024).unwrap();
    set_mtime(&sparse, old);
    set_mtime(&proj.join("target"), old);

    let wl = Whitelist::empty();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);

    let res = discover_purge_candidates(&[one_root(&root)], &ctx);
    assert_eq!(res.actions.len(), 1);
    let est = res.actions[0].estimate;
    assert_eq!(est.files, 3);
    assert_eq!(est.shared_links, 2);
    assert_eq!(est.logical, 8192 + 2 * 1024 * 1024);
    assert!(
        est.allocated < est.logical,
        "sparse file allocated ({}) should be smaller than logical ({})",
        est.allocated,
        est.logical
    );
}

#[cfg(feature = "live")]
#[test]
fn discover_with_progress_groups_roots_under_purge_scope() {
    use crate::walk::discover_purge_candidates_with_progress;
    use ui::live::event_channel_with_capacity;
    use ui::progress::{ProgressEvent, ProgressModel, RunId, TaskState};

    let dir = TestDir::new("walk-progress-hierarchy");
    let home = dir.path().join("home");
    let root_a = home.join("dev-a");
    let root_b = home.join("dev-b");
    let now = SystemTime::now();
    let old = old_time(now);

    write_old_file(&root_a.join("app/Cargo.toml"), b"x", old);
    write_old_file(&root_a.join("app/Cargo.lock"), b"x", old);
    write_old_file(&root_a.join("app/target/out"), b"hello", old);
    set_mtime(&root_a.join("app/target"), old);
    fs::create_dir_all(&root_b).unwrap();

    let wl = Whitelist::empty();
    let enabled: BTreeSet<&'static str> = ["target"].into_iter().collect();
    let git = FakeGitRunner::default();
    let launchd = LaunchAgentSnapshot::disabled(dir.path().join("la"));
    let ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);

    let (tx, rx) = event_channel_with_capacity(64);
    let mut sink = clean::engine::ProgressSink::with_events(tx);
    let res = discover_purge_candidates_with_progress(
        &[one_root(&root_a), one_root(&root_b)],
        &ctx,
        &mut sink,
    );
    drop(sink);
    assert_eq!(res.actions.len(), 1);

    let mut model = ProgressModel::new(RunId(1), "coffee purge");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee purge".into(),
        at: now,
    });
    for event in rx.drain() {
        model.apply(event);
    }

    let parents: Vec<_> = model
        .tasks()
        .iter()
        .filter(|t| t.parent.is_none())
        .collect();
    assert_eq!(parents.len(), 1);
    let parent = parents[0];
    assert_eq!(parent.label, Scope::Purge.display_label());
    assert_eq!(parent.state, TaskState::Done);
    assert_eq!(parent.detail.as_deref(), Some("1 found"));

    let children: Vec<_> = model
        .tasks()
        .iter()
        .filter(|t| t.parent == Some(parent.id))
        .collect();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].state, TaskState::Done);
    assert_eq!(children[0].detail.as_deref(), Some("1 found"));
    assert_eq!(children[1].state, TaskState::Done);
    assert_eq!(children[1].detail.as_deref(), Some("none found"));

    // Pre-cancelled discovery skips roots and marks the parent cancelled.
    let cancel = AtomicBool::new(true);
    let mut cancelled_ctx = default_ctx(&home, &wl, &enabled, now, &NoProcessProbe, &git, &launchd);
    cancelled_ctx.cancel = Some(&cancel);
    let (tx_cancel, rx_cancel) = event_channel_with_capacity(64);
    let mut sink_cancel = clean::engine::ProgressSink::with_events(tx_cancel);
    let cancelled = discover_purge_candidates_with_progress(
        &[one_root(&root_a), one_root(&root_b)],
        &cancelled_ctx,
        &mut sink_cancel,
    );
    drop(sink_cancel);
    assert!(cancelled.cancelled);

    let mut cancel_model = ProgressModel::new(RunId(2), "coffee purge");
    cancel_model.apply(ProgressEvent::RunStarted {
        run_id: RunId(2),
        title: "coffee purge".into(),
        at: now,
    });
    for event in rx_cancel.drain() {
        cancel_model.apply(event);
    }
    let parent = cancel_model
        .tasks()
        .iter()
        .find(|t| t.parent.is_none())
        .expect("missing purge parent");
    assert_eq!(parent.state, TaskState::Cancelled);
    assert_eq!(parent.detail.as_deref(), Some("none found"));
    assert!(cancel_model
        .tasks()
        .iter()
        .filter(|t| t.parent == Some(parent.id))
        .all(|t| t.state == TaskState::Skipped && t.detail.as_deref() == Some("cancelled")));
}
