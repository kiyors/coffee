use super::execute::HelperBatchResult;
use super::*;
use crate::privilege::HelperOwnerKind;

pub(super) fn helper_target_ids(meta: &HelperExecutionMeta) -> Vec<ActionId> {
    let mut ids: Vec<ActionId> = meta.link_action_ids.values().cloned().collect();
    if let Some(id) = &meta.gc_action_id {
        ids.push(id.clone());
    }
    if let Some(id) = &meta.optimise_action_id {
        ids.push(id.clone());
    }
    ids
}

pub(super) fn execute_helper_batch(
    built: &BuiltPlan,
    meta: &HelperExecutionMeta,
    opts: &ExecuteOptions<'_>,
    existing_outcomes: &BTreeMap<ActionId, Outcome>,
) -> Result<HelperBatchResult, (CleanExitCode, String)> {
    let client = opts.helper_client.ok_or_else(|| {
        (
            CleanExitCode::Refused,
            "coffee: this plan requires the verified `__nix-helper` via sudo to execute `--system`/`--all-users` Nix actions; rerun from an environment where sudo is available".into(),
        )
    })?;

    let helper_link_ids: BTreeSet<ActionId> = meta.link_action_ids.values().cloned().collect();
    let native_link_failed = built.plan.actions.iter().any(|action| {
        matches!(action.sink, Sink::NixUnlink)
            && !helper_link_ids.contains(&action.id)
            && !existing_outcomes
                .get(&action.id)
                .is_some_and(Outcome::succeeded)
    });

    let mut policy = meta.base_policy.clone();
    if native_link_failed {
        policy.gc = false;
        policy.optimise = false;
    }
    let narrowed_gc = policy.gc;
    let narrowed_optimise = policy.optimise;

    let request = HelperRequest::execute(policy, meta.selectors, meta.expected_identities.clone())
        .with_keep_identities(meta.keep_identities.clone());

    let resp = client.execute(&request).map_err(|msg| {
        if let Some(sig) = SignalGuard::received() {
            (sig, msg)
        } else {
            (CleanExitCode::Refused, msg)
        }
    })?;

    if matches!(resp.status, HelperStatus::Error | HelperStatus::Refused) {
        let code = if resp.status == HelperStatus::Refused {
            CleanExitCode::Refused
        } else {
            CleanExitCode::UsageOrConfig
        };
        let fallback = if resp.status == HelperStatus::Refused {
            "coffee: `__nix-helper` refused the execute request; nothing further was changed"
        } else {
            "coffee: `__nix-helper` reported an error for the execute request"
        };
        return Err((code, resp.error.unwrap_or_else(|| fallback.into())));
    }

    if resp.mode != HelperMode::Execute {
        return Err((
            CleanExitCode::UsageOrConfig,
            "coffee: `__nix-helper` returned an unexpected response mode for an execute request; no plan outcomes recorded".into(),
        ));
    }

    if resp.status == HelperStatus::StalePlan {
        let msg = resp.error.unwrap_or_else(|| {
            "coffee: stale_plan: fixed Nix roots changed since planning; deleted nothing".into()
        });
        let mut outcomes = BTreeMap::new();
        for id in helper_target_ids(meta) {
            outcomes.insert(
                id,
                Outcome::Failed {
                    error: msg.clone(),
                    partial: false,
                },
            );
        }
        return Ok(HelperBatchResult {
            outcomes,
            status: HelperStatus::Partial,
        });
    }

    let mut mapped: BTreeMap<ActionId, Outcome> = BTreeMap::new();
    for item in &resp.outcomes {
        match item.kind {
            Some(kind) => {
                let key = (item.root.clone(), item.relative.clone(), kind);
                let id = match meta.link_action_ids.get(&key) {
                    Some(id) => id.clone(),
                    None => {
                        let protected = meta.keep_identities.iter().any(|keep| {
                            keep.root == item.root
                                && keep.relative == item.relative
                                && keep.kind == kind
                        });
                        if protected {
                            return Err((
                                CleanExitCode::Refused,
                                format!(
                                    "coffee: `__nix-helper` reported mutating protected identity `{}`; stopping",
                                    item.root.join(&item.relative).display()
                                ),
                            ));
                        }
                        return Err((
                            CleanExitCode::Refused,
                            format!(
                                "coffee: `__nix-helper` reported unexpected link outcome for `{}`; stopping",
                                item.root.join(&item.relative).display()
                            ),
                        ));
                    }
                };
                if mapped.insert(id.clone(), item.outcome.clone()).is_some() {
                    mapped.insert(
                        id,
                        Outcome::Failed {
                            error: format!(
                                "coffee: `__nix-helper` returned duplicate outcome for `{}`",
                                item.display
                            ),
                            partial: false,
                        },
                    );
                }
            }
            None => {
                let target_id = match item.owner_kind {
                    Some(HelperOwnerKind::Optimise) => meta.optimise_action_id.clone(),
                    Some(HelperOwnerKind::Gc) => meta.gc_action_id.clone(),
                    None if item.display.contains("optimise") => meta.optimise_action_id.clone(),
                    None => meta.gc_action_id.clone(),
                };
                let Some(id) = target_id else {
                    return Err((
                        CleanExitCode::Refused,
                        format!(
                            "coffee: `__nix-helper` reported unexpected owner outcome `{}`; stopping",
                            item.display
                        ),
                    ));
                };
                if mapped.insert(id.clone(), item.outcome.clone()).is_some() {
                    mapped.insert(
                        id,
                        Outcome::Failed {
                            error: format!(
                                "coffee: `__nix-helper` returned duplicate outcome for `{}`",
                                item.display
                            ),
                            partial: false,
                        },
                    );
                }
            }
        }
    }

    // Fill in any helper-backed actions that the response did not mention.
    let mut outcomes = BTreeMap::new();
    let mut skipped_by_native = false;
    for id in helper_target_ids(meta) {
        if let Some(outcome) = mapped.remove(&id) {
            outcomes.insert(id, outcome);
            continue;
        }
        let action = built.plan.actions.iter().find(|action| action.id == id);
        if Some(&id) == meta.gc_action_id.as_ref() && !narrowed_gc {
            skipped_by_native = true;
            outcomes.insert(
                id,
                Outcome::Skipped {
                    reason:
                        "dependency on a planned Nix symlink unlink did not succeed; GC skipped"
                            .into(),
                },
            );
        } else if Some(&id) == meta.optimise_action_id.as_ref() && !narrowed_optimise {
            skipped_by_native = true;
            outcomes.insert(
                id,
                Outcome::Skipped {
                    reason:
                        "dependency on planned Nix symlink pruning/GC did not succeed; optimise skipped"
                            .into(),
                },
            );
        } else {
            let label = action
                .map(|a| a.display.clone())
                .unwrap_or_else(|| id.0.clone());
            outcomes.insert(
                id,
                Outcome::Failed {
                    error: format!(
                        "coffee: `__nix-helper` omitted an outcome for planned action `{label}`; treating as failed"
                    ),
                    partial: false,
                },
            );
        }
    }

    let status = if skipped_by_native || resp.status == HelperStatus::Partial {
        HelperStatus::Partial
    } else {
        resp.status
    };

    Ok(HelperBatchResult { outcomes, status })
}
