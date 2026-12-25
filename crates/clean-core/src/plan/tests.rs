use super::*;

fn sample_identity(ino: u64) -> FileIdentity {
    FileIdentity {
        dev: 1,
        ino,
        mode: 0o040755,
        size: 128,
        mtime_ns: 1_700_000_000_000_000_000,
        ctime_ns: 1_700_000_000_000_000_000,
    }
}

fn sample_policy() -> PolicySnapshot {
    PolicySnapshot {
        config_fingerprint: "sha256:abc".into(),
        config_version: 1,
        dry_run: true,
        permanent: false,
        allow_cloud: false,
        min_age_secs: Some(86_400),
        max_depth: Some(6),
        keep_generations: None,
        keep_since_secs: None,
    }
}

fn sample_action(id: &str, scope: Scope, root: &str, rel: &str, deps: Vec<&str>) -> Action {
    Action {
        id: ActionId(id.into()),
        scope,
        kind: ActionKind::Remove,
        target: TargetRef {
            root: PathBuf::from(root),
            relative: PathBuf::from(rel),
            identity: sample_identity(42),
            kind: TargetKind::Directory,
        },
        display: format!("{root}/{rel}"),
        estimate: SizeEstimate {
            logical: 4096,
            allocated: 4096,
            files: 1,
            shared_links: 0,
            unknown: false,
        },
        proof: Proof::CachePath {
            target_id: "npm".into(),
            canonical_path: PathBuf::from(format!("{root}/{rel}")),
        },
        guards: vec![
            Guard::OwnedByUser { uid: 501 },
            Guard::NotWhitelisted {
                config_fingerprint: "sha256:abc".into(),
            },
        ],
        sink: Sink::DirectDelete,
        owner: None,
        dependencies: deps.into_iter().map(|d| ActionId(d.into())).collect(),
        timeout: Duration::from_secs(30),
    }
}

#[test]
fn seal_orders_actions_deterministically_and_remaps_dependencies() {
    let a_tmp = sample_action("tmp-1", Scope::Tmp, "/private/tmp", "nix-shell.1", vec![]);
    let a_cache = sample_action(
        "cache-1",
        Scope::Caches,
        "/Users/alice/.npm",
        "_cacache",
        vec![],
    );
    let a_clutter = sample_action(
        "clutter-1",
        Scope::Clutter,
        "/Users/alice/dev",
        "app/.DS_Store",
        vec!["tmp-1", "cache-1"],
    );

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
    let plan_a = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Clutter, Scope::Tmp, Scope::Caches, Scope::Caches],
        sample_policy(),
        vec![a_tmp.clone(), a_clutter.clone(), a_cache.clone()],
        vec![],
        vec![],
        now,
    )
    .expect("seal plan A");

    let plan_b = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches, Scope::Tmp, Scope::Clutter],
        sample_policy(),
        vec![a_cache, a_tmp, a_clutter],
        vec![],
        vec![],
        now + Duration::from_secs(999),
    )
    .expect("seal plan B");

    assert_eq!(plan_a.id, plan_b.id);
    assert_eq!(plan_a.scopes, [Scope::Caches, Scope::Tmp, Scope::Clutter]);
    assert_eq!(plan_a.actions[0].id, ActionId("a1".into()));
    assert_eq!(plan_a.actions[0].scope, Scope::Caches);
    assert_eq!(plan_a.actions[1].id, ActionId("a2".into()));
    assert_eq!(plan_a.actions[1].scope, Scope::Tmp);
    assert_eq!(plan_a.actions[2].id, ActionId("a3".into()));
    assert_eq!(plan_a.actions[2].scope, Scope::Clutter);
    assert_eq!(
        plan_a.actions[2].dependencies,
        [ActionId("a1".into()), ActionId("a2".into())]
    );
}

#[test]
fn execution_order_respects_cross_scope_dependencies() {
    let mut earlier = sample_action(
        "earlier",
        Scope::Caches,
        "/Users/alice/.npm",
        "a",
        vec!["later"],
    );
    earlier.display = "depends on later".into();
    let later = sample_action("later", Scope::Tmp, "/private/tmp", "b", vec![]);

    let plan = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches, Scope::Tmp],
        sample_policy(),
        vec![earlier, later],
        vec![],
        vec![],
        SystemTime::UNIX_EPOCH,
    )
    .expect("seal");

    let order = plan.execution_order().expect("topological order");
    assert_eq!(order, [1, 0]);

    let mut outcomes = BTreeMap::new();
    outcomes.insert(
        ActionId("a2".into()),
        Outcome::Failed {
            error: "busy".into(),
            partial: false,
        },
    );
    assert!(plan
        .blocked_by_dependency(&plan.actions[0], &outcomes)
        .is_some());

    outcomes.insert(ActionId("a2".into()), Outcome::Unlinked);
    assert!(plan
        .blocked_by_dependency(&plan.actions[0], &outcomes)
        .is_none());
}

#[test]
fn cycle_and_missing_dependencies_are_rejected() {
    let a = sample_action("x", Scope::Caches, "/cache", "a", vec!["y"]);
    let b = sample_action("y", Scope::Caches, "/cache", "b", vec!["x"]);
    let err = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches],
        sample_policy(),
        vec![a, b],
        vec![],
        vec![],
        SystemTime::UNIX_EPOCH,
    )
    .expect_err("cycle rejected");
    assert!(err.to_string().starts_with("coffee:"));
    assert!(err.to_string().contains("cycle"));

    let c = sample_action("z", Scope::Caches, "/cache", "c", vec!["missing"]);
    let err = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches],
        sample_policy(),
        vec![c],
        vec![],
        vec![],
        SystemTime::UNIX_EPOCH,
    )
    .expect_err("missing dep rejected");
    assert!(err.to_string().contains("missing"));
}

#[test]
fn target_must_be_strictly_beneath_root() {
    for bad in ["", ".", "..", "../escape", "/abs", "a/../b", "a/./b"] {
        let action = sample_action("bad", Scope::Caches, "/Users/alice/.cache", bad, vec![]);
        assert!(
            Plan::seal(
                CommandKind::Clean,
                vec![Scope::Caches],
                sample_policy(),
                vec![action],
                vec![],
                vec![],
                SystemTime::UNIX_EPOCH,
            )
            .is_err(),
            "expected `{bad}` to be rejected"
        );
    }
}

#[test]
fn forbidden_owner_commands_are_rejected() {
    for (prog, args) in [
        ("nh", vec!["clean", "all"]),
        ("mo", vec!["clean"]),
        ("nix-collect-garbage", vec!["-d"]),
        ("brew", vec!["cleanup"]),
        ("nb", vec!["cleanup"]),
        ("pnpm", vec!["store", "prune"]),
        ("brew", vec!["uninstall", "--cask", "--zap", "foo"]),
        ("sudo", vec!["rm", "-rf", "/nix"]),
    ] {
        let mut action = sample_action("o1", Scope::Nix, "/nix", "var", vec![]);
        action.kind = ActionKind::OwnerCommand;
        action.sink = Sink::OwnerCommand {
            program: PathBuf::from(prog),
        };
        action.owner = Some(OwnerCommand {
            program: PathBuf::from(prog),
            args: args.into_iter().map(String::from).collect(),
            dry_run: Some(DryRunMode::Unsupported),
            roots: vec![PathBuf::from("/nix/store")],
            expected_effect: "owner".into(),
            timeout: Duration::from_secs(60),
            parse: OutputParser::None,
            requires_root: false,
        });
        assert!(
            Plan::seal(
                CommandKind::Clean,
                vec![Scope::Nix],
                sample_policy(),
                vec![action],
                vec![],
                vec![],
                SystemTime::UNIX_EPOCH,
            )
            .is_err(),
            "expected `{prog}` to be rejected"
        );
    }
}

#[test]
fn mutating_action_without_guards_is_rejected() {
    let mut action = sample_action("a1", Scope::Caches, "/cache", "npm", vec![]);
    action.guards.clear();
    assert!(Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches],
        sample_policy(),
        vec![action],
        vec![],
        vec![],
        SystemTime::UNIX_EPOCH,
    )
    .is_err());
}

#[test]
fn plan_round_trips_through_json_and_validates() {
    let mut action = sample_action("a1", Scope::Uninstall, "/Applications", "Foo.app", vec![]);
    action.target.kind = TargetKind::AppBundle {
        bundle_id: "com.example.Foo".into(),
        inventory_snapshot_id: "inv-1".into(),
        family_id: "example".into(),
    };
    action.proof = Proof::OwnerAbsent {
        bundle_id: "com.example.Foo".into(),
        inventory_snapshot_id: "inv-1".into(),
        checked_sources: vec!["/Applications".into()],
    };
    action.sink = Sink::Trash;

    let plan = Plan::seal(
        CommandKind::Uninstall,
        vec![Scope::Uninstall],
        sample_policy(),
        vec![action],
        vec![Exclusion {
            scope: Scope::Uninstall,
            path: PathBuf::from("/Users/alice/Library/Group Containers/example"),
            reason: ExclusionReason::ProtectedPath,
            detail: Some("holdback".into()),
        }],
        vec![Warning {
            scope: Some(Scope::Uninstall),
            code: "trash-not-freed".into(),
            message: "Trash moves do not free disk space".into(),
        }],
        SystemTime::UNIX_EPOCH + Duration::from_secs(123),
    )
    .expect("seal");

    let json = serde_json::to_string_pretty(&plan).expect("serialize");
    let decoded: Plan = serde_json::from_str(&json).expect("deserialize");
    decoded.validate().expect("validate decoded");
    assert_eq!(decoded, plan);
}

#[test]
fn file_identity_distinguishes_node_vs_exact_match() {
    let base = sample_identity(7);
    let mut touched = base;
    touched.mtime_ns += 1;
    assert!(base.matches_node(&touched));
    assert!(!base.matches_exact(&touched));

    let mut replaced = base;
    replaced.ino = 8;
    assert!(!base.matches_node(&replaced));
}

#[test]
fn validate_rejects_empty_plan_id_and_sneaky_owner_commands() {
    let mut plan = Plan::seal(
        CommandKind::Clean,
        vec![Scope::Caches],
        PolicySnapshot {
            dry_run: true,
            permanent: false,
            allow_cloud: false,
            min_age_secs: None,
            max_depth: None,
            keep_generations: None,
            keep_since_secs: None,
            config_version: 1,
            config_fingerprint: "fp".into(),
        },
        Vec::new(),
        Vec::new(),
        Vec::new(),
        SystemTime::UNIX_EPOCH,
    )
    .expect("seal");
    plan.id = PlanId(String::new());
    assert!(plan.validate().is_err());

    let id = ActionId("a1".into());
    let sneaky_sudo = OwnerCommand {
        program: PathBuf::from("/usr/bin/sudo"),
        args: vec!["rm".into(), "-rf".into(), "__nix-helper".into()],
        roots: vec![PathBuf::from("/nix/store")],
        dry_run: None,
        timeout: Duration::from_secs(10),
        expected_effect: "bad".into(),
        parse: OutputParser::None,
        requires_root: true,
    };
    assert!(validate::validate_owner_command(&sneaky_sudo, &id).is_err());

    let upper_sudo = OwnerCommand {
        program: PathBuf::from("/usr/bin/SUDO"),
        args: vec!["id".into()],
        roots: vec![PathBuf::from("/nix/store")],
        dry_run: None,
        timeout: Duration::from_secs(10),
        expected_effect: "bad".into(),
        parse: OutputParser::None,
        requires_root: false,
    };
    assert!(validate::validate_owner_command(&upper_sudo, &id).is_err());

    let pnpm_flag = OwnerCommand {
        program: PathBuf::from("pnpm"),
        args: vec!["store".into(), "--dir".into(), "/x".into(), "prune".into()],
        roots: vec![PathBuf::from("/x")],
        dry_run: None,
        timeout: Duration::from_secs(10),
        expected_effect: "bad".into(),
        parse: OutputParser::None,
        requires_root: false,
    };
    assert!(validate::validate_owner_command(&pnpm_flag, &id).is_err());
}
