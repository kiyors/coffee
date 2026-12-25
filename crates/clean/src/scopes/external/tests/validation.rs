use super::*;

#[test]
fn metadata_and_pruned_name_classification() {
    assert!(is_removable_metadata_file_name(".DS_Store"));
    assert!(is_removable_metadata_file_name("._photo.jpg"));
    assert!(is_removable_metadata_file_name("._a"));
    assert!(is_removable_metadata_name(".TemporaryItems"));

    assert!(!is_removable_metadata_file_name("._"));
    assert!(!is_removable_metadata_file_name(".ds_store"));
    assert!(!is_removable_metadata_file_name(".temporaryitems"));
    assert!(!is_removable_metadata_file_name("notes.txt"));
    assert!(!is_removable_metadata_file_name("._.Trashes"));
    assert!(!is_removable_metadata_file_name("._.Spotlight-V100"));
    assert!(!is_removable_metadata_file_name("._.fseventsd"));
    assert!(!is_removable_metadata_file_name(
        "._.DocumentRevisions-V100"
    ));

    for pruned in [
        ".Trashes",
        ".trashes",
        ".TRASHES",
        ".Trash",
        ".Trash-1000",
        ".Spotlight-V100",
        ".fseventsd",
        ".DocumentRevisions-V100",
        "System",
        "Library",
        "private",
        "Backups.backupdb",
    ] {
        assert!(
            is_pruned_dir_name(pruned),
            "expected `{pruned}` to be pruned"
        );
    }
    assert!(!is_pruned_dir_name("projects"));
}

#[test]
fn volume_json_accepts_valid_external_writable_usb() {
    let val = valid_usb_json("/Volumes/Backup");
    let info = parse_and_validate_volume_json(&val, Path::new("/Volumes/Backup/"))
        .expect("valid external USB volume must pass");
    assert_eq!(info.mount_point, PathBuf::from("/Volumes/Backup"));
    assert_eq!(info.device_node, "/dev/disk4s1");
    assert_eq!(info.device_identifier, "disk4s1");
    assert!(!info.internal);
    assert_eq!(info.bus_protocol, "USB");
    assert!(info.writable);
    assert_eq!(
        info.volume_uuid.as_deref(),
        Some("11111111-2222-3333-4444-555555555555")
    );
    assert_eq!(info.filesystem_type.as_deref(), Some("apfs"));

    // Omitting human-readable VolumeName must still succeed.
    let mut without_label = valid_usb_json("/Volumes/Backup");
    without_label.as_object_mut().unwrap().remove("VolumeName");
    assert!(parse_and_validate_volume_json(&without_label, Path::new("/Volumes/Backup")).is_ok());
}

#[test]
fn volume_json_refuses_internal_network_readonly_and_malformed() {
    let mount = Path::new("/Volumes/Backup");

    assert!(parse_and_validate_volume_json(&json!([]), mount).is_err());
    assert!(parse_and_validate_volume_json(&json!("bad"), mount).is_err());
    assert!(parse_and_validate_volume_json(&json!(null), mount).is_err());

    // Internal volume
    let mut v = valid_usb_json("/Volumes/Backup");
    v["Internal"] = json!(true);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());

    // Missing or wrong-typed Internal
    let mut v = valid_usb_json("/Volumes/Backup");
    v.as_object_mut().unwrap().remove("Internal");
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["Internal"] = json!("false");
    assert!(parse_and_validate_volume_json(&v, mount).is_err());

    // Network / virtual / empty BusProtocol
    for proto in [
        "",
        "   ",
        "Network",
        "SMB",
        "NFS",
        "AFP",
        "WebDAV",
        "iSCSI",
        "FUSE",
        "Disk Image",
        "Virtual Interface",
    ] {
        let mut v = valid_usb_json("/Volumes/Backup");
        v["BusProtocol"] = json!(proto);
        assert!(
            parse_and_validate_volume_json(&v, mount).is_err(),
            "expected BusProtocol `{proto}` to be refused"
        );
    }

    // Network flag
    let mut v = valid_usb_json("/Volumes/Backup");
    v["Network"] = json!(true);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());

    // Read-only / non-writable / unmounted
    let mut v = valid_usb_json("/Volumes/Backup");
    v["Writable"] = json!(false);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["WritableVolume"] = json!(false);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["WritableMedia"] = json!(false);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["ReadOnly"] = json!(true);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["Mounted"] = json!(false);
    assert!(parse_and_validate_volume_json(&v, mount).is_err());

    // Network filesystem types
    for fs in ["smbfs", "nfs", "afpfs", "webdav", "fuse", "autofs"] {
        let mut v = valid_usb_json("/Volumes/Backup");
        v["FilesystemType"] = json!(fs);
        assert!(
            parse_and_validate_volume_json(&v, mount).is_err(),
            "expected FilesystemType `{fs}` to be refused"
        );
    }

    // Wrong mount point / root mount
    assert!(parse_and_validate_volume_json(&valid_usb_json("/Volumes/Other"), mount).is_err());
    assert!(parse_and_validate_volume_json(&valid_usb_json("/"), Path::new("/")).is_err());

    // Invalid or mismatched DeviceNode / DeviceIdentifier
    let mut v = valid_usb_json("/Volumes/Backup");
    v["DeviceNode"] = json!("/dev/disk9s9");
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v["DeviceNode"] = json!("disk4s1");
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
    let mut v = valid_usb_json("/Volumes/Backup");
    v.as_object_mut().unwrap().remove("DeviceIdentifier");
    assert!(parse_and_validate_volume_json(&v, mount).is_err());
}

#[test]
fn volume_path_syntax_rejects_bad_paths() {
    for bad in [
        "",
        "Volumes/Backup",
        "/",
        "/Volumes",
        "/Volumes/",
        "/Volumes/../etc",
        "/Volumes/./Backup",
    ] {
        assert!(
            validate_volume_path_syntax(Path::new(bad)).is_err(),
            "expected `{bad}` to be rejected"
        );
    }
    assert_eq!(
        validate_volume_path_syntax(Path::new("/Volumes/Backup/")).unwrap(),
        PathBuf::from("/Volumes/Backup")
    );
}

#[test]
fn metadata_relative_path_validation() {
    for ok in [
        ".DS_Store",
        "dir/.DS_Store",
        ".TemporaryItems",
        "dir/.TemporaryItems",
        "dir/._photo.jpg",
    ] {
        assert!(
            validate_metadata_relative_path(Path::new(ok)).is_ok(),
            "expected `{ok}` to be accepted"
        );
    }
    for bad in [
        "",
        ".Trashes",
        ".Trashes/.DS_Store",
        "sub/.trashes/._foo",
        ".Spotlight-V100/.DS_Store",
        ".fseventsd/.DS_Store",
        ".DocumentRevisions-V100/._x",
        "._.Trashes",
        "../.DS_Store",
        "dir/regular.txt",
        "sub/.TemporaryItems/child",
    ] {
        assert!(
            validate_metadata_relative_path(Path::new(bad)).is_err(),
            "expected `{bad}` to be rejected"
        );
    }
}

#[test]
fn validate_action_contract_checks_scope_kind_and_evidence() {
    let dir = TestDir::new("ext-contract");
    let root_fd = open_root_no_follow(dir.path()).unwrap();
    let root_stat = fstat_fd(root_fd.as_fd(), dir.path()).unwrap();
    let evidence = sample_evidence(dir.path(), &root_stat);
    let evidence_json = serde_json::to_string(&evidence).unwrap();

    let make_action = |guards: Vec<Guard>, rel: &str| Action {
        id: ActionId("external-1".into()),
        scope: Scope::External,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: dir.path().to_path_buf(),
            relative: PathBuf::from(rel),
            identity: root_stat.identity,
            kind: TargetKind::ExternalMetadata,
        },
        display: dir.path().join(rel).display().to_string(),
        estimate: SizeEstimate::default(),
        proof: Proof::CachePath {
            target_id: "external-metadata".into(),
            canonical_path: dir.path().join(rel),
        },
        guards,
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: Vec::new(),
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };

    let valid = make_action(
        vec![Guard::TargetSpecific {
            name: VOLUME_GUARD_NAME.into(),
            evidence: evidence_json.clone(),
        }],
        ".DS_Store",
    );
    assert_eq!(validate_action_contract(&valid).unwrap(), evidence);

    // Missing guard
    let no_guard = make_action(vec![], ".DS_Store");
    assert!(validate_action_contract(&no_guard).is_err());

    // Malformed guard JSON
    let bad_json = make_action(
        vec![Guard::TargetSpecific {
            name: VOLUME_GUARD_NAME.into(),
            evidence: "{not json".into(),
        }],
        ".DS_Store",
    );
    assert!(validate_action_contract(&bad_json).is_err());

    // Protected .Trashes path
    let trashes = make_action(
        vec![Guard::TargetSpecific {
            name: VOLUME_GUARD_NAME.into(),
            evidence: evidence_json,
        }],
        ".Trashes/.DS_Store",
    );
    assert!(validate_action_contract(&trashes).is_err());
}
