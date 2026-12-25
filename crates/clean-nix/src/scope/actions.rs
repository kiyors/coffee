use super::*;

/// Build the `OwnerCommand` action for `nix store gc [--max SIZE]`.
pub fn build_gc_action(
    id: ActionId,
    program: &Path,
    store_root: &Path,
    max_gc_bytes: Option<&str>,
    timeout: Duration,
    dependencies: Vec<ActionId>,
    requires_root: bool,
) -> Result<Action, String> {
    let mut args = vec!["store".to_string(), "gc".to_string()];
    if let Some(max) = max_gc_bytes {
        let validated = validate_max_size(max)?;
        args.push("--max".to_string());
        args.push(validated);
    }
    assert_no_forbidden_nix_command(program, &args)?;

    let display = if let Some(max) = max_gc_bytes {
        format!("nix store gc --max {max}")
    } else {
        "nix store gc".to_string()
    };

    Ok(Action {
        id,
        scope: Scope::Nix,
        kind: ActionKind::OwnerCommand,
        target: TargetRef {
            root: store_root.to_path_buf(),
            relative: PathBuf::new(),
            identity: FileIdentity {
                dev: 0,
                ino: 0,
                mode: 0,
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
            },
            kind: TargetKind::Directory,
        },
        display,
        estimate: SizeEstimate {
            logical: 0,
            allocated: 0,
            files: 0,
            shared_links: 0,
            unknown: true,
        },
        proof: Proof::OwnerCommand {
            command_id: "nix-store-gc".into(),
            declared_roots: vec![store_root.to_path_buf()],
            dry_run_supported: max_gc_bytes.is_none(),
        },
        guards: vec![Guard::TargetSpecific {
            name: "owner-command".into(),
            evidence: "nix store gc after symlink pruning; never runs nix-collect-garbage -d"
                .into(),
        }],
        sink: Sink::OwnerCommand {
            program: program.to_path_buf(),
        },
        owner: Some(crate::plan::OwnerCommand {
            program: program.to_path_buf(),
            args,
            dry_run: Some(if max_gc_bytes.is_none() {DryRunMode::Flag{flag:"--dry-run".into()}} else {DryRunMode::Unsupported}),
            roots: vec![store_root.to_path_buf()],
            expected_effect:
                "Collect unreachable Nix store paths (exact paths chosen by Nix); never deletes active generations"
                    .into(),
            timeout,
            parse: OutputParser::NixStoreGc,
            requires_root,
        }),
        dependencies,
        timeout,
    })
}

/// Build the `OwnerCommand` action for `nix-store --optimise`.
pub fn build_optimise_action(
    id: ActionId,
    program: &Path,
    store_root: &Path,
    timeout: Duration,
    dependencies: Vec<ActionId>,
    requires_root: bool,
) -> Result<Action, String> {
    let args = vec!["--optimise".to_string()];
    assert_no_forbidden_nix_command(program, &args)?;

    Ok(Action {
        id,
        scope: Scope::Nix,
        kind: ActionKind::OwnerCommand,
        target: TargetRef {
            root: store_root.to_path_buf(),
            relative: PathBuf::new(),
            identity: FileIdentity {
                dev: 0,
                ino: 0,
                mode: 0,
                size: 0,
                mtime_ns: 0,
                ctime_ns: 0,
            },
            kind: TargetKind::Directory,
        },
        display: "nix-store --optimise".to_string(),
        estimate: SizeEstimate {
            logical: 0,
            allocated: 0,
            files: 0,
            shared_links: 0,
            unknown: true,
        },
        proof: Proof::OwnerCommand {
            command_id: "nix-store-optimise".into(),
            declared_roots: vec![store_root.to_path_buf()],
            dry_run_supported: false,
        },
        guards: vec![Guard::TargetSpecific {
            name: "owner-command".into(),
            evidence: "nix-store --optimise runs at most once after pruning/GC".into(),
        }],
        sink: Sink::OwnerCommand {
            program: program.to_path_buf(),
        },
        owner: Some(crate::plan::OwnerCommand {
            program: program.to_path_buf(),
            args,
            dry_run: Some(DryRunMode::Unsupported),
            roots: vec![store_root.to_path_buf()],
            expected_effect: "Hardlink-deduplicate identical files in the Nix store".into(),
            timeout,
            parse: OutputParser::None,
            requires_root,
        }),
        dependencies,
        timeout,
    })
}
