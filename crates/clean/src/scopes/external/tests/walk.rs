use super::*;

#[test]
fn walk_volume_metadata_removes_only_metadata_and_prunes_system_dirs() {
    let dir = TestDir::new("ext-walk");
    let outside = TestDir::new("ext-outside");
    let root = dir.path();

    std::fs::write(root.join(".DS_Store"), b"ds").unwrap();
    std::fs::write(root.join("._keep.jpg"), b"ad").unwrap();
    std::fs::write(root.join("._.Trashes"), b"ad-trash").unwrap();
    std::fs::create_dir(root.join(".TemporaryItems")).unwrap();
    std::fs::write(root.join(".TemporaryItems/tmpfile"), b"tmp").unwrap();

    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/notes.txt"), b"user").unwrap();
    std::fs::write(root.join("docs/.DS_Store"), b"ds2").unwrap();
    std::fs::write(root.join("docs/._notes.txt"), b"ad2").unwrap();

    for pruned in [
        ".Trashes/501",
        ".Spotlight-V100",
        ".fseventsd",
        ".DocumentRevisions-V100",
    ] {
        let p = root.join(pruned);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join(".DS_Store"), b"no").unwrap();
        std::fs::write(p.join("._x"), b"no").unwrap();
    }

    // Symlink named like metadata and symlink pointing outside
    std::fs::write(outside.path().join(".DS_Store"), b"ext").unwrap();
    std::os::unix::fs::symlink(outside.path().join(".DS_Store"), root.join("docs/._link")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("symdir")).unwrap();

    // Directory masquerading as `.DS_Store`
    std::fs::create_dir(root.join("docs/.DS_Store_dir")).unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::create_dir(root.join("sub/.DS_Store")).unwrap();

    let root_fd = open_root_no_follow(root).unwrap();
    let root_stat = fstat_fd(root_fd.as_fd(), root).unwrap();
    let evidence = sample_evidence(root, &root_stat);
    let deny = Denylist::for_home(Path::new("/nonexistent-coffee-home"));
    let wl = Whitelist::empty();
    let snap = ProcessSnapshot::from_records(Vec::new());

    let ctx = WalkContext {
        root_path: root,
        root_stat: &root_stat,
        evidence: &evidence,
        expected_uid: current_uid(),
        config_fingerprint: "sha256:test",
        denylist: &deny,
        whitelist: &wl,
        processes: &snap,
        max_depth: MAX_EXTERNAL_DEPTH,
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };
    let out = walk_volume_metadata(root_fd.as_fd(), &ctx);
    assert!(!out.incomplete);

    let mut rels: Vec<PathBuf> = out
        .actions
        .iter()
        .map(|a| a.target.relative.clone())
        .collect();
    rels.sort();
    assert_eq!(
        rels,
        vec![
            PathBuf::from(".DS_Store"),
            PathBuf::from(".TemporaryItems"),
            PathBuf::from("._keep.jpg"),
            PathBuf::from("docs/.DS_Store"),
            PathBuf::from("docs/._notes.txt"),
        ]
    );
    assert!(out
        .actions
        .iter()
        .all(|a| a.scope == Scope::External && a.target.kind == TargetKind::ExternalMetadata));
    assert!(out
        .exclusions
        .iter()
        .any(|e| e.path == root.join(".Trashes") && e.reason == ExclusionReason::ProtectedPath));
    assert!(out
        .exclusions
        .iter()
        .any(|e| e.path == root.join("._.Trashes") && e.reason == ExclusionReason::ProtectedPath));
    assert!(out
        .exclusions
        .iter()
        .any(|e| e.path == root.join("docs/._link") && e.reason == ExclusionReason::ProtectedPath));
    assert!(out.exclusions.iter().any(
        |e| e.path == root.join("sub/.DS_Store") && e.reason == ExclusionReason::ProtectedPath
    ));
}

#[test]
fn walk_volume_metadata_enforces_whitelist_uid_process_and_temp_symlinks() {
    let dir = TestDir::new("ext-guards");
    let root = dir.path();

    std::fs::create_dir(root.join("keep")).unwrap();
    std::fs::write(root.join("keep/.DS_Store"), b"keep").unwrap();
    std::fs::create_dir(root.join("other")).unwrap();
    std::fs::write(root.join("other/.DS_Store"), b"del").unwrap();
    std::fs::create_dir(root.join("held")).unwrap();
    std::fs::write(root.join("held/.DS_Store"), b"held").unwrap();

    std::fs::create_dir(root.join(".TemporaryItems")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", root.join(".TemporaryItems/evil")).unwrap();

    let root_fd = open_root_no_follow(root).unwrap();
    let root_stat = fstat_fd(root_fd.as_fd(), root).unwrap();
    let evidence = sample_evidence(root, &root_stat);
    let deny = Denylist::for_home(Path::new("/nonexistent-coffee-home"));
    let wl = Whitelist::compile(
        &[root.join("keep/.DS_Store").to_string_lossy().into_owned()],
        Path::new("/nonexistent-coffee-home"),
    )
    .unwrap();
    let snap = ProcessSnapshot::from_records(vec![ProcessRecord {
        pid: 4242,
        open_fds: vec![root.join("held/.DS_Store")],
        ..Default::default()
    }]);

    let ctx = WalkContext {
        root_path: root,
        root_stat: &root_stat,
        evidence: &evidence,
        expected_uid: current_uid(),
        config_fingerprint: "sha256:test",
        denylist: &deny,
        whitelist: &wl,
        processes: &snap,
        max_depth: MAX_EXTERNAL_DEPTH,
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };
    let out = walk_volume_metadata(root_fd.as_fd(), &ctx);

    let rels: Vec<PathBuf> = out
        .actions
        .iter()
        .map(|a| a.target.relative.clone())
        .collect();
    assert_eq!(rels, vec![PathBuf::from("other/.DS_Store")]);
    assert!(
        out.exclusions
            .iter()
            .any(|e| e.path == root.join("keep/.DS_Store")
                && e.reason == ExclusionReason::Whitelisted)
    );
    assert!(out.exclusions.iter().any(
        |e| e.path == root.join("held/.DS_Store") && e.reason == ExclusionReason::ActiveProcess
    ));
    assert!(out
        .exclusions
        .iter()
        .any(|e| e.path == root.join(".TemporaryItems")
            && e.reason == ExclusionReason::ProtectedPath));

    // UID mismatch excludes everything.
    let wrong_uid_ctx = WalkContext {
        expected_uid: current_uid().wrapping_add(1),
        ..ctx
    };
    let out_uid = walk_volume_metadata(root_fd.as_fd(), &wrong_uid_ctx);
    assert!(out_uid.actions.is_empty());
    assert!(out_uid
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::NotOwned));
}

#[test]
fn walk_volume_metadata_respects_max_depth() {
    let dir = TestDir::new("ext-depth");
    let root = dir.path();
    std::fs::create_dir_all(root.join("a/b/c")).unwrap();
    std::fs::write(root.join("a/.DS_Store"), b"1").unwrap();
    std::fs::write(root.join("a/b/c/.DS_Store"), b"2").unwrap();

    let root_fd = open_root_no_follow(root).unwrap();
    let root_stat = fstat_fd(root_fd.as_fd(), root).unwrap();
    let evidence = sample_evidence(root, &root_stat);
    let deny = Denylist::for_home(Path::new("/nonexistent-coffee-home"));
    let wl = Whitelist::empty();
    let snap = ProcessSnapshot::from_records(Vec::new());

    let ctx = WalkContext {
        root_path: root,
        root_stat: &root_stat,
        evidence: &evidence,
        expected_uid: current_uid(),
        config_fingerprint: "sha256:test",
        denylist: &deny,
        whitelist: &wl,
        processes: &snap,
        max_depth: 2,
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };
    let out = walk_volume_metadata(root_fd.as_fd(), &ctx);
    let rels: Vec<PathBuf> = out
        .actions
        .iter()
        .map(|a| a.target.relative.clone())
        .collect();
    assert_eq!(rels, vec![PathBuf::from("a/.DS_Store")]);
}
