use super::*;

/// Strictly parse a JSON [`HelperRequest`] from raw stdin bytes.
pub fn parse_helper_request(input: &[u8]) -> Result<HelperRequest, String> {
    let req: HelperRequest = serde_json::from_slice(input)
        .map_err(|err| format!("coffee: invalid __nix-helper request JSON: {err}"))?;
    req.validate()?;
    Ok(req)
}

/// Handle a JSON stdin payload and return `(response, exit_code)`.
pub fn handle_helper_json(input: &[u8], env: &HelperEnv<'_>) -> (HelperResponse, i32) {
    let req = match parse_helper_request(input) {
        Ok(r) => r,
        Err(msg) => {
            let resp = HelperResponse::error(HelperMode::Plan, HelperStatus::Error, msg);
            let code = resp.status.exit_code();
            return (resp, code);
        }
    };
    let resp = handle_helper_request(&req, env);
    let code = resp.status.exit_code();
    (resp, code)
}

/// Core helper handler operating strictly on fixed roots in `env`.
/// Never reads coffee config or Mole config.
pub fn handle_helper_request(req: &HelperRequest, env: &HelperEnv<'_>) -> HelperResponse {
    if env.euid != 0 {
        return HelperResponse::error(
            req.mode,
            HelperStatus::Refused,
            format!(
                "coffee: __nix-helper must run as root (found euid {}); invoke via the verified sudo client",
                env.euid
            ),
        );
    }
    if let Err(msg) = req.validate() {
        return HelperResponse::error(req.mode, HelperStatus::Error, msg);
    }

    run_validated_request(req, env)
}

/// Preview readable fixed roots without elevating the checkout.
pub struct ReadOnlyNixPreview;
impl NixHelperClient for ReadOnlyNixPreview {
    fn plan(&self, req: &HelperRequest) -> Result<HelperResponse, String> {
        req.validate()?;
        if req.mode != HelperMode::Plan {
            return Err("coffee: a read-only Nix preview requires a plan request".into());
        }
        let env = HelperEnv::production(&SystemCommandRunner, DEFAULT_OWNER_TIMEOUT);
        Ok(run_validated_request(req, &env))
    }
    fn execute(&self, _: &HelperRequest) -> Result<HelperResponse, String> {
        Err("coffee: a read-only Nix preview cannot execute cleanup".into())
    }
}

fn run_validated_request(req: &HelperRequest, env: &HelperEnv<'_>) -> HelperResponse {
    // The helper never reads user config or user whitelists.
    let empty_whitelist = Whitelist::empty();
    let denylist = Denylist::for_home(Path::new("/root"));

    let mut acc = DiscoveryAccumulator::new(
        &req.policy,
        "helper-no-user-config",
        &empty_whitelist,
        &denylist,
        env.now,
    );

    if req.selectors.system {
        // Skip `per-user` here so `--system` does not implicitly scan `--all-users`.
        acc.scan_profiles_dir(&env.system_profiles, Some(0), true);
        if req.policy.gcroots {
            acc.scan_gcroots_dir(&env.system_gcroots, Some(0), None, true);
        }
    }

    if req.selectors.all_users {
        enumerate_per_user_profiles(&mut acc, &env.per_user_profiles_base);
    }

    acc.links
        .sort_by(|a, b| a.identity.sort_key().cmp(&b.identity.sort_key()));

    let candidates: Vec<NixLinkIdentity> =
        acc.links.iter().map(|item| item.identity.clone()).collect();
    let proposed_actions: Vec<Action> = acc.links.iter().map(|item| item.action.clone()).collect();

    if req.mode == HelperMode::Plan {
        let status = if acc.incomplete {
            HelperStatus::Partial
        } else {
            HelperStatus::Ok
        };
        return HelperResponse {
            schema_version: HELPER_PROTOCOL_VERSION,
            status,
            mode: HelperMode::Plan,
            candidates,
            proposed_actions,
            exclusions: acc.exclusions,
            warnings: acc.warnings,
            outcomes: Vec::new(),
            gc_planned: req.policy.gc,
            optimise_planned: req.policy.optimise,
            error: None,
        };
    }

    if env.euid != 0 {
        return HelperResponse::error(
            req.mode,
            HelperStatus::Refused,
            "coffee: execution requires the verified root helper",
        );
    }
    // Execute mode: fail closed on any drift from the sealed plan.
    if acc.incomplete {
        return HelperResponse {
            schema_version: HELPER_PROTOCOL_VERSION,
            status: HelperStatus::StalePlan,
            mode: HelperMode::Execute,
            candidates: Vec::new(),
            proposed_actions: Vec::new(),
            exclusions: acc.exclusions,
            warnings: acc.warnings,
            outcomes: Vec::new(),
            gc_planned: req.policy.gc,
            optimise_planned: req.policy.optimise,
            error: Some(
                "coffee: helper could not completely re-enumerate fixed Nix roots; refusing mutation"
                    .into(),
            ),
        };
    }

    if let Some(mismatch) =
        find_identity_mismatch(&req.expected_identities, &req.keep_identities, &candidates)
    {
        return HelperResponse {
            schema_version: HELPER_PROTOCOL_VERSION,
            status: HelperStatus::StalePlan,
            mode: HelperMode::Execute,
            candidates: Vec::new(),
            proposed_actions: Vec::new(),
            exclusions: acc.exclusions,
            warnings: acc.warnings,
            outcomes: Vec::new(),
            gc_planned: req.policy.gc,
            optimise_planned: req.policy.optimise,
            error: Some(format!("coffee: stale_plan: {mismatch}; deleted nothing")),
        };
    }

    let expected_keys: std::collections::BTreeSet<(&Path, &Path, NixLinkKind)> = req
        .expected_identities
        .iter()
        .map(|id| (id.root.as_path(), id.relative.as_path(), id.kind))
        .collect();
    let mut outcomes = Vec::with_capacity(req.expected_identities.len() + 2);
    let mut unlink_failed = false;

    for item in &acc.links {
        if crate::safety::proc_exec::received_signal().is_some() {
            return HelperResponse {
                schema_version: HELPER_PROTOCOL_VERSION,
                status: HelperStatus::Partial,
                mode: req.mode,
                candidates: Vec::new(),
                proposed_actions: Vec::new(),
                exclusions: acc.exclusions,
                warnings: acc.warnings,
                outcomes,
                gc_planned: req.policy.gc,
                optimise_planned: req.policy.optimise,
                error: Some(
                    "coffee: privileged cleanup interrupted. Review the remaining generations."
                        .into(),
                ),
            };
        }
        if !expected_keys.contains(&(
            item.identity.root.as_path(),
            item.identity.relative.as_path(),
            item.identity.kind,
        )) {
            // User-protected (keep_identities) candidates stay untouched.
            continue;
        }
        let outcome = execute_nix_unlink(
            &item.action,
            item.identity.owner_uid,
            &empty_whitelist,
            &denylist,
        );
        if !outcome.succeeded() {
            unlink_failed = true;
        }
        outcomes.push(HelperActionOutcome {
            root: item.identity.root.clone(),
            relative: item.identity.relative.clone(),
            kind: Some(item.identity.kind),
            owner_kind: None,
            display: item.action.display.clone(),
            outcome,
        });
    }

    let mut owner_failed = false;
    let mut gc_succeeded = true;

    if req.policy.gc {
        let (ok, outcome_item) = if unlink_failed {
            (
                false,
                HelperActionOutcome {
                    root: env.store_root.clone(),
                    relative: PathBuf::new(),
                    kind: None,
                    owner_kind: Some(HelperOwnerKind::Gc),
                    display: "nix store gc".into(),
                    outcome: Outcome::Skipped {
                        reason:
                            "skipped because one or more planned symlink unlinks did not succeed"
                                .into(),
                    },
                },
            )
        } else {
            run_helper_owner_action(
                HelperOwnerKind::Gc,
                "nix store gc",
                &env.store_root,
                build_gc_action(
                    ActionId("helper-nix-gc".into()),
                    &env.nix_program,
                    &env.store_root,
                    req.policy.max_gc_bytes.as_deref(),
                    env.owner_timeout,
                    Vec::new(),
                    true,
                ),
                env.runner,
                env.cancel,
            )
        };
        gc_succeeded = ok;
        if !ok {
            owner_failed = true;
        }
        outcomes.push(outcome_item);
    }

    if req.policy.optimise {
        let blocked_by_gc = req.policy.gc && !gc_succeeded;
        let blocked_by_unlink = !req.policy.gc && unlink_failed;
        let (ok, outcome_item) = if blocked_by_gc || blocked_by_unlink {
            let reason = if blocked_by_gc {
                "dependency `nix store gc` did not succeed"
            } else {
                "skipped because one or more planned symlink unlinks did not succeed"
            };
            (
                false,
                HelperActionOutcome {
                    root: env.store_root.clone(),
                    relative: PathBuf::new(),
                    kind: None,
                    owner_kind: Some(HelperOwnerKind::Optimise),
                    display: "nix-store --optimise".into(),
                    outcome: Outcome::Skipped {
                        reason: reason.into(),
                    },
                },
            )
        } else {
            run_helper_owner_action(
                HelperOwnerKind::Optimise,
                "nix-store --optimise",
                &env.store_root,
                build_optimise_action(
                    ActionId("helper-nix-optimise".into()),
                    &env.nix_store_program,
                    &env.store_root,
                    env.owner_timeout,
                    Vec::new(),
                    true,
                ),
                env.runner,
                env.cancel,
            )
        };
        if !ok {
            owner_failed = true;
        }
        outcomes.push(outcome_item);
    }

    let status = if unlink_failed || owner_failed {
        HelperStatus::Partial
    } else {
        HelperStatus::Ok
    };

    HelperResponse {
        schema_version: HELPER_PROTOCOL_VERSION,
        status,
        mode: HelperMode::Execute,
        candidates: Vec::new(),
        proposed_actions: Vec::new(),
        exclusions: acc.exclusions,
        warnings: acc.warnings,
        outcomes,
        gc_planned: req.policy.gc,
        optimise_planned: req.policy.optimise,
        error: None,
    }
}

fn run_helper_owner_action(
    owner_kind: HelperOwnerKind,
    fallback_display: &str,
    store_root: &Path,
    built: Result<Action, String>,
    runner: &dyn OwnerCommandRunner,
    cancel: Option<&AtomicBool>,
) -> (bool, HelperActionOutcome) {
    match built {
        Ok(action) => {
            let display = action.display.clone();
            let outcome = execute_nix_owner_command(&action, runner, cancel);
            let ok = outcome.succeeded();
            (
                ok,
                HelperActionOutcome {
                    root: store_root.to_path_buf(),
                    relative: PathBuf::new(),
                    kind: None,
                    owner_kind: Some(owner_kind),
                    display,
                    outcome,
                },
            )
        }
        Err(err) => (
            false,
            HelperActionOutcome {
                root: store_root.to_path_buf(),
                relative: PathBuf::new(),
                kind: None,
                owner_kind: Some(owner_kind),
                display: fallback_display.into(),
                outcome: Outcome::Failed {
                    error: err,
                    partial: false,
                },
            },
        ),
    }
}

/// Enumerate direct user directories under `/nix/var/nix/profiles/per-user`
/// without following symlinks and without scanning arbitrary home directories.
fn enumerate_per_user_profiles(acc: &mut DiscoveryAccumulator<'_>, base: &Path) {
    let base_fd = match open_root_no_follow(base) {
        Ok(fd) => fd,
        Err(err) => {
            if err.kind == crate::safety::path::PathErrorKind::NotFound {
                return;
            }
            acc.incomplete = true;
            acc.exclusions.push(Exclusion {
                scope: crate::plan::Scope::Nix,
                path: base.to_path_buf(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(err.message),
            });
            return;
        }
    };
    let entries = match read_dir_entries_fd(base_fd.as_fd(), base) {
        Ok(e) => e,
        Err(err) => {
            acc.incomplete = true;
            acc.exclusions.push(Exclusion {
                scope: crate::plan::Scope::Nix,
                path: base.to_path_buf(),
                reason: ExclusionReason::UnknownProbe,
                detail: Some(err.message),
            });
            return;
        }
    };

    for entry in entries {
        let user_os = OsStr::from_bytes(entry.as_bytes());
        let user_dir = base.join(user_os);
        let sub_fd = match open_child_dir_no_follow(base_fd.as_fd(), base, &entry) {
            Ok(fd) => fd,
            Err(err) => {
                // Non-directory or symlink inside per-user is skipped, never followed.
                acc.exclusions.push(Exclusion {
                    scope: crate::plan::Scope::Nix,
                    path: user_dir,
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };
        // Derive ownership from each profile symlink itself rather than the
        // containing directory: the per-user directory can be root-managed while
        // its profile links are owned by the user (or vice versa). Generation
        // links must match the profile symlink's owner.
        let root_stat = match crate::safety::path::fstat_fd(sub_fd.as_fd(), &user_dir) {
            Ok(st) => st,
            Err(err) => {
                acc.exclusions.push(Exclusion {
                    scope: crate::plan::Scope::Nix,
                    path: user_dir,
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };
        acc.scan_profiles_dir_fd(sub_fd.as_fd(), &user_dir, &root_stat, None, false);
    }
}

fn find_identity_mismatch(
    expected: &[NixLinkIdentity],
    keep: &[NixLinkIdentity],
    observed: &[NixLinkIdentity],
) -> Option<String> {
    let mut exp_sorted: Vec<&NixLinkIdentity> = expected.iter().chain(keep.iter()).collect();
    exp_sorted.sort_by_key(|id| id.sort_key());
    let mut obs_sorted: Vec<&NixLinkIdentity> = observed.iter().collect();
    obs_sorted.sort_by_key(|id| id.sort_key());

    if exp_sorted.len() != obs_sorted.len() {
        return Some(format!(
            "candidate count changed since planning (expected {}, found {})",
            exp_sorted.len(),
            obs_sorted.len()
        ));
    }
    for (exp, obs) in exp_sorted.iter().zip(obs_sorted.iter()) {
        if !exp.matches_sealed(obs) {
            return Some(format!(
                "candidate `{}` identity changed since planning",
                exp.root.join(&exp.relative).display()
            ));
        }
    }
    None
}
