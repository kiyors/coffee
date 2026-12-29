use super::*;
use crate::safety::path::capture_identity;
use crate::safety::path::test_helpers::TestDir;
use std::fs;

#[test]
fn helper_accepts_only_versioned_identity_sets() {
    for raw in [
        r#"{"version":1,"paths":["/tmp/user"]}"#,
        r#"{"version":1,"approved":["/Library/Caches/a.cache"]}"#,
        r#"{"version":2,"approved":null}"#,
        r#"{"version":1,"approved":[]}"#,
        r#"{"version":1,"root":"/","age":0}"#,
    ] {
        assert!(!serde_json::from_str::<Request>(raw).is_ok_and(|r| r.validate().is_ok()));
    }
    assert!(
        serde_json::from_str::<Request>(r#"{"version":1,"approved":null}"#)
            .unwrap()
            .validate()
            .is_ok()
    );
}

#[test]
fn system_whitelist_covers_aliases_and_descendants_without_hiding_siblings() {
    let whitelist = Whitelist::compile(
        &[
            "/var/log/keep.log".into(),
            "/Library/Caches/keep/**".into(),
            "~/work/**".into(),
        ],
        Path::new("/Users/test"),
    )
    .unwrap();
    assert!(protected(
        &whitelist,
        Path::new("/private/var/log/keep.log")
    ));
    assert!(protected(
        &whitelist,
        Path::new("/Library/Caches/keep/old.cache")
    ));
    assert!(!protected(
        &whitelist,
        Path::new("/Library/Caches/disposable.cache")
    ));
    assert!(!protected(
        &whitelist,
        Path::new("/private/var/log/old.log")
    ));
}

#[test]
fn only_approved_stale_files_are_unlinked_and_replacements_abort_the_batch() {
    let dir = TestDir::new("system-batch");
    let root = dir.path();
    let one = root.join("first.cache");
    let two = root.join("second.tmp");
    let keep = root.join("recent.cache");
    fs::write(&keep, b"recent").unwrap();
    for path in [&one, &two] {
        let file = fs::File::create(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(10 * 86400))
            .unwrap();
    }
    let scan = scan::fixture(root);
    assert_eq!(scan.files.len(), 2);
    let both: BTreeSet<_> = scan.files.iter().map(File::token).collect();
    let only_two = scan.files.iter().find(|f| f.path == two).unwrap().token();
    let wire = serde_json::to_vec(&Reply::Preview(scan)).unwrap();
    let Reply::Preview(roundtrip) = serde_json::from_slice(&wire).unwrap() else {
        panic!("preview")
    };
    assert_eq!(both, roundtrip.files.iter().map(File::token).collect());
    fs::write(&one, b"replacement").unwrap();
    assert!(apply(scan::fixture(root), &both, current_uid()).is_err());
    assert!(one.exists() && two.exists());
    let third = root.join("late.log");
    fs::File::create(&third)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(12345678))
        .unwrap();
    let results = apply(
        scan::fixture(root),
        &BTreeSet::from([only_two.clone()]),
        current_uid(),
    )
    .unwrap();
    assert!(results[&only_two].succeeded());
    assert!(keep.exists() && one.exists() && third.exists() && !two.exists());
}

#[test]
fn unknown_tokens_abort_and_directory_actions_require_reproof() {
    let dir = TestDir::new("system-reproof");
    let root = dir.path();
    let bundle = root.join("Install macOS Test.app");
    fs::create_dir(&bundle).unwrap();
    let parent = capture_identity(root).unwrap();
    let bundle_id = capture_identity(&bundle).unwrap();
    let file = File {
        path: bundle.clone(),
        label: "Old macOS installers".into(),
        parent: parent.identity,
        identity: bundle_id.identity,
        estimate: SizeEstimate::default(),
    };
    let token = file.token();

    let unknown = Scan {
        files: vec![File {
            path: root.join("other.cache"),
            label: "System cache".into(),
            parent: parent.identity,
            identity: bundle_id.identity,
            estimate: SizeEstimate::default(),
        }],
        ..Default::default()
    };
    assert!(apply(unknown, &BTreeSet::from([token.clone()]), current_uid()).is_err());

    let scan = Scan {
        files: vec![file],
        ..Default::default()
    };
    let results = apply(scan, &BTreeSet::from([token.clone()]), current_uid()).unwrap();
    assert!(matches!(
        &results[&token],
        Outcome::Skipped { reason } if reason == "installer eligibility changed"
    ));
    assert!(bundle.is_dir());
}

#[test]
fn recent_and_whitelisted_files_stay() {
    let dir = TestDir::new("system-keep");
    let root = dir.path();
    let recent = root.join("recent.cache");
    let old = root.join("old.cache");
    fs::write(&recent, b"recent").unwrap();
    fs::File::create(&old)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10 * 86_400))
        .unwrap();
    let scan = scan::fixture(root);
    assert_eq!(scan.files.len(), 1);
    assert_eq!(scan.files[0].path, old);
    let pattern = vec![old.to_string_lossy().into_owned()];
    let whitelist = Whitelist::compile(&pattern, Path::new("/Users/test")).unwrap();
    assert!(protected(&whitelist, &old));
    assert!(!protected(&whitelist, &recent));
    assert!(recent.exists());
}

#[test]
fn final_identity_recheck_survives_symlink_swap() {
    let dir = TestDir::new("system-swap");
    let path = dir.path().join("replace.cache");
    let saved = dir.path().join("important");
    fs::File::create(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10 * 86400))
        .unwrap();
    let fresh = scan::fixture(dir.path());
    let token = fresh.files[0].token();
    fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &path).unwrap();
    let results = apply(fresh, &BTreeSet::from([token.clone()]), current_uid()).unwrap();
    assert!(!results[&token].succeeded());
    assert!(path.is_symlink() && saved.exists());
}

#[test]
fn scan_separates_protected_from_unreadable_and_defaults_on_old_json() {
    let legacy = r#"{"files":[],"unreadable":["/tmp/io"],"busy":0,"limited":false}"#;
    let decoded: Scan = serde_json::from_str(legacy).unwrap();
    assert!(decoded.protected.is_empty());
    assert_eq!(
        decoded.unreadable,
        BTreeSet::from([PathBuf::from("/tmp/io")])
    );

    let mut scan = Scan::default();
    scan.protected
        .insert(PathBuf::from("/Library/Caches/com.apple.aned"));
    scan.unreadable.insert(PathBuf::from("/tmp/io-err"));
    let roundtrip: Scan = serde_json::from_slice(&serde_json::to_vec(&scan).unwrap()).unwrap();
    assert_eq!(
        roundtrip.protected,
        BTreeSet::from([PathBuf::from("/Library/Caches/com.apple.aned")])
    );
    assert_eq!(
        roundtrip.unreadable,
        BTreeSet::from([PathBuf::from("/tmp/io-err")])
    );
}
