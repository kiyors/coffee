use super::*;

/// Top-level runtime check: refuse user scopes when running as root (`geteuid() == 0`).
pub fn check_not_root_for_user_scopes(euid: u32) -> Result<(), String> {
    if euid == 0 {
        return Err(
            "coffee: refusing to run user cleanup scopes as root (euid 0); run as your normal user account".into(),
        );
    }
    Ok(())
}

/// Top-level runtime check: supported platforms only (`macos`, `linux`).
pub fn check_supported_platform() -> Result<(), String> {
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        Ok(())
    } else {
        Err("coffee: native cleanup is supported only on macOS and Linux".into())
    }
}

/// Top-level runtime check: non-TTY mutation requires `--yes`.
pub fn check_confirmation_allowed(dry_run: bool, yes: bool, is_tty: bool) -> Result<(), String> {
    if !dry_run && !yes && !is_tty {
        return Err(
            "coffee: refusing to mutate without a TTY unless `--yes` is passed; run with `--dry-run` to preview or add `--yes`".into(),
        );
    }
    Ok(())
}

/// Determine whether interactive stdin/stderr are both terminals.
pub fn is_interactive_tty() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}
