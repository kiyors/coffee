use super::*;

/// Discover user-owned Nix generation links, GC roots, and owner actions without mutating.
pub fn discover_nix(ctx: &NixDiscoveryContext<'_>) -> Result<NixDiscoveryResult, String> {
    ctx.policy.validate()?;

    let mut acc = DiscoveryAccumulator::new(
        &ctx.policy,
        &ctx.config_fingerprint,
        ctx.whitelist,
        ctx.denylist,
        ctx.now,
    );

    match &ctx.target {
        NixTarget::Profile(path) => {
            acc.scan_single_profile(path, ctx.current_uid);
        }
        NixTarget::Default { system, all_users } => {
            if let Some(ref xdg_dir) = ctx.roots.user_xdg_profiles {
                acc.scan_profiles_dir(xdg_dir, Some(ctx.current_uid), false);
            }
            if let Some(ref per_user_dir) = ctx.roots.user_per_user_profiles {
                acc.scan_profiles_dir(per_user_dir, Some(ctx.current_uid), false);
            }
            if ctx.policy.gcroots {
                let mut visited_dirs = BTreeSet::new();
                for gcroot_dir in &ctx.roots.user_gcroots {
                    acc.scan_gcroots_dir_with_visited(
                        gcroot_dir,
                        Some(ctx.current_uid),
                        ctx.current_user.as_deref(),
                        false,
                        &mut visited_dirs,
                    );
                }
            }
            if *system || *all_users {
                acc.warn(
                    "nix-helper-required",
                    "root-owned --system/--all-users roots must be planned and executed via the verified `__nix-helper` client",
                );
            }
        }
    }

    let mut actions = Vec::with_capacity(acc.links.len() + 2);
    let mut identities = Vec::with_capacity(acc.links.len());
    let mut unlink_ids = Vec::with_capacity(acc.links.len());

    // Sort deterministically by (root, relative, kind).
    acc.links
        .sort_by(|a, b| a.identity.sort_key().cmp(&b.identity.sort_key()));
    for item in acc.links {
        unlink_ids.push(item.action.id.clone());
        identities.push(item.identity);
        actions.push(item.action);
    }

    let gc_id = if ctx.policy.gc {
        let id = ActionId("nix-gc".into());
        let gc_action = build_gc_action(
            id.clone(),
            &ctx.nix_program,
            &ctx.roots.store_root,
            ctx.policy.max_gc_bytes.as_deref(),
            ctx.owner_timeout,
            unlink_ids.clone(),
            false,
        )?;
        actions.push(gc_action);
        Some(id)
    } else {
        None
    };

    if ctx.policy.optimise {
        let deps = match gc_id {
            Some(ref id) => vec![id.clone()],
            None => unlink_ids,
        };
        let opt_action = build_optimise_action(
            ActionId("nix-optimise".into()),
            &ctx.nix_store_program,
            &ctx.roots.store_root,
            ctx.owner_timeout,
            deps,
            false,
        )?;
        actions.push(opt_action);
    }

    Ok(NixDiscoveryResult {
        actions,
        exclusions: acc.exclusions,
        warnings: acc.warnings,
        identities,
        incomplete: acc.incomplete,
    })
}

/// Seal a [`NixDiscoveryResult`] into an immutable [`Plan`].
pub fn build_nix_plan(
    result: NixDiscoveryResult,
    policy: &NixPolicy,
    config_fingerprint: &str,
    dry_run: bool,
    created_at: SystemTime,
) -> Result<Plan, PlanError> {
    let snapshot = PolicySnapshot {
        config_fingerprint: config_fingerprint.to_string(),
        config_version: crate::config::CONFIG_VERSION,
        dry_run,
        permanent: false,
        allow_cloud: false,
        min_age_secs: None,
        max_depth: None,
        keep_generations: Some(policy.keep),
        keep_since_secs: Some(policy.keep_since_secs),
    };
    Plan::seal(
        CommandKind::Clean,
        vec![Scope::Nix],
        snapshot,
        result.actions,
        result.exclusions,
        result.warnings,
        created_at,
    )
}
