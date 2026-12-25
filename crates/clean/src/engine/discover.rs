use super::nix_discovery::discover_nix_scope;
use super::*;

/// Shared discovery and sealing path used by BOTH dry-run and real runs.
pub fn discover_and_seal_plan(
    input: &PlanBuildInput<'_>,
    probe: &mut dyn ProcessProbe,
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
        match probe.snapshot(false) {
            Ok(snap) if !snap.unreadable_pids().is_empty() => {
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
                if !snap.restricted_system_pids().is_empty() {
                    let pids = snap.restricted_system_pids();
                    let sample = pids
                        .iter()
                        .take(5)
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let suffix = if pids.len() > 5 { ", ..." } else { "" };
                    combined.warnings.push(Warning {
                        scope: None,
                        code: "process-probe-system-restricted".into(),
                        message: format!(
                            "Skipped protected descriptors in {} Apple system agent(s) (pid {sample}{suffix}); cwd, mappings, arguments, and readable descriptors were still checked.",
                            pids.len()
                        ),
                    });
                }
                Some(snap)
            }
            Err(err) => {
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
        None
    };

    for &scope in input.scopes {
        if scope == Scope::Trash && only_trash_needs_processes && prepared_trash.is_none() {
            continue;
        }
        if scope != Scope::Nix && process_snapshot.is_none() {
            continue;
        }
        let scope_out = match scope {
            Scope::External => {
                let snap = process_snapshot.as_ref().expect("checked above");
                let volume = input.external_path.ok_or_else(|| {
                    PlanBuildError::Failed("coffee: external requires --path <VOLUME>".into())
                })?;
                scopes::external::discover(input, snap, volume).map_err(PlanBuildError::Refused)?
            }
            Scope::Trash => {
                let snap = process_snapshot.as_ref().expect("checked above");
                if let Some(ref prepared) = prepared_trash {
                    scopes::trash::discover_prepared(prepared, input, snap)
                } else {
                    scopes::trash::discover(input, snap).map_err(PlanBuildError::Refused)?
                }
            }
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
                let nix_input = input.nix.as_ref().ok_or_else(|| {
                    PlanBuildError::Failed(
                        "coffee: internal error: `nix` scope selected without Nix options; rerun `coffee clean nix ...`".into(),
                    )
                })?;
                let (mut out, pending) = discover_nix_scope(input, nix_input)?;
                for action in &mut out.actions {
                    scopes::nix::preview_gc(action, &crate::nix::runner::SystemCommandRunner)
                        .map_err(PlanBuildError::OwnerPreview)?;
                }
                if pending.is_some() {
                    pending_helper = pending;
                }
                out
            }
            Scope::Orphans => {
                let snap = process_snapshot.as_ref().expect("checked above");
                scopes::orphans::discover(input, snap).map_err(PlanBuildError::Refused)?
            }
            Scope::Purge | Scope::Uninstall => {
                return Err(PlanBuildError::Failed(
                    "coffee: use the separate purge or uninstall command".into(),
                ))
            }
        };
        combined.extend(scope_out);
    }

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
