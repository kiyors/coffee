use super::*;

/// Ask the current store before any links are pruned. The count can grow
/// after pruning, so it cannot be a byte estimate or a list of authorized paths.
pub fn preview_gc(action: &mut Action, runner: &dyn OwnerCommandRunner) -> Result<(), String> {
    let Some(owner) = action.owner.as_mut() else {
        return Ok(());
    };
    if owner.parse != OutputParser::NixStoreGc {
        return Ok(());
    }
    if owner.args.iter().any(|s| s == "--max") {
        owner
            .expected_effect
            .push_str(". Nix cannot preview GC with --max.");
        return Ok(());
    }
    let spec = CommandSpec {
        program: owner.program.clone(),
        args: vec!["store".into(), "gc".into(), "--dry-run".into()],
        env: reduced_nix_env(None),
        timeout: owner.timeout.min(Duration::from_secs(60)),
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
    };
    let result = runner.run(&spec, None)?;
    if !result.succeeded() || result.stdout_truncated || result.stderr_truncated {
        return Err(
            "coffee: Nix GC preview failed. Check nix store gc --dry-run or use --no-gc.".into(),
        );
    }
    // Determinate Nix writes its summary alongside progress on stderr.
    let mut count = None;
    for stream in [&result.stdout, &result.stderr] {
        for line in String::from_utf8_lossy(stream).lines().map(str::trim) {
            let Some(number) = line
                .strip_suffix(" store paths would be deleted")
                .or_else(|| line.strip_suffix(" store path would be deleted"))
            else {
                continue;
            };
            if let Ok(n) = number.parse::<u64>() {
                if count.replace(n).is_some_and(|previous| previous != n) {
                    return Err("coffee: conflicting Nix GC counts. Inspect nix store gc --dry-run or use --no-gc.".into());
                }
            }
        }
    }
    let count = count.ok_or(
        "coffee: unrecognized Nix GC preview. Inspect nix store gc --dry-run or use --no-gc.",
    )?;
    owner.expected_effect.push_str(&format!(
        ". Currently {count} unreachable paths before pruning links."
    ));
    Ok(())
}

/// Execute a single planned Nix owner command (`nix store gc` or `nix-store --optimise`)
/// through an injectable [`OwnerCommandRunner`]. Never falls back to direct deletion.
pub fn execute_nix_owner_command(
    action: &Action,
    runner: &dyn OwnerCommandRunner,
    cancel: Option<&AtomicBool>,
) -> Outcome {
    if action.scope != Scope::Nix {
        return Outcome::Failed {
            error: "coffee: refused a non-Nix command in the Nix runner. Rebuild the cleanup plan."
                .into(),
            partial: false,
        };
    }
    let Some(ref owner) = action.owner else {
        return Outcome::Failed {
            error: format!(
                "coffee: owner action `{}` is missing its OwnerCommand contract",
                action.id
            ),
            partial: false,
        };
    };

    if let Err(err) = assert_no_forbidden_nix_command(&owner.program, &owner.args) {
        return Outcome::Failed {
            error: err,
            partial: false,
        };
    }

    let spec = CommandSpec {
        program: owner.program.clone(),
        args: owner.args.clone(),
        env: reduced_nix_env(None),
        timeout: owner.timeout,
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
    };

    let output = match runner.run(&spec, cancel) {
        Ok(out) => out,
        Err(err) => {
            return Outcome::Failed {
                error: err,
                partial: false,
            };
        }
    };

    if output.cancelled {
        return Outcome::Cancelled { partial: false };
    }
    if output.timed_out {
        return Outcome::TimedOut { partial: false };
    }
    if !output.succeeded() {
        let stderr = output.stderr_lossy();
        let detail = if stderr.trim().is_empty() {
            format!(
                "owner command `{}` exited with code {:?}, signal {:?}",
                action.display, output.exit_code, output.signal
            )
        } else {
            format!(
                "owner command `{}` failed (code {:?}): {}",
                action.display,
                output.exit_code,
                stderr.trim()
            )
        };
        return Outcome::Failed {
            error: detail,
            partial: false,
        };
    }

    if output.stdout_truncated || output.stderr_truncated {
        return Outcome::Failed {
            error: format!(
                "coffee: `{}` output exceeded capture limit; summary may be incomplete",
                action.display
            ),
            partial: false,
        };
    }

    match owner.parse {
        OutputParser::NixStoreGc => match parse_nix_store_gc_output(&output.stdout, &output.stderr)
        {
            Ok(reported_bytes) => Outcome::OwnerCompleted {
                reported_bytes,
                detail: format!(
                    "{} completed in {:.2}s",
                    action.display,
                    output.elapsed.as_secs_f64()
                ),
            },
            Err(err) => Outcome::Failed {
                error: err,
                partial: false,
            },
        },
        _ => Outcome::OwnerCompleted {
            reported_bytes: None,
            detail: format!(
                "{} completed in {:.2}s",
                action.display,
                output.elapsed.as_secs_f64()
            ),
        },
    }
}

/// Execute a sealed Nix [`Plan`] in deterministic dependency order, honoring
/// dependency failures and never expanding the plan.
pub fn execute_nix_plan(
    plan: &Plan,
    expected_uid: u32,
    whitelist: &Whitelist,
    denylist: &Denylist,
    runner: &dyn OwnerCommandRunner,
    cancel: Option<&AtomicBool>,
) -> BTreeMap<ActionId, Outcome> {
    let mut outcomes = BTreeMap::new();
    let order = match plan.execution_order() {
        Ok(o) => o,
        Err(err) => {
            for action in &plan.actions {
                outcomes.insert(
                    action.id.clone(),
                    Outcome::Failed {
                        error: err.message.clone(),
                        partial: false,
                    },
                );
            }
            return outcomes;
        }
    };

    for idx in order {
        let action = &plan.actions[idx];
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            outcomes.insert(action.id.clone(), Outcome::Cancelled { partial: false });
            continue;
        }
        if let Some(reason) = plan.blocked_by_dependency(action, &outcomes) {
            outcomes.insert(action.id.clone(), Outcome::Skipped { reason });
            continue;
        }

        let outcome = match action.sink {
            Sink::NixUnlink => execute_nix_unlink(action, expected_uid, whitelist, denylist),
            Sink::OwnerCommand { .. } => execute_nix_owner_command(action, runner, cancel),
            Sink::ReportOnly => Outcome::Skipped {
                reason: "report-only action".into(),
            },
            Sink::DirectDelete | Sink::Trash => Outcome::Failed {
                error: "coffee: unexpected non-Nix sink in Nix execution plan".into(),
                partial: false,
            },
        };
        outcomes.insert(action.id.clone(), outcome);
    }

    outcomes
}
