use super::*;
use crate::plan::{Action, Outcome};
use crate::plan::{ActionKind, FileIdentity, Guard, Proof, Scope, Sink, TargetKind, TargetRef};
use std::path::Path;
use std::time::Duration;

#[test]
fn hardlinks_deduplicate_bytes_and_flag_shared_links() {
    let mut ledger = InodeLedger::new();
    let mut est = SizeEstimate::default();

    // Two hardlinks pointing at the same 4096-byte inode.
    ledger.record_entry(&mut est, 1, 100, 4096, 4096, 2);
    ledger.record_entry(&mut est, 1, 100, 4096, 4096, 2);
    // One unshared sparse file: 1 MiB logical, 4 KiB allocated.
    ledger.record_entry(&mut est, 1, 101, 1_048_576, 4096, 1);

    assert_eq!(est.files, 3);
    assert_eq!(est.shared_links, 2);
    assert_eq!(est.logical, 4096 + 1_048_576);
    assert_eq!(est.allocated, 8192);
    assert!(!est.unknown);
    assert_eq!(ledger.unique_inodes(), 2);
}

#[test]
fn volume_deltas_preserve_negative_values_and_never_sum_apfs_siblings() {
    let pool = VolumeKey::ApfsContainer { id: "disk3".into() };
    let other = VolumeKey::Device { dev: 99 };

    let before = vec![
        VolumeSample {
            key: pool.clone(),
            mount_point: PathBuf::from("/"),
            available_bytes: 10_000,
            total_bytes: 100_000,
        },
        // Second APFS volume sharing the same container pool.
        VolumeSample {
            key: pool.clone(),
            mount_point: PathBuf::from("/System/Volumes/Data"),
            available_bytes: 10_000,
            total_bytes: 100_000,
        },
        VolumeSample {
            key: other.clone(),
            mount_point: PathBuf::from("/mnt/data"),
            available_bytes: 5_000,
            total_bytes: 50_000,
        },
    ];
    let after = vec![
        VolumeSample {
            key: pool.clone(),
            mount_point: PathBuf::from("/"),
            available_bytes: 8_500, // shrank by 1500 during concurrent write
            total_bytes: 100_000,
        },
        VolumeSample {
            key: pool.clone(),
            mount_point: PathBuf::from("/System/Volumes/Data"),
            available_bytes: 8_500,
            total_bytes: 100_000,
        },
        VolumeSample {
            key: other.clone(),
            mount_point: PathBuf::from("/mnt/data"),
            available_bytes: 7_000,
            total_bytes: 50_000,
        },
    ];

    let deltas = compute_volume_deltas(&before, &after);
    assert_eq!(deltas.len(), 2, "APFS siblings must collapse to one entry");
    let apfs = deltas.iter().find(|d| d.key == pool).unwrap();
    assert_eq!(apfs.delta_bytes, -1_500);
    let ext = deltas.iter().find(|d| d.key == other).unwrap();
    assert_eq!(ext.delta_bytes, 2_000);
}

#[test]
fn summarize_run_keeps_trashed_and_owner_bytes_separate_from_removed() {
    let mk_action = |id: &str, est: SizeEstimate| Action {
        id: ActionId(id.into()),
        scope: Scope::Caches,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: PathBuf::from("/root"),
            relative: PathBuf::from(id),
            identity: FileIdentity {
                dev: 1,
                ino: 1,
                mode: 0o100644,
                size: est.logical,
                mtime_ns: 0,
                ctime_ns: 0,
            },
            kind: TargetKind::RegularFile,
        },
        display: id.into(),
        estimate: est,
        proof: Proof::ReportOnly {
            note: "test".into(),
        },
        guards: vec![Guard::OwnedByUser { uid: 501 }],
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: vec![],
        timeout: Duration::from_secs(10),
    };

    let actions = vec![
        mk_action(
            "a1",
            SizeEstimate {
                logical: 1000,
                allocated: 4096,
                files: 1,
                shared_links: 0,
                unknown: false,
            },
        ),
        mk_action(
            "a2",
            SizeEstimate {
                logical: 2000,
                allocated: 4096,
                files: 2,
                shared_links: 0,
                unknown: false,
            },
        ),
        mk_action("a3", SizeEstimate::default()),
    ];

    let mut outcomes = BTreeMap::new();
    outcomes.insert(
        ActionId("a1".into()),
        Outcome::Removed {
            logical: 1000,
            allocated: 4096,
            files: 1,
            shared_links: 0,
        },
    );
    outcomes.insert(
        ActionId("a2".into()),
        Outcome::Trashed {
            logical: 2000,
            allocated: 4096,
            files: 2,
        },
    );
    outcomes.insert(
        ActionId("a3".into()),
        Outcome::OwnerCompleted {
            reported_bytes: Some(9999),
            detail: "nix store gc".into(),
        },
    );

    let summary = summarize_run(&actions, &outcomes, &[], &[]);
    assert_eq!(summary.removed_allocated, 4096);
    assert_eq!(summary.trashed_allocated, 4096);
    assert_eq!(summary.owner_reported.len(), 1);
    assert_eq!(summary.owner_reported[0].reported_bytes, Some(9999));
}

#[test]
fn parse_apfs_container_plist_extracts_mount_points() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
<key>Containers</key>
<array>
    <dict>
        <key>ContainerReference</key>
        <string>disk3</string>
        <key>Volumes</key>
        <array>
            <dict>
                <key>MountPoint</key>
                <string>/</string>
            </dict>
            <dict>
                <key>MountPoint</key>
                <string>/System/Volumes/Data</string>
            </dict>
        </array>
    </dict>
</array>
</dict>
</plist>"#;

    let map = parse_apfs_container_plist(xml);
    assert_eq!(map.get(Path::new("/")).map(String::as_str), Some("disk3"));
    assert_eq!(
        map.get(Path::new("/System/Volumes/Data"))
            .map(String::as_str),
        Some("disk3")
    );
}

#[test]
fn apfs_sample_resolves_a_directory_below_the_mount() {
    let dir = crate::safety::path::test_helpers::TestDir::new("sample-apfs");
    let nested = dir.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    let map = BTreeMap::from([(dir.path().to_owned(), "disk-group".into())]);
    let sample = sample_volume(&nested, 0, &map).unwrap();
    assert_eq!(
        sample.key,
        VolumeKey::ApfsContainer {
            id: "disk-group".into()
        }
    );
}

#[test]
fn probe_statvfs_succeeds_on_temp_dir() {
    let (avail, total) = probe_statvfs(&std::env::temp_dir()).expect("statvfs works");
    assert!(total > 0);
    assert!(avail <= total);
}
