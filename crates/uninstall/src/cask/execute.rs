use super::*;

/// Build the [`OwnerCommand`] contract for `brew uninstall --cask <token>` (NEVER `--zap`).
pub fn build_cask_uninstall_owner_command(
    brew_program: &Path,
    token: &str,
    declared_app_path: &Path,
    timeout: Duration,
) -> Result<OwnerCommand, String> {
    if !is_valid_cask_token(token) {
        return Err(format!(
            "coffee: invalid Homebrew cask token `{token}`; refusing owner command"
        ));
    }
    let args = vec![
        "uninstall".to_string(),
        "--cask".to_string(),
        token.to_string(),
    ];
    validate_brew_args(&args)?;
    Ok(OwnerCommand {
        program: brew_program.to_path_buf(),
        args,
        dry_run: Some(DryRunMode::Unsupported),
        roots: vec![declared_app_path.to_path_buf()],
        expected_effect: format!("uninstall Homebrew cask `{token}` without --zap"),
        timeout,
        parse: OutputParser::BrewCask,
        requires_root: false,
    })
}

/// Execute `brew uninstall --cask <token>` and probe Homebrew installed state afresh
/// before returning success.
pub fn execute_cask_uninstall(
    runner: &dyn CaskRunner,
    token: &str,
    timeout: Duration,
    probe_timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    if !is_valid_cask_token(token) {
        return Err(format!(
            "coffee: invalid Homebrew cask token `{token}`; refusing uninstall"
        ));
    }
    let args = vec![
        "uninstall".to_string(),
        "--cask".to_string(),
        token.to_string(),
    ];
    validate_brew_args(&args)?;

    let out = runner.run(&args, timeout, cancel)?;
    if out.not_found {
        return Err(
            "coffee: Homebrew `brew` binary is no longer available; app was left in place"
                .to_string(),
        );
    }
    if out.cancelled {
        return Err("cancelled".to_string());
    }
    if out.timed_out {
        return Err(format!(
            "coffee: `brew uninstall --cask {token}` timed out; app may still be installed"
        ));
    }
    if !out.succeeded() {
        let stderr = out.stderr_lossy();
        return Err(format!(
            "coffee: `brew uninstall --cask {token}` failed (exit {:?}): {}; app was left in place",
            out.exit_code,
            stderr.trim()
        ));
    }

    // Fresh probe: never trust exit code alone.
    match probe_installed_casks(runner, probe_timeout, cancel) {
        CaskInventory::Available(after) => {
            if after.iter().any(|c| c.token == token) {
                Err(format!(
                    "coffee: `brew uninstall --cask {token}` exited 0, but cask `{token}` is still listed by Homebrew; skipping data cleanup"
                ))
            } else {
                Ok(format!(
                    "brew uninstall --cask {token} completed and verified absent"
                ))
            }
        }
        CaskInventory::Unavailable => Err(format!(
            "coffee: could not re-verify Homebrew state after removing cask `{token}` (`brew` unavailable); skipping data cleanup"
        )),
        CaskInventory::ProbeFailed { reason } => Err(format!(
            "coffee: fresh Homebrew probe failed after removing cask `{token}` ({reason}); skipping data cleanup"
        )),
    }
}
