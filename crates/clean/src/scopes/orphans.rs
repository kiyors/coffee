//! A bundle-shaped filename alone cannot distinguish a GUI app from a CLI,
//! a shared framework, or an app managed outside the normal Applications roots.

use super::{exclude, read_dir_names_fd, DiscoveryOutput, SubtreeReject};
use crate::accounting::InodeLedger;
use crate::apps::family::derive_family_id;
use crate::apps::inventory::{AppInventory, AppInventoryProvider, SystemAppInventory};
use crate::engine::PlanBuildInput;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, Guard, Proof, Scope, Sink, TargetKind,
    TargetRef, Warning,
};
use crate::safety::deny::DenyContext;
use crate::safety::path::{fstat_fd, fstatat_nofollow, open_root_no_follow, volume_case_sensitive};
use crate::safety::process::ProcessSnapshot;
use std::os::fd::AsFd;
use std::path::Path;
use std::time::Duration;

const CONTAINERS: &[(&str, &str)] = &[
    ("Application Support", ""),
    ("Caches", ""),
    ("Preferences", ".plist"),
    ("Containers", ""),
    ("Saved Application State", ".savedState"),
    ("HTTPStorages", ""),
    ("WebKit", ""),
];

// Only reviewed owners may become actions. Unknown bundle IDs, including GUI
// clients with independent CLI state, are useful exclusions in verbose reports.
fn owner(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "com.colliderli.iina" => Some(("IINA", "iina")),
        "org.videolan.vlc" => Some(("VLC", "vlc")),
        "com.sindresorhus.Kap" => Some(("Kap", "kap")),
        "com.knollsoft.Rectangle" => Some(("Rectangle", "rectangle")),
        _ => None,
    }
}

fn absence(
    system_root: &Path,
    home: &Path,
    id: &str,
    inv: &AppInventory,
    snap: &ProcessSnapshot,
) -> Result<(), &'static str> {
    let (name, tool) = owner(id).ok_or("owner-unknown: no verified GUI-only ownership rule")?;
    if inv.incomplete
        || inv.apps.iter().any(|a| a.bundle_id.is_none())
        || !snap.unreadable_pids().is_empty()
    {
        return Err("owner-unknown: incomplete application or process inventory");
    }
    let family = derive_family_id(Some(id), name);
    if inv.apps.iter().any(|app| {
        app.family_id == family
            || app.stem.eq_ignore_ascii_case(name)
            || app.owned_bundle_ids().iter().any(|other| {
                derive_family_id(Some(other), "") == family
                    || other.split('.').any(|part| part.eq_ignore_ascii_case(name))
            })
    }) {
        return Err("shared-owner: installed app or extension in the same family");
    }
    if snap.processes().iter().any(|proc| {
        proc.args.iter().any(|arg| arg.eq_ignore_ascii_case(id))
            || proc
                .exe
                .as_ref()
                .and_then(|p| p.file_name())
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
    }) {
        return Err("owner is running");
    }
    let present = |p: &Path| !matches!(p.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound);
    for root in inv.scanned_roots.iter().cloned().chain([
        home.join("Applications/Home Manager Apps"),
        home.join(".nix-profile/Applications"),
        system_root.join("Applications/Nix Apps"),
    ]) {
        if present(&root.join(format!("{name}.app"))) {
            return Err("app or managed app link is present");
        }
    }
    for bin in [
        home.join(".nix-profile/bin"),
        home.join(".local/bin"),
        system_root.join("run/current-system/sw/bin"),
        system_root.join("opt/homebrew/bin"),
        system_root.join("usr/local/bin"),
    ] {
        if present(&bin.join(tool)) {
            return Err("CLI owner or shim is present");
        }
    }
    Ok(())
}

fn inventory(home: &Path) -> AppInventory {
    SystemAppInventory::default_for_home(home)
        .with_measure_sizes(false)
        .scan()
}

pub fn discover(
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
) -> Result<DiscoveryOutput, String> {
    if !cfg!(target_os = "macos") {
        return Err(
            "coffee: orphan detection requires macOS application inventory; no data was moved"
                .into(),
        );
    }
    discover_with(Path::new("/"), input, snap, &inventory(input.home))
}

fn discover_with(
    system_root: &Path,
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
    inv: &AppInventory,
) -> Result<DiscoveryOutput, String> {
    let mut out = DiscoveryOutput::default();
    if inv.incomplete
        || inv.apps.iter().any(|a| a.bundle_id.is_none())
        || !snap.unreadable_pids().is_empty()
    {
        out.incomplete = true;
        out.warnings.push(Warning {
            scope: Some(Scope::Orphans),
            code: "owner-unknown".into(),
            message: "Incomplete app or process inventory. All potential orphans were kept.".into(),
        });
        return Ok(out);
    }
    let mut ledger = InodeLedger::new();
    for &(dir, suffix) in CONTAINERS {
        let root = input.home.join("Library").join(dir);
        if matches!(root.symlink_metadata(), Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            continue;
        }
        let fd = match open_root_no_follow(&root) {
            Ok(fd) => fd,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Orphans,
                    root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };
        let root_stat = match fstat_fd(fd.as_fd(), &root) {
            Ok(st) => st,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Orphans,
                    root,
                    ExclusionReason::UnknownProbe,
                    err.message,
                );
                continue;
            }
        };
        let case = volume_case_sensitive(fd.as_fd());
        let names = match read_dir_names_fd(fd.as_fd()) {
            Ok(n) => n,
            Err(err) => {
                out.incomplete = true;
                exclude(
                    &mut out,
                    Scope::Orphans,
                    root,
                    ExclusionReason::UnknownProbe,
                    err,
                );
                continue;
            }
        };
        for leaf in names {
            let Ok(name) = leaf.to_str() else { continue };
            let Some(id) = name.strip_suffix(suffix) else {
                continue;
            };
            if id.split('.').count() < 3
                || !id.split('.').all(|s| {
                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                continue;
            }
            let path = root.join(name);
            if let Err(reason) = absence(system_root, input.home, id, inv, snap) {
                exclude(
                    &mut out,
                    Scope::Orphans,
                    path,
                    ExclusionReason::ProtectedPath,
                    reason,
                );
                continue;
            }
            if let Some(hit) = input.denylist.check(&path, DenyContext::default()) {
                exclude(
                    &mut out,
                    Scope::Orphans,
                    path,
                    ExclusionReason::ProtectedPath,
                    hit.to_string(),
                );
                continue;
            }
            if !snap.holders_for_path(&path).is_empty() {
                exclude(
                    &mut out,
                    Scope::Orphans,
                    path,
                    ExclusionReason::ActiveProcess,
                    "data in use",
                );
                continue;
            }
            let st = match fstatat_nofollow(fd.as_fd(), &leaf, &path) {
                Ok(s) => s,
                Err(err) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Orphans,
                        path,
                        ExclusionReason::UnknownProbe,
                        err.message,
                    );
                    continue;
                }
            };
            if (dir == "Preferences" && !st.is_file()) || (dir != "Preferences" && !st.is_dir()) {
                continue;
            }
            let audit = match crate::scopes::check_target_subtree_at(
                Some(fd.as_fd()),
                &root,
                Path::new(name),
                &st,
                root_stat.identity.dev,
                input.expected_uid,
                &input.config.whitelist,
                case,
                None,
                &mut ledger,
            ) {
                Ok(v) => v,
                Err(SubtreeReject::Exclusion(reason, msg)) => {
                    exclude(&mut out, Scope::Orphans, path, reason, msg);
                    continue;
                }
                Err(SubtreeReject::Io(msg)) => {
                    out.incomplete = true;
                    exclude(
                        &mut out,
                        Scope::Orphans,
                        path,
                        ExclusionReason::UnknownProbe,
                        msg,
                    );
                    continue;
                }
            };
            let key = format!("orphan-{}", out.actions.len());
            out.expected_roots.insert(key.clone(), root_stat.identity);
            out.actions.push(Action {
                id: ActionId(key),
                scope: Scope::Orphans,
                kind: if input.permanent {
                    ActionKind::Remove
                } else {
                    ActionKind::MoveToTrash
                },
                target: TargetRef {
                    root: root.clone(),
                    relative: name.into(),
                    identity: st.identity,
                    kind: if st.is_dir() {
                        TargetKind::Directory
                    } else {
                        TargetKind::RegularFile
                    },
                },
                display: path.display().to_string(),
                estimate: audit.estimate,
                proof: Proof::OwnerAbsent {
                    bundle_id: id.into(),
                    inventory_snapshot_id: inv.snapshot_id.clone(),
                    checked_sources: vec![
                        "applications".into(),
                        "managed links".into(),
                        "CLI".into(),
                        "processes".into(),
                    ],
                },
                guards: vec![
                    Guard::NoProcessHolder {
                        snapshot_id: snap.snapshot_id().into(),
                    },
                    Guard::NotWhitelisted {
                        config_fingerprint: input.config.fingerprint.clone(),
                    },
                    Guard::OwnedByUser {
                        uid: input.expected_uid,
                    },
                    Guard::SameFilesystem {
                        dev: st.identity.dev,
                    },
                ],
                sink: if input.permanent {
                    Sink::DirectDelete
                } else {
                    Sink::Trash
                },
                owner: None,
                dependencies: vec![],
                timeout: Duration::from_secs(120),
            });
        }
    }
    Ok(out)
}

pub fn revalidate(action: &Action, home: &Path, snap: &ProcessSnapshot) -> Result<(), String> {
    let mut cache = None;
    revalidate_with_inventory(action, home, snap, &mut cache)
}

/// Like [`revalidate`], reusing a cached [`AppInventory`] across orphan actions in one run.
pub fn revalidate_with_inventory(
    action: &Action,
    home: &Path,
    snap: &ProcessSnapshot,
    cache: &mut Option<AppInventory>,
) -> Result<(), String> {
    let Proof::OwnerAbsent { bundle_id, .. } = &action.proof else {
        return Err("missing owner proof".into());
    };
    let inv = cache.get_or_insert_with(|| inventory(home));
    absence(Path::new("/"), home, bundle_id, inv, snap).map_err(String::from)
}

#[cfg(test)]
mod tests;
