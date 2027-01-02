use super::*;
use crate::safety::path::test_helpers::TestDir;

fn deny() -> Denylist {
    Denylist::for_home(Path::new("/Users/alice"))
}

#[test]
fn hard_denylist_blocks_protected_roots_and_ancestors() {
    let d = deny();
    let ctx = DenyContext::default();
    for path in [
        "/",
        "/System",
        "/System/Library",
        "/System/Volumes/Preboot",
        "/Library",
        "/Applications",
        "/usr",
        "/usr/local",
        "/bin",
        "/sbin",
        "/private",
        "/etc",
        "/etc/hosts",
        "/var",
        "/nix",
        "/nix/store",
        "/nix/store/abc-foo",
        "/Volumes",
        "/Users",
        "/Users/alice",
        "/Users/alice/Library",
        "/Users/alice/Library/Application Support",
        "/Users/alice/Library/Caches",
        "/Users/alice/Library/Containers",
        "/Users/alice/Library/Group Containers",
        "/Users/alice/Library/Group Containers/foo",
        "/Users/alice/Library/Keychains",
        "/Users/alice/Library/Mail",
        "/Users/alice/Library/Messages",
        "/Users/alice/Library/Safari",
        "/Users/alice/Documents",
        "/Users/alice/Documents/notes.md",
        "/Users/alice/Desktop",
        "/Users/alice/Downloads",
        "/Users/alice/Pictures",
        "/Users/alice/Movies",
        "/Users/alice/Music",
        "/Users/alice/.ssh",
        "/Users/alice/.ssh/id_ed25519",
        "/Users/alice/.gnupg",
        "/Users/alice/.Trash",
        "/Users/alice/.Trash/file.txt",
        "/Users/alice/Library/CloudStorage/iCloud",
        "/Users/alice/Dropbox/work",
    ] {
        assert!(
            d.check(Path::new(path), ctx).is_some(),
            "expected `{path}` to be denied"
        );
    }
}

#[test]
fn exact_or_ancestor_allows_scoped_children() {
    let d = deny();
    let ctx = DenyContext::default();
    for path in [
        "/Users/alice/Library/Caches/com.spotify.client",
        "/Users/alice/Library/Application Support/com.example.App",
        "/Users/alice/Library/Containers/com.example.App",
        "/Users/alice/dev/project/target",
        "/private/tmp/nix-shell.123",
    ] {
        assert!(
            d.check(Path::new(path), ctx).is_none(),
            "expected `{path}` to be allowed, got {:?}",
            d.check(Path::new(path), ctx)
        );
    }
}

#[test]
fn scoped_exceptions_apply_only_when_explicitly_enabled() {
    let d = deny();
    let app = Path::new("/Applications/Example.app");
    assert!(d.check(app, DenyContext::default()).is_some());
    assert!(d
        .check(
            app,
            DenyContext {
                allow_app_bundle: true,
                ..Default::default()
            }
        )
        .is_none());
    // Nested item inside .app or non-.app dir stays denied.
    assert!(d
        .check(
            Path::new("/Applications/Example.app/Contents"),
            DenyContext {
                allow_app_bundle: true,
                ..Default::default()
            }
        )
        .is_some());
    assert!(d
        .check(
            Path::new("/Applications/Utilities"),
            DenyContext {
                allow_app_bundle: true,
                ..Default::default()
            }
        )
        .is_some());

    let trash_item = Path::new("/Users/alice/.Trash/old.txt");
    assert!(d.check(trash_item, DenyContext::default()).is_some());
    assert!(d
        .check(
            trash_item,
            DenyContext {
                allow_trash_contents: true,
                ..Default::default()
            }
        )
        .is_none());
    // Trash root itself is never allowed even with allow_trash_contents.
    assert!(d
        .check(
            Path::new("/Users/alice/.Trash"),
            DenyContext {
                allow_trash_contents: true,
                ..Default::default()
            }
        )
        .is_some());
}

#[test]
fn linux_and_nixos_sensitive_paths_are_denied() {
    let d = deny();
    for protected in [
        "/run",
        "/run/current-system/sw/bin/coffee",
        "/Users/alice/.aws/credentials",
        "/Users/alice/.config/sops/age/keys.txt",
        "/Users/alice/.local/share/keyrings/login.keyring",
        "/Users/alice/.password-store/work.gpg",
    ] {
        assert!(
            d.check(Path::new(protected), DenyContext::default())
                .is_some(),
            "expected `{protected}` to be denied"
        );
    }
}

#[test]
fn lexical_traversal_and_symlink_to_protected_path_are_denied() {
    let d = deny();
    assert!(d
        .check(
            Path::new("/Users/alice/dev/../Documents/secret.txt"),
            DenyContext::default()
        )
        .is_some());

    let dir = TestDir::new("deny-symlink");
    let link = dir.path().join("sneaky");
    std::os::unix::fs::symlink("/etc", &link).unwrap();
    let hit = d
        .check(&link.join("hosts"), DenyContext::default())
        .expect("symlink into /etc must be denied via physical path");
    assert!(hit.via_physical_path);
}

#[test]
fn require_strictly_beneath_root_rejects_equal_and_escape() {
    let dir = TestDir::new("allowed-root");
    let root = dir.path().join("root");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(root.join("ok.txt"), b"ok").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("esc")).unwrap();

    assert!(require_strictly_beneath_root(&root, &root).is_err());
    assert!(require_strictly_beneath_root(&root.join(".."), &root).is_err());
    assert!(require_strictly_beneath_root(&root.join("ok.txt"), &root).is_ok());
    assert!(require_strictly_beneath_root(&root.join("esc/file"), &root).is_err());
}

#[test]
fn validate_project_scan_root_rejects_system_home_and_volume_roots() {
    let d = deny();
    for bad in [
        "/",
        "/Users/alice",
        "/nix",
        "/nix/store",
        "/Applications",
        "/Library",
        "/System",
        "/Volumes",
        "/Volumes/External",
        "relative/path",
    ] {
        assert!(
            d.validate_project_scan_root(Path::new(bad)).is_err(),
            "expected `{bad}` to be rejected as a project root"
        );
    }
    assert!(d
        .validate_project_scan_root(Path::new("/Users/alice/dev"))
        .is_ok());
}

#[test]
fn normalize_lexical_preserves_consecutive_leading_parents() {
    assert_eq!(normalize_lexical(Path::new("../..")), Path::new("../.."));
    assert_eq!(
        normalize_lexical(Path::new("../../../a")),
        Path::new("../../../a")
    );
    assert_eq!(
        normalize_lexical(Path::new("../a/../../b")),
        Path::new("../../b")
    );
    assert!(require_strictly_beneath_root(Path::new("../../a"), Path::new("")).is_err());
}

#[test]
fn check_link_entry_ignores_protected_destination_but_checks_parent() {
    let dir = TestDir::new("deny-link-entry");
    let link = dir.path().join("hosts-link");
    std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();

    let d = deny();
    // Normal checks follow the link and protect its destination.
    assert!(d.check(&link, DenyContext::default()).is_some());
    // Unlinking the directory entry only needs the entry and its parent checked.
    assert!(d.check_link_entry(&link).is_none());
    // A link entry under a protected parent is still refused.
    assert!(d
        .check_link_entry(Path::new("/Users/alice/Documents/link"))
        .is_some());
    assert!(d
        .check_link_entry(Path::new("/Users/alice/.Trash/link"))
        .is_some());
}

#[test]
fn check_link_entry_with_ctx_honors_trash_contents_exception() {
    let d = deny();
    let entry = Path::new("/Users/alice/.Trash/old-link");
    assert!(d.check_link_entry(entry).is_some());
    assert!(d
        .check_link_entry_with_ctx(
            entry,
            DenyContext {
                allow_trash_contents: true,
                ..Default::default()
            }
        )
        .is_none());
    // The Trash root itself stays protected even for link entries.
    assert!(d
        .check_link_entry_with_ctx(
            Path::new("/Users/alice/.Trash"),
            DenyContext {
                allow_trash_contents: true,
                ..Default::default()
            }
        )
        .is_some());
}

#[test]
fn denylist_catches_symlinked_cloud_root() {
    let dir = TestDir::new("deny-cloud-symlink");
    let home = dir.path().join("home");
    let real_dropbox = dir.path().join("real-dropbox");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&real_dropbox).unwrap();
    std::os::unix::fs::symlink(&real_dropbox, home.join("Dropbox")).unwrap();

    let d = Denylist::for_home(&home);
    assert!(d.is_cloud_path(&real_dropbox.join("notes.txt")));
    assert!(d
        .check(&real_dropbox.join("notes.txt"), DenyContext::default())
        .is_some());
}
