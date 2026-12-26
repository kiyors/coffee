#[cfg(target_os = "macos")]
use super::macos;
use super::*;

/// Discover removable metadata entries on a validated external volume.
///
/// On macOS, validates `volume` with bounded `diskutil info -plist`, converts it
/// via `/usr/bin/plutil`, cross-checks `fstatfs` and parent `st_dev`, checks
/// process readability, and walks only allowed metadata without following symlinks.
/// On non-macOS platforms (including Linux), refuses explicitly.
pub fn discover(
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
    volume: &Path,
) -> Result<DiscoveryOutput, String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (input, snap, volume);
        Err(
            "coffee: `coffee clean external` is not supported on this platform yet (macOS only; Linux external-volume validation is deferred); no volume was touched"
                .into(),
        )
    }

    #[cfg(target_os = "macos")]
    {
        discover_macos(input, snap, volume)
    }
}

/// Revalidate a planned `Scope::External` action immediately before deletion.
///
/// Re-checks the action contract, pinned volume root identity, live `diskutil` +
/// `plutil` metadata, live `fstatfs` mount/device/external/writable flags,
/// current UID ownership, dataless state, no-follow traversal, and planned entry
/// identity. Fails closed on any drift or unknown probe.
pub fn revalidate(action: &Action) -> Result<(), String> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = action;
        Err(
            "coffee: `coffee clean external` is not supported on this platform yet (macOS only; Linux external-volume validation is deferred); refusing deletion"
                .into(),
        )
    }

    #[cfg(target_os = "macos")]
    {
        revalidate_macos(action)
    }
}

#[cfg(target_os = "macos")]
fn discover_macos(
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
    volume: &Path,
) -> Result<DiscoveryOutput, String> {
    // Fail closed if the current-user process snapshot has any unreadable PIDs.
    if !snap.unreadable_pids().is_empty() {
        return Err(format!(
            "coffee: process probe could not inspect {} current-user process(es); refusing external volume cleanup until active holders can be checked",
            snap.unreadable_pids().len()
        ));
    }

    let normalized_volume = validate_volume_path_syntax(volume)?;

    if let Some(hit) = input
        .denylist
        .check(&normalized_volume, DenyContext::default())
    {
        return Err(format!(
            "coffee: refusing external volume `{}`: {hit}",
            normalized_volume.display()
        ));
    }

    let (root_fd, root_stat) = macos::open_volume_root_verified(&normalized_volume)?;
    let case_sensitive = volume_case_sensitive(root_fd.as_fd());
    if let Some(hit) = input
        .config
        .whitelist
        .check(&normalized_volume, case_sensitive)
    {
        if matches!(
            hit.kind,
            WhitelistHitKind::Exact | WhitelistHitKind::DescendantOfProtected
        ) {
            let mut out = DiscoveryOutput::default();
            exclude(
                &mut out,
                Scope::External,
                normalized_volume,
                ExclusionReason::Whitelisted,
                hit.to_string(),
            );
            return Ok(out);
        }
    }
    let vol_info = macos::probe_and_validate_volume(&normalized_volume)?;
    macos::verify_mount_statfs(root_fd.as_fd(), &vol_info)?;

    let evidence = VolumeIdentityEvidence {
        mount_point: vol_info.mount_point.clone(),
        device_node: vol_info.device_node.clone(),
        device_identifier: vol_info.device_identifier.clone(),
        bus_protocol: vol_info.bus_protocol.clone(),
        volume_uuid: vol_info.volume_uuid.clone(),
        root_dev: root_stat.identity.dev,
        root_ino: root_stat.identity.ino,
        root_mode: root_stat.identity.mode,
    };

    let ctx = WalkContext {
        root_path: &vol_info.mount_point,
        root_stat: &root_stat,
        evidence: &evidence,
        expected_uid: input.expected_uid,
        config_fingerprint: &input.config.fingerprint,
        denylist: input.denylist,
        whitelist: &input.config.whitelist,
        processes: snap,
        max_depth: MAX_EXTERNAL_DEPTH,
        timeout: DEFAULT_EXTERNAL_TIMEOUT,
    };

    Ok(walk_volume_metadata(root_fd.as_fd(), &ctx))
}

#[cfg(target_os = "macos")]
fn revalidate_macos(action: &Action) -> Result<(), String> {
    use crate::safety::path::{current_uid, verify_identity};

    let evidence = validate_action_contract(action)?;
    let (root_fd, root_stat) = macos::open_volume_root_verified(&evidence.mount_point)?;

    if root_stat.identity.dev != evidence.root_dev
        || root_stat.identity.ino != evidence.root_ino
        || root_stat.identity.mode != evidence.root_mode
    {
        return Err(format!(
            "coffee: external volume `{}` changed identity since planning; skipping removal and rerun discovery",
            evidence.mount_point.display()
        ));
    }

    let live_info = macos::probe_and_validate_volume(&evidence.mount_point)?;
    if live_info.mount_point != evidence.mount_point
        || live_info.device_node != evidence.device_node
        || live_info.device_identifier != evidence.device_identifier
        || live_info.bus_protocol != evidence.bus_protocol
    {
        return Err(format!(
            "coffee: external volume `{}` device, protocol, or mount changed since planning (expected `{}`, found `{}`); refusing deletion",
            evidence.mount_point.display(),
            evidence.device_node,
            live_info.device_node
        ));
    }
    if live_info.volume_uuid != evidence.volume_uuid {
        return Err(format!(
            "coffee: external volume `{}` UUID changed since planning; refusing deletion",
            evidence.mount_point.display()
        ));
    }

    macos::verify_mount_statfs(root_fd.as_fd(), &live_info)?;

    // Build the home denylist at most once for both the target and any `.TemporaryItems` subtree.
    let denylist_opt = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| Denylist::for_home(Path::new(&h)));
    if let Some(ref denylist) = denylist_opt {
        let full = action.target.full_path();
        if let Some(hit) = denylist.check(&full, DenyContext::default()) {
            return Err(format!("coffee: refusing protected path: {hit}"));
        }
    }

    let uid = current_uid();
    let (parent_owned, leaf_c, display_path) = crate::safety::path::open_parent_and_leaf(
        root_fd.as_fd(),
        &evidence.mount_point,
        &action.target.relative,
    )
    .map_err(|err| err.message)?;
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());

    let leaf_stat =
        fstatat_nofollow(parent_fd, &leaf_c, &display_path).map_err(|err| err.message)?;

    if leaf_stat.identity.dev != root_stat.identity.dev {
        return Err(format!(
            "coffee: `{}` crosses a mount boundary; refusing deletion",
            display_path.display()
        ));
    }
    if leaf_stat.is_symlink() {
        return Err(format!(
            "coffee: `{}` became a symlink since planning; refusing deletion",
            display_path.display()
        ));
    }
    if leaf_stat.uid != uid {
        return Err(format!(
            "coffee: `{}` is owned by uid {} (expected {uid}); refusing deletion",
            display_path.display(),
            leaf_stat.uid
        ));
    }
    if is_dataless(&leaf_stat) {
        return Err(format!(
            "coffee: `{}` is a cloud dataless placeholder; refusing deletion",
            display_path.display()
        ));
    }

    let leaf_name = action
        .target
        .relative
        .file_name()
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| "coffee: external target has no leaf name; refusing deletion".to_string())?;
    if leaf_name == ".TemporaryItems" {
        if !leaf_stat.is_dir() && !leaf_stat.is_file() {
            return Err(format!(
                "coffee: `{}` is no longer a directory or regular file; refusing deletion",
                display_path.display()
            ));
        }
    } else if !leaf_stat.is_file() {
        return Err(format!(
            "coffee: `{}` is no longer a regular file; refusing deletion",
            display_path.display()
        ));
    }

    verify_identity(&action.target.identity, &leaf_stat, &display_path)
        .map_err(|err| err.message)?;

    if leaf_stat.is_dir() {
        let empty_wl = Whitelist::empty();
        let fallback_deny;
        let deny_ref = match denylist_opt.as_ref() {
            Some(d) => d,
            None => {
                fallback_deny = Denylist::for_home(Path::new("/nonexistent-coffee-home"));
                &fallback_deny
            }
        };
        let mut ledger = InodeLedger::new();
        let depth = action.target.relative.components().count();
        check_temporary_items_subtree(
            root_fd.as_fd(),
            &evidence.mount_point,
            &action.target.relative,
            &leaf_stat,
            root_stat.identity.dev,
            uid,
            depth,
            MAX_EXTERNAL_DEPTH,
            deny_ref,
            &empty_wl,
            None,
            &mut ledger,
        )
        .map_err(|(_, msg)| {
            format!(
                "coffee: `{}` failed subtree revalidation: {msg}",
                display_path.display()
            )
        })?;
    }

    Ok(())
}
