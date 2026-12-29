use super::*;

fn diff_row(
    key: &str,
    status: RowStatus,
    before_bytes: u64,
    before_ver: Option<&str>,
    after_bytes: u64,
    after_ver: Option<&str>,
) -> Row {
    Row {
        key: key.into(),
        label: key.into(),
        status,
        payload: RowPayload::Diff {
            before: Size {
                bytes: before_bytes,
                version: before_ver.map(str::to_owned),
            },
            after: Size {
                bytes: after_bytes,
                version: after_ver.map(str::to_owned),
            },
            delta: SizeDelta::between(before_bytes, after_bytes),
        },
        details: Vec::new(),
    }
}

#[test]
fn significance_threshold_is_separate_from_display_threshold() {
    let small = SizeDelta::between(0, SIGNIFICANCE_THRESHOLD - 1);
    assert!(!small.is_significant());
    assert!(!small.meets_min_delta(DEFAULT_MIN_SIZE_DELTA));

    let sig_but_hidden = SizeDelta::between(0, SIGNIFICANCE_THRESHOLD);
    assert!(sig_but_hidden.is_significant());
    assert!(!sig_but_hidden.meets_min_delta(DEFAULT_MIN_SIZE_DELTA));

    let shown = SizeDelta::between(0, DEFAULT_MIN_SIZE_DELTA);
    assert!(shown.is_significant());
    assert!(shown.meets_min_delta(DEFAULT_MIN_SIZE_DELTA));
}

#[test]
fn filtering_groups_counts_hidden_rows_and_emits_static_note() {
    let mut group = Group::new("packages", "Packages");
    group.rows = vec![
        // Same version, delta 10 KiB: significant (>= 8 KiB) but hidden (< 1 MiB).
        diff_row(
            "tiny",
            RowStatus::Changed,
            100,
            Some("1.0"),
            100 + 10 * 1024,
            Some("1.0"),
        ),
        // Same version, delta 2 MiB: visible.
        diff_row(
            "big",
            RowStatus::Changed,
            100,
            Some("2.0"),
            100 + 2 * 1024 * 1024,
            Some("2.0"),
        ),
        // Different version, delta 10 bytes: visible.
        diff_row(
            "bump",
            RowStatus::Changed,
            100,
            Some("1.0"),
            110,
            Some("1.1"),
        ),
        // Added, delta 1 byte: visible.
        diff_row("newpkg", RowStatus::Added, 0, None, 1, Some("0.1")),
    ];

    assert!(group.rows[0].is_significant());
    let mut report = ReportModel::new(
        "Closure diff",
        Summary {
            status: "complete".into(),
            total_before: Some(300),
            total_after: Some(300 + 10 * 1024 + 2 * 1024 * 1024 + 11),
            total_delta: Some(SizeDelta::between(
                300,
                300 + 10 * 1024 + 2 * 1024 * 1024 + 11,
            )),
            ..Summary::default()
        },
    );
    report.groups.push(group);

    let opts = RenderOptions::default();
    let filtered = report.apply_filter(&opts);
    assert_eq!(filtered.groups[0].rows.len(), 3);
    assert_eq!(filtered.groups[0].hidden_count, 1);
    assert_eq!(filtered.summary.hidden_count, 1);
    assert_eq!(
        filtered.notes.last().map(String::as_str),
        Some("1 row hidden (pass --full to show them)")
    );

    let full = report.apply_filter(&RenderOptions { full: true, ..opts });
    assert_eq!(full.groups[0].rows.len(), 4);
    assert_eq!(full.groups[0].hidden_count, 0);
    assert_eq!(full.summary.hidden_count, 0);
    assert!(full.notes.is_empty());

    let human = report.render_human(&opts);
    assert_eq!(human, filtered.render_human_raw());
    assert_eq!(report.render_human_raw(), full.render_human_raw());
    let json: ReportModel = serde_json::from_str(&report.to_json(&opts).unwrap()).unwrap();
    assert_eq!(json.schema_version, REPORT_SCHEMA_VERSION);
    assert_eq!(json.groups[0].hidden_count, 1);
    assert!(human.contains("1 row hidden (pass --full to show them)"));
    assert!(human.contains("big"));
    assert!(human.contains("bump"));
    assert!(human.contains("newpkg"));
    assert!(!human.contains("[changed] tiny"));
}

#[test]
fn cleanup_json_schema_snapshot_and_human_agreement() {
    let mut caches = Group::new("caches", "Caches");
    caches.rows.push(Row {
        key: "a1".into(),
        label: "~/.cache/pnpm".into(),
        status: RowStatus::Removed,
        payload: RowPayload::Cleanup {
            logical: Some(4096),
            allocated: Some(4096),
            files: Some(2),
            shared_links: Some(0),
            unknown: false,
            outcome: CleanupOutcome::Removed,
            reason: None,
            proof: Some("cache-path".into()),
        },
        details: Vec::new(),
    });
    caches.rows.push(Row {
        key: "a2".into(),
        label: "Example\x1b[31m.app".into(),
        status: RowStatus::Removed,
        payload: RowPayload::Cleanup {
            logical: Some(1024),
            allocated: Some(1024),
            files: Some(1),
            shared_links: Some(0),
            unknown: false,
            outcome: CleanupOutcome::Trashed,
            reason: Some("moved to Trash".into()),
            proof: Some("uninstall-bundle".into()),
        },
        details: Vec::new(),
    });

    let mut report = ReportModel::new(
        "coffee clean",
        Summary {
            status: "complete".into(),
            removed_allocated: 4096,
            trashed_allocated: 1024,
            owner_reported: None,
            observed_free_delta: None,
            ..Summary::default()
        },
    );
    report.groups.push(caches);

    let opts = RenderOptions::default();
    let json_str = report.to_json(&opts).unwrap();
    let expected = r#"{
  "schema_version": 1,
  "title": "coffee clean",
  "summary": {
    "status": "complete",
    "removed_allocated": 4096,
    "trashed_allocated": 1024,
    "owner_reported": null,
    "observed_free_delta": null,
    "hidden_count": 0
  },
  "groups": [
    {
      "id": "caches",
      "label": "Caches",
      "rows": [
        {
          "key": "a1",
          "label": "~/.cache/pnpm",
          "status": "removed",
          "payload": {
            "kind": "cleanup",
            "logical": 4096,
            "allocated": 4096,
            "files": 2,
            "shared_links": 0,
            "unknown": false,
            "outcome": "removed",
            "proof": "cache-path"
          }
        },
        {
          "key": "a2",
          "label": "Example\u001b[31m.app",
          "status": "removed",
          "payload": {
            "kind": "cleanup",
            "logical": 1024,
            "allocated": 1024,
            "files": 1,
            "shared_links": 0,
            "unknown": false,
            "outcome": "trashed",
            "reason": "moved to Trash",
            "proof": "uninstall-bundle"
          }
        }
      ],
      "hidden_count": 0,
      "total_delta": null
    }
  ]
}"#;
    assert_eq!(json_str, expected);

    let human = report.render_human(&opts);
    assert!(human.contains("removed_allocated: 4.0 KiB"));
    assert!(human.contains("trashed_allocated: 1.0 KiB (not freed)"));
    assert!(human.contains("Example\\x1b[31m.app"));
    assert!(!human.contains('\x1b'));
}

#[test]
fn exact_67_hidden_rows_remains_static_without_animation() {
    let mut group = Group::new("pkgs", "Packages");
    for i in 0..67 {
        group.rows.push(diff_row(
            &format!("p{i}"),
            RowStatus::Changed,
            0,
            Some("1.0"),
            100,
            Some("1.0"),
        ));
    }
    let mut report = ReportModel::new("diff", Summary::default());
    report.groups.push(group);

    let opts = RenderOptions::default();
    let filtered = report.apply_filter(&opts);
    assert_eq!(filtered.summary.hidden_count, 67);
    assert_eq!(
        filtered.notes.last().map(String::as_str),
        Some("67 rows hidden (pass --full to show them)")
    );
    let human = report.render_human(&opts);
    assert!(!human.contains('\x1b'));
    assert!(human.contains("67 rows hidden (pass --full to show them)"));
}

#[test]
fn render_human_colored_toggles_ansi_cleanly() {
    let mut group = Group::new("caches", "caches");
    group.rows.push(Row {
        key: "c1".into(),
        label: "npm cache".into(),
        status: RowStatus::Removed,
        payload: RowPayload::Cleanup {
            logical: Some(1024),
            allocated: Some(4096),
            files: Some(1),
            shared_links: None,
            unknown: false,
            outcome: CleanupOutcome::Removed,
            reason: None,
            proof: Some("cache".into()),
        },
        details: Vec::new(),
    });
    let mut report = ReportModel::new(
        "coffee clean",
        Summary {
            status: "complete".into(),
            ..Default::default()
        },
    );
    report.groups.push(group);

    let plain = report.render_human_colored(false);
    assert_eq!(plain, report.render_human_raw());
    assert!(!plain.contains('\x1b'));

    let colored = report.render_human_colored(true);
    assert!(colored.contains("\x1b[1;36m[caches]\x1b[0m"));
    assert!(colored.contains("\x1b[32m[removed]\x1b[0m"));
    assert!(colored.contains("\x1b[32mcomplete\x1b[0m"));
    assert_eq!(crate::strip_ansi(&colored), plain);
}
