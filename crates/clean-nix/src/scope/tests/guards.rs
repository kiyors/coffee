use super::*;

#[test]
fn ownership_mismatch_and_symlink_dir_never_followed() {
    let dir = TestDir::new("nix-owner-symlink");
    let roots_dir = dir.path().join("gcroots");
    let outside_dir = dir.path().join("outside");
    std::fs::create_dir_all(&roots_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    // Dead symlink inside `outside`, linked into `gcroots` via a symlinked directory.
    symlink(dir.path().join("missing"), outside_dir.join("outside-dead")).unwrap();
    symlink(&outside_dir, roots_dir.join("linked-dir")).unwrap();
    symlink(dir.path().join("missing2"), roots_dir.join("owned-dead")).unwrap();

    let wl = Whitelist::empty();
    let denylist = Denylist::for_home(dir.path());
    let bogus_uid = path::current_uid().wrapping_add(1);

    let ctx = NixDiscoveryContext::new(
        NixTarget::Default {
            system: false,
            all_users: false,
        },
        NixPolicy {
            gc: false,
            gcroots: true,
            ..NixPolicy::default()
        },
        test_roots(
            &dir.path().join("no-profiles"),
            vec![roots_dir.clone()],
            &dir.path().join("store"),
        ),
        bogus_uid,
        None,
        "sha256:test".into(),
        &wl,
        &denylist,
    );

    let res = discover_nix(&ctx).expect("discover");
    assert!(res.actions.is_empty());
    assert!(res
        .exclusions
        .iter()
        .any(|e| e.reason == ExclusionReason::NotOwned));
    // `outside-dead` must never have been discovered via `linked-dir`.
    assert!(!res
        .exclusions
        .iter()
        .any(|e| e.path.to_string_lossy().contains("outside-dead")));
}

#[test]
fn device_mismatch_guard_rejects_cross_filesystem() {
    let err = path::verify_same_filesystem(100, 200, Path::new("/nix/var/nix/gcroots/sub"), false)
        .expect_err("must reject different device");
    assert_eq!(err.kind, PathErrorKind::MountCrossing);
    assert!(
        path::verify_same_filesystem(100, 100, Path::new("/nix/var/nix/gcroots/sub"), false)
            .is_ok()
    );
}

#[test]
fn direnv_project_key_supports_dot_direnv_and_layouts() {
    assert_eq!(
        direnv_project_key(Path::new("/home/alice/proj/.direnv/flake-profile-123")),
        Some(PathBuf::from("/home/alice/proj"))
    );
    assert_eq!(
        direnv_project_key(Path::new(
            "/home/alice/.local/share/direnv/layouts/abc123/flake-profile-9"
        )),
        Some(PathBuf::from(
            "/home/alice/.local/share/direnv/layouts/abc123"
        ))
    );
    assert_eq!(
        direnv_project_key(Path::new("/home/alice/proj/result")),
        None
    );
}
