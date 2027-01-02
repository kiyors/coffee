use super::nix_discovery::discover_nix_scope;
use super::progress::PROC_TASK_ID;
use super::*;

/// Shared discovery and sealing path used by BOTH dry-run and real runs.
pub fn discover_and_seal_plan(
    input: &PlanBuildInput<'_>,
    probe: &mut dyn ProcessProbe,
) -> Result<BuiltPlan, PlanBuildError> {
    discover_and_seal_plan_with_progress(input, probe, &mut ProgressSink::disabled())
}

/// Discovery and sealing with per-scope live progress events (`⏸` -> `▸` -> `✓`).
pub fn discover_and_seal_plan_with_progress(
    input: &PlanBuildInput<'_>,
    probe: &mut dyn ProcessProbe,
    progress: &mut ProgressSink,
) -> Result<BuiltPlan, PlanBuildError> {
    discover_batches(input, probe, progress, None)
}

pub(super) fn discover_batches(
    input: &PlanBuildInput<'_>,
    probe: &mut dyn ProcessProbe,
    progress: &mut ProgressSink,
    stream: Option<&super::stream::BatchSender>,
) -> Result<BuiltPlan, PlanBuildError> {
    let mut combined = DiscoveryOutput::default();
    let mut pending_helper: Option<PendingHelper> = None;

    let has_non_nix = input.scopes.iter().any(|&s| s != Scope::Nix);
    let only_trash_needs_processes = input.scopes.contains(&Scope::Trash)
        && input
            .scopes
            .iter()
            .all(|&s| matches!(s, Scope::Nix | Scope::Trash));

    // Preflight Trash before probing processes so TCC refusal (EPERM on ~/.Trash)
    // or an empty/missing Trash skips the expensive live process snapshot.
    let prepared_trash = if only_trash_needs_processes {
        scopes::trash::preflight(input).map_err(PlanBuildError::Refused)?
    } else {
        None
    };
    let needs_process_snapshot = if only_trash_needs_processes {
        prepared_trash.is_some()
    } else {
        has_non_nix
    };
    let process_snapshot = if needs_process_snapshot {
        progress.task_started_in(None, PROC_TASK_ID, "Checking running processes", 0, 0);
        for &scope in input.scopes {
            progress.scope_prepare(scope);
        }
        match probe.snapshot(false) {
            Ok(snap) if !snap.unreadable_pids().is_empty() => {
                progress.task_done_with_detail(PROC_TASK_ID, true, Some("incomplete"));
                let pids = snap.unreadable_pids();
                let sample = pids
                    .iter()
                    .take(5)
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if pids.len() > 5 { ", ..." } else { "" };
                combined.incomplete = true;
                combined.warnings.push(Warning {
                    scope: None,
                    code: "process-probe-incomplete".into(),
                    message: format!(
                        "Unable to inspect {} current-user process(es) (pid {sample}{suffix}). Kept all candidates.",
                        pids.len()
                    ),
                });
                None
            }
            Ok(snap) => {
                progress.task_done_with_detail(PROC_TASK_ID, false, Some("ready"));
                if !snap.restricted_system_pids().is_empty() {
                    let pids = snap.restricted_system_pids();
                    let sample = pids
                        .iter()
                        .take(5)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let suffix = if pids.len() > 5 { ", ..." } else { "" };
                    let message = if cfg!(target_os = "macos") {
                        format!(
                            "Skipped protected descriptors in {} Apple system agent(s) (pid {sample}{suffix}); cwd, mappings, arguments, and readable descriptors were still checked.",
                            pids.len()
                        )
                    } else {
                        format!(
                            "Skipped kernel-restricted metadata in {} privileged or non-dumpable process(es) (pid {sample}{suffix}); readable metadata and arguments were still checked.",
                            pids.len()
                        )
                    };
                    combined.warnings.push(Warning {
                        scope: None,
                        code: "process-probe-system-restricted".into(),
                        message,
                    });
                }
                Some(snap)
            }
            Err(err) => {
                progress.task_done_with_detail(PROC_TASK_ID, true, Some("probe failed"));
                combined.incomplete = true;
                combined.warnings.push(Warning {
                    scope: None,
                    code: "process-probe-failed".into(),
                    message: err.message.clone(),
                });
                for &scope in input.scopes {
                    if scope == Scope::Nix {
                        continue;
                    }
                    combined.exclusions.push(Exclusion {
                        scope,
                        path: input.home.to_path_buf(),
                        reason: ExclusionReason::UnknownProbe,
                        detail: Some(err.message.clone()),
                    });
                }
                None
            }
        }
    } else {
        for &scope in input.scopes {
            progress.scope_prepare(scope);
        }
        None
    };

    for (idx, &scope) in input.scopes.iter().enumerate() {
        if SignalGuard::received().is_some() {
            for &pending_scope in &input.scopes[idx..] {
                progress.scope_scan_done(
                    pending_scope,
                    false,
                    true,
                    "cancelled",
                    &scope_count_detail(0),
                    0,
                );
            }
            break;
        }
        progress.scope_start(scope);

        let mut skipped = false;
        // An empty or inaccessible Trash also leaves the snapshot absent
        // when no other user scope needs it.
        let mut scope_out = if scope != Scope::Nix && process_snapshot.is_none() {
            skipped = true;
            DiscoveryOutput::default()
        } else {
            match scope {
                Scope::External => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    let Some(volume) = input.external_path else {
                        progress.scope_scan_done(
                            scope,
                            true,
                            false,
                            "missing --path",
                            &scope_count_detail(0),
                            0,
                        );
                        return Err(PlanBuildError::Failed(
                            "coffee: external requires --path <VOLUME>".into(),
                        ));
                    };
                    match scopes::external::discover(input, snap, volume) {
                        Ok(out) => out,
                        Err(msg) => {
                            progress.scope_scan_done(
                                scope,
                                true,
                                false,
                                "refused",
                                &scope_count_detail(0),
                                0,
                            );
                            return Err(PlanBuildError::Refused(msg));
                        }
                    }
                }
                Scope::Trash => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    if let Some(ref prepared) = prepared_trash {
                        scopes::trash::discover_prepared(prepared, input, snap)
                    } else {
                        match scopes::trash::discover(input, snap) {
                            Ok(out) => out,
                            Err(msg) => {
                                progress.scope_scan_done(
                                    scope,
                                    true,
                                    false,
                                    "refused",
                                    &scope_count_detail(0),
                                    0,
                                );
                                return Err(PlanBuildError::Refused(msg));
                            }
                        }
                    }
                }
                #[cfg(target_os = "macos")]
                Scope::System => scopes::system::discover(
                    input,
                    process_snapshot.as_ref().expect("checked above"),
                ),
                #[cfg(not(target_os = "macos"))]
                Scope::System => {
                    progress.scope_scan_done(
                        scope,
                        true,
                        false,
                        "unsupported",
                        &scope_count_detail(0),
                        0,
                    );
                    return Err(PlanBuildError::Refused(
                        "coffee: system cleanup requires macOS. Omit the system scope.".into(),
                    ));
                }
                Scope::Tools => scopes::tools::discover(
                    input,
                    process_snapshot.as_ref().expect("checked above"),
                ),
                Scope::Caches => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    if let Some(reg) = input.cache_registry {
                        let ctx = scopes::caches::CacheDiscoveryContext {
                            home: input.home,
                            registry: reg,
                            expected_uid: input.expected_uid,
                            config_fingerprint: &input.config.fingerprint,
                            denylist: input.denylist,
                            whitelist: &input.config.whitelist,
                            processes: snap,
                            timeout: scopes::caches::DEFAULT_CACHE_TIMEOUT,
                        };
                        scopes::caches::discover_with(&ctx)
                    } else {
                        scopes::caches::discover(
                            input.home,
                            input.expected_uid,
                            &input.config.fingerprint,
                            input.denylist,
                            &input.config.whitelist,
                            snap,
                        )
                    }
                }
                Scope::Tmp => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    if let Some(ref roots) = input.tmp_roots {
                        let ctx = scopes::tmp::TmpDiscoveryContext {
                            roots: roots.clone(),
                            min_age: input.tmp_min_age,
                            now: input.now,
                            expected_uid: input.expected_uid,
                            config_fingerprint: &input.config.fingerprint,
                            denylist: input.denylist,
                            whitelist: &input.config.whitelist,
                            processes: snap,
                            timeout: scopes::tmp::DEFAULT_TMP_TIMEOUT,
                        };
                        scopes::tmp::discover_with(&ctx)
                    } else {
                        scopes::tmp::discover(
                            input.tmp_min_age,
                            input.expected_uid,
                            &input.config.fingerprint,
                            input.denylist,
                            &input.config.whitelist,
                            snap,
                        )
                    }
                }
                Scope::Clutter => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    let roots = input
                        .project_roots
                        .clone()
                        .unwrap_or_else(|| input.config.config.effective_project_roots(input.home));
                    scopes::clutter::discover(
                        &roots,
                        input.expected_uid,
                        &input.config.fingerprint,
                        input.denylist,
                        &input.config.whitelist,
                        snap,
                    )
                }
                Scope::Nix => {
                    let Some(nix_input) = input.nix.as_ref() else {
                        progress.scope_scan_done(
                            scope,
                            true,
                            false,
                            "missing options",
                            &scope_count_detail(0),
                            0,
                        );
                        return Err(PlanBuildError::Failed(
                            "coffee: internal error: `nix` scope selected without Nix options; rerun `coffee clean nix ...`".into(),
                        ));
                    };
                    if nix_input.automatic && !nix_input.roots.store_root.exists() {
                        skipped = true;
                        combined.warnings.push(Warning {
                            scope: Some(Scope::Nix),
                            code: "no-store".into(),
                            message: "No local Nix store found. Skipped Nix cleanup.".into(),
                        });
                        DiscoveryOutput::default()
                    } else {
                        let discovery =
                            discover_nix_scope(input, nix_input).and_then(|(mut out, pending)| {
                                if input.dry_run {
                                    for action in &mut out.actions {
                                        scopes::nix::preview_gc(
                                            action,
                                            &crate::nix::runner::SystemCommandRunner,
                                        )
                                        .map_err(PlanBuildError::OwnerPreview)?;
                                    }
                                }
                                Ok((out, pending))
                            });
                        match discovery {
                            Ok((out, pending)) => {
                                if pending.is_some() {
                                    pending_helper = pending;
                                }
                                out
                            }
                            Err(err)
                                if nix_input.automatic
                                    && matches!(
                                        err,
                                        PlanBuildError::Refused(_)
                                            | PlanBuildError::OwnerPreview(_)
                                    ) =>
                            {
                                // Never prune links after a failed preview. Keep independent scopes usable.
                                combined.incomplete = true;
                                combined.warnings.push(Warning {
                                    scope: Some(Scope::Nix),
                                    code: "nix-skipped".into(),
                                    message: format!("Skipped Nix cleanup. {}", err.message()),
                                });
                                skipped = true;
                                DiscoveryOutput::default()
                            }
                            Err(err) => {
                                progress.scope_scan_done(
                                    scope,
                                    true,
                                    false,
                                    "error",
                                    &scope_count_detail(0),
                                    0,
                                );
                                return Err(err);
                            }
                        }
                    }
                }
                Scope::Media => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    match scopes::media::discover(input, snap) {
                        Ok(out) => out,
                        Err(msg) => {
                            progress.scope_scan_done(
                                scope,
                                true,
                                false,
                                "refused",
                                &scope_count_detail(0),
                                0,
                            );
                            return Err(PlanBuildError::Refused(msg));
                        }
                    }
                }
                Scope::Orphans => {
                    let snap = process_snapshot.as_ref().expect("checked above");
                    match scopes::orphans::discover(input, snap) {
                        Ok(out) => out,
                        Err(msg) => {
                            progress.scope_scan_done(
                                scope,
                                true,
                                false,
                                "refused",
                                &scope_count_detail(0),
                                0,
                            );
                            return Err(PlanBuildError::Refused(msg));
                        }
                    }
                }
                Scope::Purge | Scope::Uninstall => {
                    progress.scope_scan_done(
                        scope,
                        true,
                        false,
                        "invalid scope",
                        &scope_count_detail(0),
                        0,
                    );
                    return Err(PlanBuildError::Failed(
                        "coffee: use the separate purge or uninstall command".into(),
                    ));
                }
            }
        };

        let found = scope_out.actions.len();
        let count_detail = scope_count_detail(found);
        let incomplete = scope_out.incomplete;
        let scan_detail = if skipped {
            "skipped"
        } else if incomplete {
            "incomplete"
        } else {
            "complete"
        };

        if let Some(sender) = stream {
            let helper_targets = helper_target_temp_ids(pending_helper.as_ref());
            let mut deferred_pending = 0usize;
            // Shared files must be measured together before either link is
            // removed. Keep every dependency graph (Nix, Trash) in one batch.
            if matches!(
                scope,
                Scope::Caches | Scope::Tmp | Scope::Clutter | Scope::Orphans
            ) {
                scope_out.actions.retain(|action| {
                    if action.estimate.shared_links == 0 {
                        return true;
                    }
                    if !helper_targets.contains(&action.id) && action.scope != Scope::System {
                        deferred_pending += 1;
                    }
                    combined.actions.push(action.clone());
                    if let Some(id) = scope_out.expected_roots.remove(action.id.as_str()) {
                        combined.expected_roots.insert(action.id.to_string(), id);
                    }
                    if let Some(exes) = scope_out.blocking_exe_names.remove(action.id.as_str()) {
                        combined
                            .blocking_exe_names
                            .insert(action.id.to_string(), exes);
                    }
                    false
                });
            }
            // Finish shared file cleanup before the package managers prune
            // their own stores. No later scope can contribute a hardlink.
            let send_now = scope != Scope::Tools
                && (!scope_out.actions.is_empty() || pending_helper.is_some());
            let pending_children = if scope == Scope::Tools || send_now {
                expected_batch_children(&scope_out.actions, &helper_targets) + deferred_pending
            } else {
                deferred_pending
            };
            if send_now {
                let batch = match seal(input, scope_out, pending_helper.take()) {
                    Ok(batch) => batch,
                    Err(err) => {
                        progress.scope_scan_done(scope, true, false, "error", &count_detail, 0);
                        return Err(err);
                    }
                };
                progress.scope_scan_done(
                    scope,
                    incomplete,
                    skipped,
                    scan_detail,
                    &count_detail,
                    pending_children,
                );
                sender.send(batch)?;
                continue;
            }
            progress.scope_scan_done(
                scope,
                incomplete,
                skipped,
                scan_detail,
                &count_detail,
                pending_children,
            );
            combined.extend(scope_out);
            continue;
        }

        progress.scope_scan_done(scope, incomplete, skipped, scan_detail, &count_detail, 0);
        combined.extend(scope_out);
    }
    seal(input, combined, pending_helper)
}

/// Action IDs that the helper will execute as one grouped child task.
fn helper_target_temp_ids(pending: Option<&PendingHelper>) -> BTreeSet<ActionId> {
    let Some(pending) = pending else {
        return BTreeSet::new();
    };
    let mut ids: BTreeSet<ActionId> = pending.link_action_ids.values().cloned().collect();
    if pending.base_policy.gc {
        ids.insert(ActionId("nix-gc".into()));
    }
    if pending.base_policy.optimise {
        ids.insert(ActionId("nix-optimise".into()));
    }
    ids
}

/// Number of child tasks `execute_batch` will emit for a batch of actions.
fn expected_batch_children(actions: &[Action], helper_targets: &BTreeSet<ActionId>) -> usize {
    let mut generic = 0usize;
    let mut has_system = false;
    let mut has_helper = false;
    for action in actions {
        if helper_targets.contains(&action.id) {
            has_helper = true;
        } else if action.scope == Scope::System {
            has_system = true;
        } else {
            generic += 1;
        }
    }
    generic + usize::from(has_system) + usize::from(has_helper)
}

fn seal(
    input: &PlanBuildInput<'_>,
    mut combined: DiscoveryOutput,
    pending_helper: Option<PendingHelper>,
) -> Result<BuiltPlan, PlanBuildError> {
    // Track original temp ID -> (root, relative, kind) so we can remap sidecar metadata
    // after `Plan::seal` sorts and assigns canonical `a1..an` action IDs.
    type SidecarKey = (Scope, PathBuf, PathBuf);
    type SidecarVal = (Option<FileIdentity>, Option<Vec<&'static str>>);
    let mut temp_meta: BTreeMap<SidecarKey, SidecarVal> = BTreeMap::new();
    for action in &combined.actions {
        let orig = action.id.as_str();
        let root_id = combined.expected_roots.get(orig).copied();
        let exes = combined.blocking_exe_names.get(orig).cloned();
        temp_meta.insert(
            (
                action.scope,
                action.target.root.clone(),
                action.target.relative.clone(),
            ),
            (root_id, exes),
        );
    }

    // Reproduce `Plan::seal`'s deterministic action ordering before moving the
    // actions so helper sidecar metadata can be remapped to canonical IDs.
    let mut canonical_by_temp: BTreeMap<ActionId, ActionId> = BTreeMap::new();
    if pending_helper.is_some() {
        let mut order: Vec<usize> = (0..combined.actions.len()).collect();
        order.sort_by(|&a, &b| {
            crate::plan::action_sort_key(&combined.actions[a])
                .cmp(&crate::plan::action_sort_key(&combined.actions[b]))
                .then_with(|| combined.actions[a].id.cmp(&combined.actions[b].id))
        });
        for (idx, action_idx) in order.into_iter().enumerate() {
            canonical_by_temp.insert(
                combined.actions[action_idx].id.clone(),
                ActionId(format!("a{}", idx + 1)),
            );
        }
    }

    let nix_policy = if input.scopes.contains(&Scope::Nix) {
        input.nix.as_ref().map(|nix| &nix.policy)
    } else {
        None
    };

    let policy = PolicySnapshot {
        config_fingerprint: input.config.fingerprint.clone(),
        config_version: input.config.config.version,
        dry_run: input.dry_run,
        permanent: input.permanent,
        allow_cloud: false,
        min_age_secs: input
            .scopes
            .contains(&Scope::Tmp)
            .then_some(input.tmp_min_age.as_secs()),
        max_depth: input
            .scopes
            .contains(&Scope::Clutter)
            .then_some(scopes::clutter::MAX_CLUTTER_DEPTH),
        keep_generations: nix_policy.map(|p| p.keep),
        keep_since_secs: nix_policy.map(|p| p.keep_since_secs),
    };

    accounting::reconcile_links(&mut combined.actions);
    let plan = Plan::seal(
        CommandKind::Clean,
        input.scopes.to_vec(),
        policy,
        combined.actions,
        combined.exclusions,
        combined.warnings,
        input.now,
    )
    .map_err(|e| PlanBuildError::Failed(e.message))?;

    let mut expected_roots = BTreeMap::new();
    let mut blocking_exe_names = BTreeMap::new();
    for action in &plan.actions {
        if let Some((root_id, exes)) = temp_meta.get(&(
            action.scope,
            action.target.root.clone(),
            action.target.relative.clone(),
        )) {
            if let Some(id) = root_id {
                expected_roots.insert(action.id.clone(), *id);
            }
            if let Some(names) = exes {
                blocking_exe_names.insert(action.id.clone(), names.clone());
            }
        }
    }

    let helper_meta = match pending_helper {
        Some(pending) => {
            let lookup = |temp: &str| -> Result<ActionId, PlanBuildError> {
                canonical_by_temp
                    .get(&ActionId(temp.to_string()))
                    .cloned()
                    .ok_or_else(|| {
                        PlanBuildError::Failed(format!(
                            "coffee: internal error: expected Nix action `{temp}` missing from sealed plan"
                        ))
                    })
            };
            let mut link_action_ids = BTreeMap::new();
            for (key, temp_id) in pending.link_action_ids {
                let canonical = canonical_by_temp.get(&temp_id).cloned().ok_or_else(|| {
                    PlanBuildError::Failed(
                        "coffee: internal error: helper link action missing from sealed plan"
                            .into(),
                    )
                })?;
                link_action_ids.insert(key, canonical);
            }
            let gc_action_id = if pending.base_policy.gc {
                Some(lookup("nix-gc")?)
            } else {
                None
            };
            let optimise_action_id = if pending.base_policy.optimise {
                Some(lookup("nix-optimise")?)
            } else {
                None
            };
            Some(HelperExecutionMeta {
                selectors: pending.selectors,
                base_policy: pending.base_policy,
                expected_identities: pending.expected_identities,
                keep_identities: pending.keep_identities,
                link_action_ids,
                gc_action_id,
                optimise_action_id,
            })
        }
        None => None,
    };

    Ok(BuiltPlan {
        plan,
        expected_roots,
        blocking_exe_names,
        discovery_incomplete: combined.incomplete,
        helper_meta,
    })
}
