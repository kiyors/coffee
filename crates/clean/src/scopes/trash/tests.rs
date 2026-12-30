use super::*;
use crate::engine::{self, ExecuteOptions, ProgressSink};
use crate::safety::process::{ProcessRecord, StaticProcessProbe};
use std::fs;

#[test]
fn freedesktop_pairs_depend_on_item_success_and_keep_unmatched_files() {
    super::super::scope_tests::with_home(Scope::Trash, |input| {
        let files = input.home.join("Trash/files");
        let info = input.home.join("Trash/info");
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&info).unwrap();
        for name in ["open", "unpaired", "ok"] {
            fs::write(files.join(name), b"data").unwrap();
        }
        for name in ["open", "other", "ok"] {
            fs::write(info.join(format!("{name}.trashinfo")), b"record").unwrap();
        }
        let snap = ProcessSnapshot::from_records(vec![ProcessRecord {
            pid: 41,
            open_fds: vec![files.join("open")],
            ..Default::default()
        }]);
        let out = discover_at(&files, &input, &snap).unwrap();
        assert_eq!(out.actions.len(), 2);
        assert_eq!(out.actions[0].target.full_path(), files.join("ok"));
        assert_eq!(out.actions[1].target.full_path(), info.join("ok.trashinfo"));
        assert_eq!(out.actions[1].dependencies, vec![out.actions[0].id.clone()]);
        assert_eq!(out.exclusions.len(), 2);
        assert!(files.join("unpaired").exists());
    });
}

#[test]
fn trash_scope_never_deletes_the_root_or_a_new_holder() {
    super::super::scope_tests::with_home(Scope::Trash, |mut input| {
        // Avoid using the real XDG_DATA_HOME, even in Linux CI.
        let root = input.home.join(".Trash");
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("folder/content"), "test").unwrap();
        fs::write(root.join("kept"), "test").unwrap();
        let snap = ProcessSnapshot::from_records(vec![]);
        let out = discover_at(&root, &input, &snap).unwrap();
        assert_eq!(out.actions.len(), 2);
        let mut probe =
            StaticProcessProbe::with_snapshot(ProcessSnapshot::from_records(vec![ProcessRecord {
                pid: 42,
                open_fds: vec![root.join("kept")],
                ..Default::default()
            }]));
        // Build from the isolated Trash fixture on either platform.
        input.scopes = &[Scope::Trash];
        let mut built = engine::discover_and_seal_plan(
            &PlanBuildInput {
                scopes: &[Scope::Caches],
                ..input
            },
            &mut probe,
        )
        .unwrap();
        built.plan = crate::plan::Plan::seal(
            crate::plan::CommandKind::Clean,
            vec![Scope::Trash],
            built.plan.policy,
            out.actions,
            out.exclusions,
            out.warnings,
            input.now,
        )
        .unwrap();
        for a in &built.plan.actions {
            built
                .expected_roots
                .insert(a.id.clone(), out.expected_roots["trash-0"]);
        }
        let opts = ExecuteOptions {
            home: input.home,
            expected_uid: input.expected_uid,
            config: input.config,
            denylist: input.denylist,
            sample_volumes: false,
            helper_client: None,
        };
        engine::execute_plan(&built, &opts, &mut probe, &mut ProgressSink::disabled()).unwrap();
        assert!(root.is_dir() && root.join("kept").exists());
        assert!(!root.join("folder").exists());
    });
}

#[test]
fn trash_only_discovery_skips_process_probe_when_missing_or_empty() {
    struct PanicProbe;
    impl crate::safety::process::ProcessProbe for PanicProbe {
        fn snapshot(
            &mut self,
            _force_refresh: bool,
        ) -> Result<ProcessSnapshot, crate::safety::process::ProcessProbeError> {
            panic!("process probe must not run when Trash is missing or empty");
        }
    }

    super::super::scope_tests::with_home(Scope::Trash, |input| {
        let mut probe = PanicProbe;
        // Missing Trash.
        let built = engine::discover_and_seal_plan(&input, &mut probe).unwrap();
        assert!(built.plan.actions.is_empty());

        // Existing empty Trash.
        fs::create_dir_all(resolve_user_trash_dir(input.home)).unwrap();
        let built = engine::discover_and_seal_plan(&input, &mut probe).unwrap();
        assert!(built.plan.actions.is_empty());
    });
}

#[test]
fn trash_runs_before_orphans_and_has_entries_reflects_state() {
    assert!(Scope::Trash.order_rank() < Scope::Orphans.order_rank());
    super::super::scope_tests::with_home(Scope::Trash, |input| {
        // Test the isolated flat `.Trash` layout directly (never depends on XDG_DATA_HOME).
        let flat = input.home.join(".Trash");
        assert!(!has_entries_at(&flat, input.expected_uid));
        fs::create_dir_all(&flat).unwrap();
        assert!(!has_entries_at(&flat, input.expected_uid));
        fs::write(flat.join("item"), b"old").unwrap();
        assert!(has_entries_at(&flat, input.expected_uid));

        // On freedesktop `Trash/files`, `preflight_state_at` also opens sibling `Trash/info`.
        let xdg_files = input.home.join("Trash/files");
        let xdg_info = input.home.join("Trash/info");
        fs::create_dir_all(&xdg_files).unwrap();
        fs::create_dir_all(&xdg_info).unwrap();
        assert!(!has_entries_at(&xdg_files, input.expected_uid));
        fs::write(xdg_files.join("item"), b"old").unwrap();
        assert!(has_entries_at(&xdg_files, input.expected_uid));
    });
}
