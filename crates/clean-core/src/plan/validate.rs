use super::*;

pub fn action_sort_key(action: &Action) -> (u8, &Path, &Path, u8, &str) {
    (
        action.scope.order_rank(),
        action.target.root.as_path(),
        action.target.relative.as_path(),
        action.kind.order_rank(),
        action.display.as_str(),
    )
}

fn is_forbidden_program(name: &str) -> bool {
    ["nh", "mo", "nix-collect-garbage", "sudo"]
        .iter()
        .any(|p| name.eq_ignore_ascii_case(p))
}

pub(super) fn validate_owner_command(
    owner: &OwnerCommand,
    action_id: &ActionId,
) -> Result<(), PlanError> {
    if owner.roots.is_empty() {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` has an owner command with no declared roots; declare the mutated roots before executing"
        )));
    }
    for root in &owner.roots {
        if root.as_os_str().is_empty() || !root.is_absolute() {
            return Err(PlanError::new(format!(
                "coffee: action `{action_id}` declares invalid owner root `{}`; roots must be absolute paths",
                root.display()
            )));
        }
    }

    let Some(program_name) = owner.program.file_name().and_then(|n| n.to_str()) else {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` invokes an owner command with a missing or non-UTF-8 program name"
        )));
    };

    if program_name.eq_ignore_ascii_case("sudo") {
        // Only allow the exact `sudo -- <coffee> __nix-helper` invocation shape.
        let is_nix_helper = owner.requires_root
            && matches!(
                owner.args.as_slice(),
                [dash, _bin, sub] if dash == "--" && sub == "__nix-helper"
            );
        if !is_nix_helper {
            return Err(PlanError::new(format!(
                "coffee: action `{action_id}` invokes `sudo` outside the verified `__nix-helper` boundary; remove the command and rerun discovery"
            )));
        }
    } else if is_forbidden_program(program_name) {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` invokes forbidden program `{program_name}`; use native coffee planning instead"
        )));
    }

    if owner.args.iter().any(|arg| arg == "--zap") {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` passes `--zap`, which can delete user documents; remove `--zap` and rerun discovery"
        )));
    }

    // Only the fixed, non-privileged maintenance contracts are allowed.
    let managed =
        owner.program.is_absolute() && !owner.requires_root && owner.parse == OutputParser::None;
    if program_name.eq_ignore_ascii_case("brew")
        && owner.args.iter().any(|arg| arg == "cleanup")
        && !(managed && owner.args == ["cleanup", "--prune=30"] && owner.roots.len() == 3)
    {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` invokes `brew cleanup`, without the fixed 30-day policy or declared roots"
        )));
    }
    if program_name.eq_ignore_ascii_case("nb") && owner.args.iter().any(|arg| arg == "cleanup") {
        return Err(PlanError::new(format!(
            "coffee: action `{action_id}` invokes `nb cleanup`, which is deferred in v1; remove it from the plan"
        )));
    }
    if program_name.eq_ignore_ascii_case("uv")
        && !(managed
            && owner.roots.len() == 1
            && owner.args
                == [
                    "cache",
                    "prune",
                    "--cache-dir",
                    owner.roots[0].to_str().unwrap_or_default(),
                ])
    {
        return Err(PlanError::new(format!("coffee: action `{action_id}` must use uv cache prune with the declared cache directory")));
    }
    if program_name.eq_ignore_ascii_case("pnpm") {
        let mut saw_store = false;
        let is_store_prune = owner.args.iter().any(|arg| {
            if !saw_store && arg == "store" {
                saw_store = true;
                false
            } else {
                saw_store && arg == "prune"
            }
        });
        if is_store_prune
            && !(managed
                && owner.roots.len() == 1
                && owner.args
                    == [
                        "store",
                        "prune",
                        "--store-dir",
                        owner.roots[0].to_str().unwrap_or_default(),
                    ])
        {
            return Err(PlanError::new(format!(
                "coffee: action `{action_id}` invokes `pnpm store prune` without an explicit store directory"
            )));
        }
    }

    Ok(())
}
