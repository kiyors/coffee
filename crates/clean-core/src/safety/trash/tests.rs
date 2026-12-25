use super::*;
use crate::safety::path::{capture_identity, current_uid, test_helpers::TestDir};

#[test]
fn collision_candidate_preserves_extension_and_dotfiles() {
    assert_eq!(
        format_collision_candidate(OsStr::new("Foo.app"), " 2026-12-25 12.00.00"),
        OsString::from("Foo 2026-12-25 12.00.00.app")
    );
    assert_eq!(
        format_collision_candidate(OsStr::new("plain"), " 2"),
        OsString::from("plain 2")
    );
    assert_eq!(
        format_collision_candidate(OsStr::new(".hidden"), " 2"),
        OsString::from(".hidden 2")
    );
}

#[test]
fn trash_move_handles_collision_and_reports_trashed_outcome() {
    let dir = TestDir::new("trash-collision");
    let root = dir.path().join("apps");
    let trash = dir.path().join("trash");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&trash).unwrap();

    let app1 = root.join("Demo.app");
    std::fs::create_dir(&app1).unwrap();
    std::fs::write(app1.join("bin"), b"hello-world").unwrap();

    // Pre-populate collision entry in Trash.
    std::fs::create_dir(trash.join("Demo.app")).unwrap();

    let root_id = capture_identity(&root).unwrap().identity;
    let target_id = capture_identity(&app1).unwrap().identity;
    let now = UNIX_EPOCH + std::time::Duration::from_secs(1_766_664_000);

    let receipt = move_to_trash_beneath(
        &root,
        Path::new("Demo.app"),
        &trash,
        &TrashOptions {
            expected_root: Some(root_id),
            expected_target: target_id,
            expected_uid: current_uid(),
            reject_symlink_target: true,
            measure_size: true,
            now,
        },
    )
    .expect("trash move succeeds");

    assert!(!app1.exists());
    assert!(receipt.trashed_path.exists());
    assert_ne!(receipt.trashed_path, trash.join("Demo.app"));
    assert!(trash.join("Demo.app").exists(), "existing trash item kept");
    assert!(receipt.estimate.logical >= 11);

    let outcome = receipt.into_outcome();
    assert!(matches!(outcome, Outcome::Trashed { .. }));
    assert!(outcome.succeeded());
}

#[test]
fn trash_move_refuses_symlink_trash_root() {
    let dir = TestDir::new("trash-symlink");
    let root = dir.path().join("apps");
    let real_trash = dir.path().join("real-trash");
    let link_trash = dir.path().join("link-trash");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&real_trash).unwrap();
    std::os::unix::fs::symlink(&real_trash, &link_trash).unwrap();

    let app = root.join("Keep.app");
    std::fs::create_dir(&app).unwrap();
    let target_id = capture_identity(&app).unwrap().identity;

    let err = move_to_trash_beneath(
        &root,
        Path::new("Keep.app"),
        &link_trash,
        &TrashOptions {
            expected_root: None,
            expected_target: target_id,
            expected_uid: current_uid(),
            reject_symlink_target: true,
            measure_size: true,
            now: SystemTime::now(),
        },
    )
    .expect_err("symlinked trash must be refused");
    assert_eq!(err.kind, TrashErrorKind::SymlinkEncountered);
    assert!(app.exists(), "source must stay untouched");
}

#[test]
fn trash_move_refuses_identity_drift() {
    let dir = TestDir::new("trash-drift");
    let root = dir.path().join("apps");
    let trash = dir.path().join("trash");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&trash).unwrap();

    let app = root.join("Swap.app");
    std::fs::create_dir(&app).unwrap();
    let mut wrong_id = capture_identity(&app).unwrap().identity;
    wrong_id.ino = wrong_id.ino.wrapping_add(1);

    let err = move_to_trash_beneath(
        &root,
        Path::new("Swap.app"),
        &trash,
        &TrashOptions {
            expected_root: None,
            expected_target: wrong_id,
            expected_uid: current_uid(),
            reject_symlink_target: true,
            measure_size: true,
            now: SystemTime::now(),
        },
    )
    .expect_err("identity mismatch must be refused");
    assert_eq!(err.kind, TrashErrorKind::IdentityMismatch);
    assert!(app.exists());
}

#[test]
fn trash_move_refuses_symlink_target_when_configured() {
    let dir = TestDir::new("trash-symtarget");
    let root = dir.path().join("apps");
    let trash = dir.path().join("trash");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&trash).unwrap();

    let link = root.join("Link.app");
    std::os::unix::fs::symlink("/nonexistent", &link).unwrap();
    let target_id = capture_identity(&link).unwrap().identity;

    let err = move_to_trash_beneath(
        &root,
        Path::new("Link.app"),
        &trash,
        &TrashOptions {
            expected_root: None,
            expected_target: target_id,
            expected_uid: current_uid(),
            reject_symlink_target: true,
            measure_size: true,
            now: SystemTime::now(),
        },
    )
    .expect_err("symlink target must be refused");
    assert_eq!(err.kind, TrashErrorKind::SymlinkEncountered);
    assert!(link.symlink_metadata().is_ok());
}
