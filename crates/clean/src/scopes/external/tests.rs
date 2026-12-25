use super::*;
use crate::safety::path::test_helpers::TestDir;
use crate::safety::path::{current_uid, open_root_no_follow};
use crate::safety::process::ProcessRecord;
use serde_json::json;

fn valid_usb_json(mount: &str) -> serde_json::Value {
    json!({
        "MountPoint": mount,
        "DeviceNode": "/dev/disk4s1",
        "DeviceIdentifier": "disk4s1",
        "VolumeName": "Backup",
        "Internal": false,
        "BusProtocol": "USB",
        "Writable": true,
        "WritableVolume": true,
        "WritableMedia": true,
        "FilesystemType": "apfs",
        "VolumeUUID": "11111111-2222-3333-4444-555555555555"
    })
}

fn sample_evidence(root: &Path, root_stat: &EntryStat) -> VolumeIdentityEvidence {
    VolumeIdentityEvidence {
        mount_point: normalize_mount_path(root).expect("valid test mount point"),
        device_node: "/dev/disk4s1".into(),
        device_identifier: "disk4s1".into(),
        bus_protocol: "USB".into(),
        volume_uuid: Some("11111111-2222-3333-4444-555555555555".into()),
        root_dev: root_stat.identity.dev,
        root_ino: root_stat.identity.ino,
        root_mode: root_stat.identity.mode,
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn non_macos_refuses_discover_and_revalidate() {
    let dir = TestDir::new("ext-linux-refusal");
    let config = crate::config::ConfigSnapshot {
        config: crate::config::Config::default(),
        whitelist: Whitelist::empty(),
        fingerprint: "sha256:test".into(),
        source_path: None,
        loaded_from_disk: false,
    };
    let deny = Denylist::for_home(dir.path());
    let input = PlanBuildInput {
        home: dir.path(),
        scopes: &[Scope::External],
        dry_run: true,
        permanent: false,
        tmp_min_age: Duration::from_secs(86_400),
        expected_uid: current_uid(),
        config: &config,
        denylist: &deny,
        cache_registry: None,
        tmp_roots: None,
        project_roots: None,
        now: std::time::SystemTime::now(),
        nix: None,
        external_path: None,
    };
    let snap = ProcessSnapshot::from_records(Vec::new());
    let err = discover(&input, &snap, Path::new("/mnt/usb")).unwrap_err();
    assert!(err.starts_with("coffee:"));

    let action = Action {
        id: ActionId("a1".into()),
        scope: Scope::External,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: PathBuf::from("/mnt/usb"),
            relative: PathBuf::from(".DS_Store"),
            identity: crate::plan::FileIdentity {
                dev: 1,
                ino: 2,
                mode: 0o100644,
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
            },
            kind: TargetKind::ExternalMetadata,
        },
        display: "/mnt/usb/.DS_Store".into(),
        estimate: SizeEstimate::default(),
        proof: Proof::CachePath {
            target_id: "external-metadata".into(),
            canonical_path: PathBuf::from("/mnt/usb/.DS_Store"),
        },
        guards: Vec::new(),
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: Vec::new(),
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };
    let err = revalidate(&action).unwrap_err();
    assert!(err.starts_with("coffee:"));
}

mod validation;
mod walk;
