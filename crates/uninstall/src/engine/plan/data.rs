use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_app_data_and_agents(
    input: &UninstallPlanInput<'_>,
    app: &InstalledApp,
    app_idx: usize,
    bundle_temp_id: &ActionId,
    bundle_id_str: &str,
    proc_snap: &ProcessSnapshot,
    also_removing_paths: &[PathBuf],
    choose: &mut dyn FnMut(&crate::data::DataRow) -> bool,
    acc: &mut PlanAccums,
) {
    // Report references even when the user explicitly keeps all data.
    if input.data_mode == DataMode::KeepData {
        let refs = inspect_app_launchd(input.home, app, input.user_launch_agents_dir, &[]);
        for agent in refs.user_agents {
            acc.warnings.push(Warning {
                scope: Some(Scope::Uninstall),
                code: "retained-launch-agent".into(),
                message: format!(
                    "Review retained LaunchAgent `{}` after uninstall",
                    agent.path.display()
                ),
            });
        }
        return;
    }

    // Family and sibling guard before planning any data or LaunchAgent actions.
    let family_verdict =
        evaluate_family_guard(app, input.initial_inventory, true, also_removing_paths);

    // Discover data rows even if family guard holds, so they are listed in exclusions with cause.
    let data = discover_app_data(input.home, app, input.data_mode);
    if data.incomplete {
        acc.incomplete = true;
    }
    for w in data.warnings {
        acc.warnings.push(Warning {
            scope: Some(Scope::Uninstall),
            code: "data-discovery".to_string(),
            message: w,
        });
    }

    // Inspect user LaunchAgents and deferred system launchd dirs.
    let launchd: AppLaunchdInspection = inspect_app_launchd(
        input.home,
        app,
        input.user_launch_agents_dir,
        input.system_launchd_dirs,
    );
    if launchd.incomplete {
        acc.incomplete = true;
    }
    for w in launchd.warnings {
        acc.warnings.push(Warning {
            scope: Some(Scope::Uninstall),
            code: "launchd-probe".to_string(),
            message: w,
        });
    }
    for deferred in &launchd.deferred {
        acc.exclusions.push(Exclusion {
            scope: Scope::Uninstall,
            path: deferred.path.clone(),
            reason: ExclusionReason::SystemPath,
            detail: Some(format!("{}: {}", deferred.kind, deferred.detail)),
        });
    }

    if let FamilyGuardVerdict::Hold { cause, detail } = family_verdict {
        for row in data.rows {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: row.path,
                reason: ExclusionReason::Other {
                    message: cause.as_str().to_string(),
                },
                detail: Some(detail.clone()),
            });
        }
        for agent in launchd.user_agents {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: agent.path,
                reason: ExclusionReason::Other {
                    message: cause.as_str().to_string(),
                },
                detail: Some(format!("{detail}; LaunchAgent retained for review")),
            });
        }
        return;
    }

    // Add data rows (holdbacks and non-selected rows become explicit exclusions).
    for (data_idx, row) in data.rows.into_iter().enumerate() {
        // Interactive selection is limited to exact app-owned IDs. Shared
        // roots and name-only matches can never be promoted by this prompt.
        let explicit_holdback = row.class == DataClass::Holdback
            && !input.dry_run
            && app
                .bundle_id
                .as_deref()
                .is_some_and(|id| row.relative == Path::new(id))
            && input
                .denylist
                .check(&row.path, DenyContext::default())
                .is_none()
            && input
                .config
                .whitelist
                .check(&row.path, path_case_sensitive(&row.root))
                .is_none()
            && choose(&row);
        if !row.selected && !explicit_holdback {
            let reason = match row.class {
                DataClass::Holdback => ExclusionReason::ProtectedPath,
                _ => ExclusionReason::Other {
                    message: "not-preselected".to_string(),
                },
            };
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: row.path,
                reason,
                detail: Some(row.reason),
            });
            continue;
        }

        if let Some(hit) = input.denylist.check(&row.path, DenyContext::default()) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: row.path,
                reason: ExclusionReason::ProtectedPath,
                detail: Some(hit.to_string()),
            });
            continue;
        }
        let row_case = path_case_sensitive(&row.root);
        if let Some(hit) = input.config.whitelist.check(&row.path, row_case) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: row.path,
                reason: ExclusionReason::Whitelisted,
                detail: Some(hit.to_string()),
            });
            continue;
        }
        let Ok(data_root_stat) = capture_identity(&row.root) else {
            acc.incomplete = true;
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: row.path,
                reason: ExclusionReason::UnknownProbe,
                detail: Some("could not stat Library container root".to_string()),
            });
            continue;
        };

        let temp_id = ActionId(format!("uninstall-data-{app_idx}-{data_idx}"));
        let is_dir = row.identity.is_dir();
        let (kind, sink) = if input.permanent {
            (ActionKind::Remove, Sink::DirectDelete)
        } else {
            (ActionKind::MoveToTrash, Sink::Trash)
        };
        acc.actions.push(Action {
            id: temp_id.clone(),
            scope: Scope::Uninstall,
            kind,
            target: TargetRef {
                root: row.root.clone(),
                relative: row.relative.clone(),
                identity: row.identity,
                kind: if is_dir {
                    TargetKind::Directory
                } else {
                    TargetKind::RegularFile
                },
            },
            display: row.path.to_string_lossy().into_owned(),
            estimate: row.estimate,
            proof: Proof::OwnerAbsent {
                bundle_id: bundle_id_str.to_string(),
                inventory_snapshot_id: input.initial_inventory.snapshot_id.clone(),
                checked_sources: input
                    .initial_inventory
                    .scanned_roots
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
            },
            guards: vec![
                Guard::NotWhitelisted {
                    config_fingerprint: input.config.fingerprint.clone(),
                },
                Guard::OwnedByUser {
                    uid: input.expected_uid,
                },
                Guard::NoProcessHolder {
                    snapshot_id: proc_snap.snapshot_id().to_string(),
                },
                Guard::NotSystemPath {
                    lexical_path: row.path.clone(),
                    physical_path: row.path.clone(),
                    denylist_version: clean::safety::deny::DENYLIST_VERSION,
                },
                Guard::TargetSpecific {
                    name: "family-guard".to_string(),
                    evidence: "clear".to_string(),
                },
            ],
            sink,
            owner: None,
            dependencies: vec![bundle_temp_id.clone()],
            timeout: DEFAULT_UNINSTALL_ACTION_TIMEOUT,
        });
        acc.meta_by_temp.insert(
            temp_id,
            UninstallActionMeta::AppData {
                app: app.clone(),
                root_identity: data_root_stat.identity,
                launchd_snapshot: None,
                explicit_holdback,
            },
        );
    }

    // Add exact-matched user LaunchAgents (dependent on bundle action + sibling guard).
    for (la_idx, agent) in launchd.user_agents.into_iter().enumerate() {
        if let Some(hit) = input.denylist.check(&agent.path, DenyContext::default()) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: agent.path,
                reason: ExclusionReason::ProtectedPath,
                detail: Some(hit.to_string()),
            });
            continue;
        }
        let la_case = path_case_sensitive(&agent.dir);
        if let Some(hit) = input.config.whitelist.check(&agent.path, la_case) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: agent.path,
                reason: ExclusionReason::Whitelisted,
                detail: Some(hit.to_string()),
            });
            continue;
        }
        let Ok(la_root_stat) = capture_identity(&agent.dir) else {
            acc.incomplete = true;
            continue;
        };
        let temp_id = ActionId(format!("uninstall-la-{app_idx}-{la_idx}"));
        let (kind, sink) = if input.permanent {
            (ActionKind::Remove, Sink::DirectDelete)
        } else {
            (ActionKind::MoveToTrash, Sink::Trash)
        };
        acc.actions.push(Action {
            id: temp_id.clone(),
            scope: Scope::Uninstall,
            kind,
            target: TargetRef {
                root: agent.dir.clone(),
                relative: agent.relative.clone(),
                identity: agent.identity,
                kind: TargetKind::RegularFile,
            },
            display: format!("LaunchAgent: {}", agent.path.display()),
            estimate: SizeEstimate {
                logical: agent.identity.size,
                allocated: agent.identity.size,
                files: 1,
                shared_links: 0,
                unknown: false,
            },
            proof: Proof::OwnerAbsent {
                bundle_id: bundle_id_str.to_string(),
                inventory_snapshot_id: input.initial_inventory.snapshot_id.clone(),
                checked_sources: vec![agent.dir.to_string_lossy().into_owned()],
            },
            guards: vec![
                Guard::NotWhitelisted {
                    config_fingerprint: input.config.fingerprint.clone(),
                },
                Guard::OwnedByUser {
                    uid: input.expected_uid,
                },
                Guard::TargetSpecific {
                    name: "launchd-exact-match".to_string(),
                    evidence: agent.match_reason,
                },
            ],
            sink,
            owner: None,
            dependencies: vec![bundle_temp_id.clone()],
            timeout: DEFAULT_UNINSTALL_ACTION_TIMEOUT,
        });
        acc.meta_by_temp.insert(
            temp_id,
            UninstallActionMeta::AppData {
                app: app.clone(),
                root_identity: la_root_stat.identity,
                launchd_snapshot: Some(launchd.snapshot.clone()),
                explicit_holdback: false,
            },
        );
    }
}
