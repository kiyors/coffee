use super::test_helpers::TestDir;
use super::*;

#[test]
fn validate_relative_rejects_root_and_escapes() {
    for bad in ["", ".", "..", "../a", "a/../b", "a/./b", "/etc/passwd"] {
        assert!(
            validate_relative_components(Path::new(bad)).is_err(),
            "expected `{bad}` to be rejected"
        );
    }
    assert_eq!(
        validate_relative_components(Path::new("sub/dir/file"))
            .expect("valid")
            .len(),
        3
    );
}

#[test]
fn delete_verified_beneath_removes_nested_tree_and_counts_entries() {
    let dir = TestDir::new("nested-delete");
    let root = dir.path();
    let target = root.join("cache");
    std::fs::create_dir_all(target.join("a/b")).unwrap();
    std::fs::write(target.join("a/b/file1"), vec![1u8; 4096]).unwrap();
    std::fs::write(target.join("top"), vec![2u8; 1024]).unwrap();

    let root_stat = capture_identity(root).unwrap();
    let target_stat = capture_identity(&target).unwrap();

    let report = delete_verified_beneath(
        root,
        Path::new("cache"),
        &DeleteOptions {
            expected_root: Some(root_stat.identity),
            expected_target: target_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect("delete succeeds");

    assert!(!target.exists());
    assert_eq!(report.estimate.files, 2);
    assert_eq!(report.estimate.logical, 5120);
    assert_eq!(report.unlinked_dirs, 3);
}

#[test]
fn symlink_at_target_is_unlinked_without_touching_its_target() {
    let dir = TestDir::new("symlink-target");
    let root = dir.path();
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let sentinel = outside.join("keep.txt");
    std::fs::write(&sentinel, b"do not delete").unwrap();

    let link = root.join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let link_stat = capture_identity(&link).unwrap();
    assert!(link_stat.is_symlink());

    let report = delete_verified_beneath(
        root,
        Path::new("link"),
        &DeleteOptions {
            expected_root: None,
            expected_target: link_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect("unlink symlink succeeds");

    assert_eq!(report.unlinked_symlinks, 1);
    assert_eq!(report.unlinked_dirs, 0);
    assert!(std::fs::symlink_metadata(&link).is_err());
    assert!(sentinel.exists(), "symlink target must remain intact");
}

#[test]
fn symlink_inside_tree_is_never_followed() {
    let dir = TestDir::new("symlink-inside");
    let root = dir.path();
    let victim = root.join("victim");
    std::fs::create_dir(&victim).unwrap();
    let victim_file = victim.join("important.txt");
    std::fs::write(&victim_file, b"keep").unwrap();

    let target = root.join("target");
    std::fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&victim, target.join("escape")).unwrap();
    let target_stat = capture_identity(&target).unwrap();

    let report = delete_verified_beneath(
        root,
        Path::new("target"),
        &DeleteOptions {
            expected_root: None,
            expected_target: target_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect("delete succeeds");

    assert!(!target.exists());
    assert_eq!(report.unlinked_symlinks, 1);
    assert!(victim_file.exists(), "external symlink target must survive");
}

#[test]
fn symlink_in_parent_component_is_refused() {
    let dir = TestDir::new("symlink-parent");
    let root = dir.path();
    let real = root.join("real");
    std::fs::create_dir(&real).unwrap();
    let leaf = real.join("leaf");
    std::fs::write(&leaf, b"hi").unwrap();
    std::os::unix::fs::symlink(&real, root.join("via")).unwrap();

    let leaf_stat = capture_identity(&leaf).unwrap();
    let err = delete_verified_beneath(
        root,
        Path::new("via/leaf"),
        &DeleteOptions {
            expected_root: None,
            expected_target: leaf_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect_err("symlink parent must fail");

    assert_eq!(
        err.kind,
        PathErrorKind::SymlinkEncountered,
        "unexpected error: {err:?}"
    );
    assert!(!err.partial);
    assert!(leaf.exists());
}

#[test]
fn replaced_directory_survives_final_unlink() {
    let dir = TestDir::new("directory-swap");
    let root = open_root_no_follow(dir.path()).unwrap();
    let original = dir.path().join("artifact");
    std::fs::create_dir(&original).unwrap();
    let expected = capture_identity(&original).unwrap().identity;
    std::fs::rename(&original, dir.path().join("old")).unwrap();
    std::fs::create_dir(&original).unwrap();
    let err = unlink_at(root.as_fd(), c"artifact", &expected, &original, true).unwrap_err();
    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(err.partial);
    assert!(original.is_dir());
}

#[test]
fn new_child_after_planning_prevents_directory_removal() {
    let dir = TestDir::new("directory-drift");
    let target = dir.path().join("artifact");
    std::fs::create_dir(&target).unwrap();
    let expected = capture_identity(&target).unwrap().identity;
    let child = target.join("new-work");
    std::fs::write(&child, b"keep").unwrap();
    let err = delete_verified_beneath(
        dir.path(),
        Path::new("artifact"),
        &DeleteOptions {
            expected_root: Some(capture_identity(dir.path()).unwrap().identity),
            expected_target: expected,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(!err.partial);
    assert_eq!(std::fs::read(child).unwrap(), b"keep");
}

#[test]
fn identity_mismatch_skips_deletion() {
    let dir = TestDir::new("identity-mismatch");
    let root = dir.path();
    let target = root.join("item");
    std::fs::write(&target, b"original").unwrap();
    let stale_stat = capture_identity(&target).unwrap();

    // Replace file with a new inode.
    std::fs::rename(&target, root.join("old")).unwrap();
    std::fs::write(&target, b"replacement").unwrap();

    let err = delete_verified_beneath(
        root,
        Path::new("item"),
        &DeleteOptions {
            expected_root: None,
            expected_target: stale_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect_err("stale identity must fail");

    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(!err.partial);
    assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
}

#[test]
fn guard_protecting_descendant_prevents_any_deletion() {
    let dir = TestDir::new("guard-descendant");
    let root = dir.path();
    let target = root.join("proj");
    std::fs::create_dir_all(target.join("nested")).unwrap();
    std::fs::write(target.join("a.txt"), b"a").unwrap();
    std::fs::write(target.join("nested/keep.txt"), b"keep").unwrap();
    let target_stat = capture_identity(&target).unwrap();

    let guard = |rel: &Path, _is_symlink: bool| {
        rel.ends_with("keep.txt")
            .then(|| "whitelisted descendant".to_string())
    };

    let err = delete_verified_beneath(
        root,
        Path::new("proj"),
        &DeleteOptions {
            expected_root: None,
            expected_target: target_stat.identity,
            expected_uid: current_uid(),
            guard: Some(&guard),
        },
    )
    .expect_err("protected descendant must abort whole delete");

    assert_eq!(err.kind, PathErrorKind::Protected);
    assert!(!err.partial);
    assert!(
        target.join("a.txt").exists(),
        "preflight must keep siblings"
    );
    assert!(target.join("nested/keep.txt").exists());
}

#[test]
fn symlink_descendant_is_unlinked_with_link_entry_guard_semantics() {
    let dir = TestDir::new("guard-symlink-descendant");
    let root = dir.path();
    let victim = root.join("victim");
    std::fs::create_dir(&victim).unwrap();
    std::fs::write(victim.join("important"), b"keep").unwrap();

    let target = root.join("cache");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("a.txt"), b"a").unwrap();
    std::os::unix::fs::symlink(&victim, target.join("link")).unwrap();
    let target_stat = capture_identity(&target).unwrap();

    let seen = std::cell::RefCell::new(Vec::new());
    let guard = |rel: &Path, is_symlink: bool| -> Option<String> {
        seen.borrow_mut().push((rel.to_path_buf(), is_symlink));
        // Mirrors the denylist link-entry rule: a symlink pointing at a
        // protected destination may be unlinked, but a regular entry there is
        // refused. The guard must see `is_symlink == true` for the link.
        if rel.ends_with("link") && !is_symlink {
            Some("protected destination".into())
        } else {
            None
        }
    };

    let report = delete_verified_beneath(
        root,
        Path::new("cache"),
        &DeleteOptions {
            expected_root: None,
            expected_target: target_stat.identity,
            expected_uid: current_uid(),
            guard: Some(&guard),
        },
    )
    .expect("symlink descendant is unlinked as a link entry");

    assert!(!target.exists());
    assert_eq!(report.unlinked_symlinks, 1);
    assert!(
        victim.join("important").exists(),
        "symlink destination must survive"
    );

    let seen = seen.into_inner();
    assert!(seen.contains(&(PathBuf::from("cache"), false)));
    assert!(seen.contains(&(PathBuf::from("cache/link"), true)));
    assert!(!seen.contains(&(PathBuf::from("cache/link"), false)));
}

#[test]
fn ownership_mismatch_refuses_deletion() {
    let dir = TestDir::new("ownership");
    let root = dir.path();
    let target = root.join("mine");
    std::fs::write(&target, b"mine").unwrap();
    let stat = capture_identity(&target).unwrap();
    let wrong_uid = current_uid().wrapping_add(1);

    let err = delete_verified_beneath(
        root,
        Path::new("mine"),
        &DeleteOptions {
            expected_root: None,
            expected_target: stat.identity,
            expected_uid: wrong_uid,
            guard: None,
        },
    )
    .expect_err("wrong owner must be refused");

    assert_eq!(err.kind, PathErrorKind::OwnershipMismatch);
    assert!(!err.partial);
    assert!(target.exists());
}

#[test]
fn unlink_symlink_beneath_verifies_type_and_returns_target() {
    let dir = TestDir::new("unlink-symlink");
    let root = dir.path();
    let link = root.join("result");
    std::os::unix::fs::symlink("/nix/store/abc-example", &link).unwrap();
    let stat = capture_identity(&link).unwrap();

    let err = unlink_symlink_beneath(
        root,
        Path::new("result"),
        &stat.identity,
        Path::new("/nix/store/different"),
        current_uid(),
    )
    .unwrap_err();
    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(link.is_symlink());
    let target = unlink_symlink_beneath(
        root,
        Path::new("result"),
        &stat.identity,
        Path::new("/nix/store/abc-example"),
        current_uid(),
    )
    .expect("unlink symlink");
    assert_eq!(target, PathBuf::from("/nix/store/abc-example"));
    assert!(std::fs::symlink_metadata(&link).is_err());

    let regular = root.join("regular");
    std::fs::write(&regular, b"not a link").unwrap();
    let reg_stat = capture_identity(&regular).unwrap();
    let err = unlink_symlink_beneath(
        root,
        Path::new("regular"),
        &reg_stat.identity,
        Path::new("unused"),
        current_uid(),
    )
    .expect_err("regular file must not be unlinked as symlink");
    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(regular.exists());
}

#[test]
fn inspect_beneath_counts_hardlinks_once_and_marks_shared() {
    let dir = TestDir::new("inspect-hardlink");
    let root = dir.path();
    let target = root.join("bundle");
    std::fs::create_dir(&target).unwrap();
    let first = target.join("first");
    std::fs::write(&first, vec![7u8; 4096]).unwrap();
    std::fs::hard_link(&first, target.join("second")).unwrap();

    let (_root_stat, _target_stat, estimate) =
        inspect_beneath(root, Path::new("bundle")).expect("inspect");
    assert_eq!(estimate.files, 2);
    assert_eq!(estimate.shared_links, 2);
    assert_eq!(estimate.logical, 4096);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_volume_case_sensitivity_probe_succeeds() {
    let dir = TestDir::new("case-sens");
    let result = path_case_sensitive(dir.path());
    assert!(
        result.is_some(),
        "macOS fpathconf(_PC_CASE_SENSITIVE) should return Some"
    );
}

#[test]
fn verify_same_filesystem_rejects_mount_crossing() {
    assert!(verify_same_filesystem(10, 10, Path::new("/tmp/a"), false).is_ok());
    let err = verify_same_filesystem(10, 11, Path::new("/tmp/mnt"), false)
        .expect_err("different dev must be rejected");
    assert_eq!(err.kind, PathErrorKind::MountCrossing);
    assert!(!err.partial);
    let partial_err = verify_same_filesystem(10, 11, Path::new("/tmp/mnt"), true)
        .expect_err("partial flag preserved");
    assert!(partial_err.partial);
}

#[test]
fn root_identity_mismatch_refuses_deletion() {
    let dir = TestDir::new("root-mismatch");
    let root = dir.path();
    let target = root.join("item");
    std::fs::write(&target, b"keep").unwrap();
    let mut wrong_root = capture_identity(root).unwrap().identity;
    wrong_root.ino = wrong_root.ino.wrapping_add(1);
    let target_stat = capture_identity(&target).unwrap();

    let err = delete_verified_beneath(
        root,
        Path::new("item"),
        &DeleteOptions {
            expected_root: Some(wrong_root),
            expected_target: target_stat.identity,
            expected_uid: current_uid(),
            guard: None,
        },
    )
    .expect_err("root mismatch must fail");
    assert_eq!(err.kind, PathErrorKind::IdentityMismatch);
    assert!(!err.partial);
    assert!(target.exists());
}
