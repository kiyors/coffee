use super::*;

/// Mutable accumulators threaded through bundle and data/LaunchAgent planning.
pub(super) struct PlanAccums {
    pub(super) actions: Vec<Action>,
    pub(super) exclusions: Vec<Exclusion>,
    pub(super) warnings: Vec<Warning>,
    pub(super) meta_by_temp: BTreeMap<ActionId, UninstallActionMeta>,
    pub(super) incomplete: bool,
}

mod data;
use data::plan_app_data_and_agents;

pub(crate) fn build_with_selection(
    input: &UninstallPlanInput<'_>,
    process_probe: &mut dyn ProcessProbe,
    choose: &mut dyn FnMut(&crate::data::DataRow) -> bool,
) -> Result<BuiltUninstallPlan, PlanError> {
    let mut acc = PlanAccums {
        actions: Vec::new(),
        exclusions: Vec::new(),
        warnings: Vec::new(),
        meta_by_temp: BTreeMap::new(),
        incomplete: input.initial_inventory.incomplete,
    };

    if input.initial_inventory.incomplete {
        for err in &input.initial_inventory.errors {
            acc.warnings.push(Warning {
                scope: Some(Scope::Uninstall),
                code: "inventory-incomplete".to_string(),
                message: err.clone(),
            });
        }
    }

    let process_snapshot = match process_probe.snapshot(false) {
        Ok(snap) => {
            if !snap.unreadable_pids().is_empty() {
                acc.incomplete = true;
                acc.warnings.push(Warning {
                    scope: Some(Scope::Uninstall),
                    code: "process-probe-incomplete".to_string(),
                    message: format!(
                        "coffee: could not inspect {} current-user process(es); keeping running-guarded apps conservatively",
                        snap.unreadable_pids().len()
                    ),
                });
            }
            if !snap.restricted_system_pids().is_empty() {
                acc.warnings.push(Warning {
                    scope: Some(Scope::Uninstall),
                    code: "process-probe-system-restricted".to_string(),
                    message: format!(
                        "Skipped protected descriptors in {} Apple system agent(s); cwd, mappings, arguments, and readable descriptors were still checked.",
                        snap.restricted_system_pids().len()
                    ),
                });
            }
            Some(snap)
        }
        Err(err) => {
            acc.incomplete = true;
            acc.warnings.push(Warning {
                scope: Some(Scope::Uninstall),
                code: "process-probe-failed".to_string(),
                message: err.message,
            });
            None
        }
    };

    // Probe Homebrew installed casks read-only once for this plan.
    let cask_inv = probe_installed_casks(input.cask_runner, DEFAULT_BREW_PROBE_TIMEOUT, None);
    if let CaskInventory::ProbeFailed { ref reason } = cask_inv {
        acc.incomplete = true;
        acc.warnings.push(Warning {
            scope: Some(Scope::Uninstall),
            code: "brew-probe-failed".to_string(),
            message: format!(
                "{reason}; refusing direct deletion of apps until Homebrew state can be verified"
            ),
        });
    }

    let also_removing_paths: Vec<PathBuf> =
        input.selected_apps.iter().map(|a| a.path.clone()).collect();

    for (app_idx, app) in input.selected_apps.iter().enumerate() {
        let safe_name = sanitize_terminal(&app.display_name);

        // Protected / system app refusal.
        if app.protected || app.read_only {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::SystemPath,
                detail: Some(format!(
                    "`{safe_name}` is a protected system application and cannot be uninstalled"
                )),
            });
            continue;
        }

        // Process probe failure/incompleteness fails closed.
        let Some(ref proc_snap) = process_snapshot else {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(format!(
                    "process probe failed; refusing to uninstall `{safe_name}`"
                )),
            });
            continue;
        };
        if !proc_snap.unreadable_pids().is_empty() {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(format!(
                    "process probe incomplete; refusing to uninstall `{safe_name}`"
                )),
            });
            continue;
        }

        // Running app guard (literal executable path or bundle ID).
        let holders = running_holders_for_app(app, proc_snap);
        if !holders.is_empty() {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::ActiveProcess,
                detail: Some(format!(
                    "`{safe_name}` is currently running: {}",
                    holders.join("; ")
                )),
            });
            continue;
        }

        // Fail closed if Homebrew probe failed (never directly delete a possibly cask-managed app).
        if let CaskInventory::ProbeFailed { ref reason } = cask_inv {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(format!(
                    "Homebrew probe failed ({reason}); keeping `{safe_name}` and its data"
                )),
            });
            continue;
        }

        // Denylist check (allow explicit `.app` bundle directly under `/Applications`).
        let deny_ctx = DenyContext {
            allow_app_bundle: true,
            ..DenyContext::default()
        };
        if let Some(hit) = input.denylist.check(&app.path, deny_ctx) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::ProtectedPath,
                detail: Some(hit.to_string()),
            });
            continue;
        }

        let case_sensitive = path_case_sensitive(&app.root);
        if let Some(hit) = input.config.whitelist.check(&app.path, case_sensitive) {
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::Whitelisted,
                detail: Some(hit.to_string()),
            });
            continue;
        }

        let Ok(root_stat) = capture_identity(&app.root) else {
            acc.incomplete = true;
            acc.exclusions.push(Exclusion {
                scope: Scope::Uninstall,
                path: app.path.clone(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(format!(
                    "could not stat parent directory `{}`",
                    app.root.display()
                )),
            });
            continue;
        };

        let cask_match = cask_inv.find_cask_for_app(app);
        if let CaskInventory::Available(items) = &cask_inv {
            let matches = items
                .iter()
                .filter(|item| {
                    item.app_bundles.iter().any(|b| {
                        app.path
                            .file_name()
                            .is_some_and(|name| name.eq_ignore_ascii_case(b))
                    })
                })
                .count();
            if matches > 0
                && (matches != 1
                    || cask_match.is_none()
                    || app.root == input.home.join("Applications")
                    || cask_match.is_some_and(|c| c.app_bundles.len() != 1))
            {
                acc.exclusions.push(Exclusion {scope:Scope::Uninstall,path:app.path.clone(),reason:ExclusionReason::UnknownProbe,detail:Some("ambiguous cask ownership or multiple app artifacts; inspect Homebrew manually".into())});
                continue;
            }
        }
        let bundle_temp_id = ActionId(format!("uninstall-app-{app_idx}"));
        let bundle_id_str = app.bundle_id.clone().unwrap_or_default();

        let (kind, sink, owner, proof, timeout) = if let Some(cask) = cask_match {
            let owner_cmd = build_cask_uninstall_owner_command(
                input.cask_runner.program(),
                &cask.token,
                &app.path,
                DEFAULT_BREW_UNINSTALL_TIMEOUT,
            )
            .map_err(|msg| PlanError { message: msg })?;
            let program = owner_cmd.program.clone();
            (
                ActionKind::OwnerCommand,
                Sink::OwnerCommand { program },
                Some(owner_cmd),
                Proof::OwnerCommand {
                    command_id: "brew-uninstall-cask".to_string(),
                    declared_roots: vec![app.path.clone()],
                    dry_run_supported: false,
                },
                DEFAULT_BREW_UNINSTALL_TIMEOUT,
            )
        } else {
            let (kind, sink) = if input.permanent {
                (ActionKind::Remove, Sink::DirectDelete)
            } else {
                (ActionKind::MoveToTrash, Sink::Trash)
            };
            (
                kind,
                sink,
                None,
                Proof::ReportOnly {
                    note: format!(
                        "user-selected app bundle{}",
                        if bundle_id_str.is_empty() {
                            String::new()
                        } else {
                            format!(" ({bundle_id_str})")
                        }
                    ),
                },
                DEFAULT_UNINSTALL_ACTION_TIMEOUT,
            )
        };

        let guards = vec![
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
                lexical_path: app.path.clone(),
                physical_path: app.physical_path.clone(),
                denylist_version: clean::safety::deny::DENYLIST_VERSION,
            },
        ];

        acc.actions.push(Action {
            id: bundle_temp_id.clone(),
            scope: Scope::Uninstall,
            kind,
            target: TargetRef {
                root: app.root.clone(),
                relative: app.relative.clone(),
                identity: app.identity,
                kind: TargetKind::AppBundle {
                    bundle_id: bundle_id_str.clone(),
                    inventory_snapshot_id: input.initial_inventory.snapshot_id.clone(),
                    family_id: app.family_id.clone(),
                },
            },
            display: format!(
                "{}{}",
                app.display_name,
                cask_match
                    .map(|c| format!(" [brew cask: {}]", c.token))
                    .unwrap_or_default()
            ),
            estimate: app.estimate,
            proof,
            guards,
            sink,
            owner,
            dependencies: Vec::new(),
            timeout,
        });
        acc.meta_by_temp.insert(
            bundle_temp_id.clone(),
            UninstallActionMeta::AppBundle {
                app: app.clone(),
                root_identity: root_stat.identity,
                cask_token: cask_match.map(|c| c.token.clone()),
            },
        );

        plan_app_data_and_agents(
            input,
            app,
            app_idx,
            &bundle_temp_id,
            &bundle_id_str,
            proc_snap,
            &also_removing_paths,
            choose,
            &mut acc,
        );
    }
    let PlanAccums {
        mut actions,
        exclusions,
        mut warnings,
        mut meta_by_temp,
        incomplete,
    } = acc;

    if !input.permanent && actions.iter().any(|a| matches!(a.sink, Sink::Trash)) {
        warnings.push(Warning {
            scope: Some(Scope::Uninstall),
            code: "trash-not-freed".to_string(),
            message: "items moved to Trash are not freed until Trash is emptied".to_string(),
        });
    }

    // Reproduce `Plan::seal`'s deterministic sort order so sidecar metadata maps cleanly
    // onto canonical `a1..an` action IDs.
    let mut order: Vec<usize> = (0..actions.len()).collect();
    order.sort_by(|&a, &b| {
        clean::plan::action_sort_key(&actions[a])
            .cmp(&clean::plan::action_sort_key(&actions[b]))
            .then_with(|| actions[a].id.cmp(&actions[b].id))
    });
    let mut meta: BTreeMap<ActionId, UninstallActionMeta> = BTreeMap::new();
    for (canonical_idx, orig_idx) in order.into_iter().enumerate() {
        let orig_id = &actions[orig_idx].id;
        if let Some(m) = meta_by_temp.remove(orig_id) {
            meta.insert(ActionId(format!("a{}", canonical_idx + 1)), m);
        }
    }

    let policy = PolicySnapshot {
        config_fingerprint: input.config.fingerprint.clone(),
        config_version: input.config.config.version,
        dry_run: input.dry_run,
        permanent: input.permanent,
        allow_cloud: false,
        min_age_secs: None,
        max_depth: None,
        keep_generations: None,
        keep_since_secs: None,
    };

    clean::accounting::reconcile_links(&mut actions);
    let plan = Plan::seal(
        CommandKind::Uninstall,
        vec![Scope::Uninstall],
        policy,
        actions,
        exclusions,
        warnings,
        input.now,
    )?;

    Ok(BuiltUninstallPlan {
        plan,
        meta,
        discovery_incomplete: incomplete,
    })
}
