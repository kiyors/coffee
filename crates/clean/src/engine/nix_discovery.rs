use super::*;

pub(super) fn discover_nix_scope(
    input: &PlanBuildInput<'_>,
    nix_input: &NixPlanInput<'_>,
) -> Result<(DiscoveryOutput, Option<PendingHelper>), PlanBuildError> {
    let ctx = NixDiscoveryContext {
        target: nix_input.target.clone(),
        policy: nix_input.policy.clone(),
        roots: nix_input.roots.clone(),
        current_uid: input.expected_uid,
        current_user: nix_input.current_user.clone(),
        config_fingerprint: input.config.fingerprint.clone(),
        whitelist: &input.config.whitelist,
        denylist: input.denylist,
        now: input.now,
        nix_program: nix_input.nix_program.clone(),
        nix_store_program: nix_input.nix_store_program.clone(),
        owner_timeout: nix_input.owner_timeout,
    };
    let mut native = discover_nix(&ctx).map_err(PlanBuildError::Failed)?;
    if nix_input.user_fallback {
        native.incomplete = true;
        native.warnings.push(Warning {
            scope: Some(Scope::Nix), code: "user-only".into(),
            message: "User-owned build. Only user links and store GC are available. Run nix run .#coffee -- clean for system cleanup without installing.".into(),
        });
    }

    if !nix_input.target.needs_helper() {
        return Ok((
            DiscoveryOutput {
                actions: native.actions,
                exclusions: native.exclusions,
                warnings: native.warnings,
                incomplete: native.incomplete,
                ..DiscoveryOutput::default()
            },
            None,
        ));
    }

    let selectors = match &nix_input.target {
        NixTarget::Default { system, all_users } => HelperSelectors {
            system: *system,
            all_users: *all_users,
        },
        NixTarget::Profile(_) => {
            return Err(PlanBuildError::Failed(
                "coffee: internal error: `--profile` cannot request the privileged helper".into(),
            ));
        }
    };
    let client = nix_input.helper_client.ok_or_else(|| {
        PlanBuildError::Refused(
            "coffee: `--system`/`--all-users` requires the verified `__nix-helper` via sudo; install coffee root-owned (for example via a system Nix profile) and rerun".into(),
        )
    })?;

    let request = HelperRequest::plan(ctx.policy.clone(), selectors);
    let resp = client.plan(&request).map_err(PlanBuildError::Refused)?;

    if resp.mode != HelperMode::Plan {
        return Err(PlanBuildError::Failed(
            "coffee: `__nix-helper` returned an unexpected response mode for a plan request; declaring discovery incomplete".into(),
        ));
    }
    match resp.status {
        HelperStatus::Ok | HelperStatus::Partial => {}
        HelperStatus::Refused => {
            return Err(PlanBuildError::Refused(resp.error.unwrap_or_else(|| {
                "coffee: `__nix-helper` refused the read-only Nix plan request".into()
            })));
        }
        HelperStatus::Error => {
            return Err(PlanBuildError::Failed(resp.error.unwrap_or_else(|| {
                "coffee: `__nix-helper` reported an error while planning".into()
            })));
        }
        HelperStatus::StalePlan => {
            return Err(PlanBuildError::Failed(resp.error.unwrap_or_else(|| {
                "coffee: `__nix-helper` returned stale_plan during read-only planning; rerun discovery"
                    .into()
            })));
        }
    }
    if resp.proposed_actions.len() != resp.candidates.len() {
        return Err(PlanBuildError::Failed(
            "coffee: `__nix-helper` returned mismatched candidate and action counts; refusing to plan"
                .into(),
        ));
    }

    let mut helper_owned_keys: BTreeSet<(PathBuf, PathBuf, NixLinkKind)> = BTreeSet::new();
    for cand in &resp.candidates {
        if !helper_owned_keys.insert((cand.root.clone(), cand.relative.clone(), cand.kind)) {
            return Err(PlanBuildError::Failed(
                "coffee: `__nix-helper` returned duplicate candidate identities; refusing to plan"
                    .into(),
            ));
        }
    }

    let mut helper_actions: Vec<Action> = Vec::new();
    let mut expected_identities: Vec<NixLinkIdentity> = Vec::new();
    let mut keep_identities: Vec<NixLinkIdentity> = Vec::new();
    let mut link_action_ids: BTreeMap<(PathBuf, PathBuf, NixLinkKind), ActionId> = BTreeMap::new();
    let mut filtered_exclusions: Vec<Exclusion> = Vec::new();

    for (idx, (candidate, mut action)) in resp
        .candidates
        .iter()
        .cloned()
        .zip(resp.proposed_actions.iter().cloned())
        .enumerate()
    {
        let kind_matches = match candidate.kind {
            NixLinkKind::Generation => {
                matches!(action.target.kind, TargetKind::NixGeneration { .. })
            }
            NixLinkKind::GcRoot => matches!(action.target.kind, TargetKind::NixGcRoot { .. }),
        };
        if action.scope != Scope::Nix
            || action.kind != ActionKind::Unlink
            || !matches!(action.sink, Sink::NixUnlink)
            || action.target.root != candidate.root
            || action.target.relative != candidate.relative
            || action.target.identity != candidate.identity
            || !kind_matches
            || !action.dependencies.is_empty()
        {
            return Err(PlanBuildError::Failed(format!(
                "coffee: `__nix-helper` proposed an invalid action for `{}`; refusing to plan",
                candidate.root.join(&candidate.relative).display()
            )));
        }
        action.id = ActionId(format!("nix-helper-{idx}"));

        let full = candidate.root.join(&candidate.relative);
        let case_sensitive = path::path_case_sensitive(&candidate.root);
        let protection = input
            .config
            .whitelist
            .check(&full, case_sensitive)
            .or_else(|| {
                if candidate.kind != NixLinkKind::GcRoot {
                    return None;
                }
                let dest =
                    crate::nix::resolve_symlink_target(full.parent()?, &candidate.link_target);
                input.config.whitelist.check(&dest, None)
            });
        if let Some(hit) = protection {
            keep_identities.push(candidate.clone());
            filtered_exclusions.push(Exclusion {
                scope: Scope::Nix,
                path: full,
                reason: ExclusionReason::Whitelisted,
                detail: Some(hit.to_string()),
            });
            continue;
        }
        if let Some(hit) = input.denylist.check_link_entry(&full) {
            keep_identities.push(candidate.clone());
            filtered_exclusions.push(Exclusion {
                scope: Scope::Nix,
                path: full,
                reason: ExclusionReason::SystemPath,
                detail: Some(hit.to_string()),
            });
            continue;
        }

        let id = action.id.clone();
        link_action_ids.insert(
            (
                candidate.root.clone(),
                candidate.relative.clone(),
                candidate.kind,
            ),
            id,
        );
        expected_identities.push(candidate);
        helper_actions.push(action);
    }

    expected_identities.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    keep_identities.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));

    let mut actions = Vec::new();
    for action in native.actions {
        match action.kind {
            ActionKind::OwnerCommand => continue,
            ActionKind::Unlink => {
                if let Some(kind) = nix_link_kind_of_action(&action) {
                    let key = (
                        action.target.root.clone(),
                        action.target.relative.clone(),
                        kind,
                    );
                    if helper_owned_keys.contains(&key) {
                        continue;
                    }
                }
                actions.push(action);
            }
            _ => actions.push(action),
        }
    }
    actions.extend(helper_actions);

    let all_link_ids: Vec<ActionId> = actions
        .iter()
        .filter(|action| matches!(action.sink, Sink::NixUnlink))
        .map(|action| action.id.clone())
        .collect();

    if ctx.policy.gc {
        let action = build_gc_action(
            ActionId("nix-gc".into()),
            &nix_input.nix_program,
            &ctx.roots.store_root,
            ctx.policy.max_gc_bytes.as_deref(),
            nix_input.owner_timeout,
            all_link_ids.clone(),
            true,
        )
        .map_err(PlanBuildError::Failed)?;
        actions.push(action);
    }
    if ctx.policy.optimise {
        let deps = if ctx.policy.gc {
            vec![ActionId("nix-gc".into())]
        } else {
            all_link_ids
        };
        let action = build_optimise_action(
            ActionId("nix-optimise".into()),
            &nix_input.nix_store_program,
            &ctx.roots.store_root,
            nix_input.owner_timeout,
            deps,
            true,
        )
        .map_err(PlanBuildError::Failed)?;
        actions.push(action);
    }

    // Do not report a daemon-owned root as both selected and skipped.
    let mut exclusions = native.exclusions;
    let selected: BTreeSet<_> = helper_owned_keys
        .iter()
        .map(|(root, rel, _)| root.join(rel))
        .collect();
    exclusions.retain(|e| !selected.contains(&e.path));
    exclusions.extend(resp.exclusions);
    exclusions.extend(filtered_exclusions);

    let mut warnings: Vec<Warning> = native
        .warnings
        .into_iter()
        .filter(|warning| warning.code != "nix-helper-required")
        .collect();
    warnings.extend(resp.warnings);
    if input.dry_run {
        warnings.push(Warning {
            scope: Some(Scope::Nix), code: "system-preview".into(),
            message: "Read-only system preview. Applying system changes requires sudo and a root-owned build (nix run .#coffee -- clean). Use --user-only to skip elevation.".into(),
        });
    }

    let incomplete = native.incomplete || resp.status == HelperStatus::Partial;

    Ok((
        DiscoveryOutput {
            actions,
            exclusions,
            warnings,
            incomplete,
            ..DiscoveryOutput::default()
        },
        Some(PendingHelper {
            selectors,
            base_policy: ctx.policy.clone(),
            expected_identities,
            keep_identities,
            link_action_ids,
        }),
    ))
}
