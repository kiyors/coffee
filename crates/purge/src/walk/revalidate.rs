use super::candidates::evaluate_candidate;
use super::*;

/// Recheck only the approved artifact. A new manifest, Git index entry or nested
/// repository must be able to veto the action even after interactive confirmation.
pub(crate) fn revalidate_candidate(
    action: &Action,
    root: &EffectiveRoot,
    ctx: &DiscoveryContext<'_>,
) -> Result<(), String> {
    let rel = &action.target.relative;
    let name = rel
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("invalid artifact name")?;
    let name = if rel.parent().and_then(Path::file_name) == Some(OsStr::new(".build"))
        && crate::proof::SWIFT_OUTPUTS.contains(&name)
    {
        ".build"
    } else {
        name
    };
    let entry = registry::lookup_target(name)
        .filter(|e| ctx.enabled_targets.contains(e.name))
        .ok_or("unrecognized purge target")?;
    let mut result = DiscoveryResult::default();
    let mut next_id = 1;
    evaluate_candidate(
        root,
        entry,
        rel,
        &action.target.full_path(),
        rel.components().count(),
        current_uid(),
        clean::safety::path::path_case_sensitive(&root.physical),
        &Denylist::for_home(ctx.home),
        ctx,
        &mut next_id,
        &mut result,
    );
    let fresh = result.actions.pop().ok_or_else(|| {
        result
            .exclusions
            .pop()
            .and_then(|e| e.detail)
            .unwrap_or_else(|| "artifact no longer eligible".into())
    })?;
    let original = action
        .guards
        .iter()
        .find_map(|g| match g {
            Guard::SharedInodes { original, .. } => Some(*original),
            _ => None,
        })
        .unwrap_or(action.estimate);
    // An earlier successful removal can reduce the link count.
    let mut measured = fresh.estimate;
    if measured.shared_links < original.shared_links {
        measured.shared_links = original.shared_links;
    }
    if fresh.target != action.target || fresh.proof != action.proof || measured != original {
        return Err("artifact or ownership evidence changed since planning".into());
    }
    Ok(())
}
