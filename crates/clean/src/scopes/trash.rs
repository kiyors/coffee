//! Empty only direct entries. A freedesktop restore record must survive a failed deletion.

use super::{exclude, read_dir_names_fd, DiscoveryOutput, SubtreeReject};
use crate::accounting::InodeLedger;
use crate::engine::PlanBuildInput;
use crate::plan::{
    Action, ActionId, ActionKind, ExclusionReason, FileIdentity, Guard, Proof, Scope, Sink,
    TargetKind, TargetRef, Warning,
};
use crate::safety::deny::DenyContext;
use crate::safety::path::{fstat_fd, fstatat_nofollow, open_root_no_follow, volume_case_sensitive};
use crate::safety::process::ProcessSnapshot;
use crate::safety::trash::{freedesktop_info_dir, resolve_user_trash_dir};
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Root {
    path: PathBuf,
    fd: OwnedFd,
    identity: FileIdentity,
    case: Option<bool>,
}

impl Root {
    fn open(path: PathBuf, uid: u32) -> Result<Self, RootOpenError> {
        let fd = open_root_no_follow(&path).map_err(|e| RootOpenError {
            permission_denied: e.is_permission_denied(),
            message: e.message,
        })?;
        let stat = fstat_fd(fd.as_fd(), &path).map_err(|e| RootOpenError {
            permission_denied: e.is_permission_denied(),
            message: e.message,
        })?;
        if stat.uid != uid || super::is_dataless(&stat) {
            return Err(RootOpenError {
                permission_denied: false,
                message: format!(
                    "coffee: cannot verify ownership and availability of Trash directory `{}`; inspect it manually",
                    path.display()
                ),
            });
        }
        Ok(Self {
            path,
            case: volume_case_sensitive(fd.as_fd()),
            fd,
            identity: stat.identity,
        })
    }

    fn candidate(
        &self,
        name: &CStr,
        index: usize,
        input: &PlanBuildInput<'_>,
        snap: &ProcessSnapshot,
        ledger: &mut InodeLedger,
        record: bool,
    ) -> Result<Action, SubtreeReject> {
        let relative = Path::new(OsStr::from_bytes(name.to_bytes()));
        let full = self.path.join(relative);
        let stat = fstatat_nofollow(self.fd.as_fd(), name, &full)
            .map_err(|e| SubtreeReject::Io(e.message))?;
        if (record && !stat.is_file())
            || !(stat.is_dir() || stat.is_file() || stat.is_symlink())
            || full.to_str().is_none()
        {
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::ProtectedPath,
                "unsupported Trash entry or restore record".into(),
            ));
        }
        if let Some(hit) = input.denylist.check(
            &full,
            DenyContext {
                allow_trash_contents: true,
                ..Default::default()
            },
        ) {
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::ProtectedPath,
                hit.to_string(),
            ));
        }
        if !snap.holders_for_path(&full).is_empty() {
            return Err(SubtreeReject::Exclusion(
                ExclusionReason::ActiveProcess,
                "Trash entry is in use".into(),
            ));
        }
        let audit = crate::scopes::check_target_subtree_at(
            Some(self.fd.as_fd()),
            &self.path,
            relative,
            &stat,
            self.identity.dev,
            input.expected_uid,
            &input.config.whitelist,
            self.case,
            None,
            ledger,
        )?;
        Ok(Action {
            id: ActionId(format!("trash-{index}")),
            scope: Scope::Trash,
            kind: ActionKind::Remove,
            target: TargetRef {
                root: self.path.clone(),
                relative: relative.to_owned(),
                identity: stat.identity,
                kind: TargetKind::TrashEntry,
            },
            display: full.display().to_string(),
            estimate: audit.estimate,
            proof: Proof::TrashEntry {
                contents: self.path.clone(),
            },
            guards: vec![
                Guard::OwnedByUser {
                    uid: input.expected_uid,
                },
                Guard::SameFilesystem {
                    dev: self.identity.dev,
                },
                Guard::NotDataless {
                    checked_entries: audit.checked_entries,
                },
                Guard::NotWhitelisted {
                    config_fingerprint: input.config.fingerprint.clone(),
                },
                Guard::NoProcessHolder {
                    snapshot_id: snap.snapshot_id().into(),
                },
            ],
            sink: Sink::DirectDelete,
            owner: None,
            dependencies: vec![],
            timeout: Duration::from_secs(300),
        })
    }
}

struct RootOpenError {
    permission_denied: bool,
    message: String,
}

pub(crate) struct PreparedTrash {
    files: Root,
    info: Option<Root>,
    names: Vec<CString>,
}

pub(crate) enum PreflightState {
    Empty,
    Ready(PreparedTrash),
    Protected { path: PathBuf, message: String },
}

/// Fast check for whether the user's Trash is readable and non-empty.
/// Returns `false` when missing, empty, or blocked by OS privacy (TCC).
pub(crate) fn has_entries(home: &Path, uid: u32) -> bool {
    has_entries_at(&resolve_user_trash_dir(home), uid)
}

pub(crate) fn has_entries_at(path: &Path, uid: u32) -> bool {
    matches!(preflight_state_at(path, uid), Ok(PreflightState::Ready(_)))
}

/// Open and list the Trash directory read-only/no-follow before probing processes.
///
/// Returns `Ok(None)` when Trash is missing or empty, so callers can skip an
/// expensive process snapshot on macOS when TCC refuses `~/.Trash` or nothing
/// needs holder checks.
pub(crate) fn preflight(input: &PlanBuildInput<'_>) -> Result<Option<PreparedTrash>, String> {
    match preflight_state(input)? {
        PreflightState::Ready(prepared) => Ok(Some(prepared)),
        PreflightState::Empty => Ok(None),
        PreflightState::Protected { message, .. } => Err(message),
    }
}

pub(crate) fn preflight_state(input: &PlanBuildInput<'_>) -> Result<PreflightState, String> {
    preflight_state_at(&resolve_user_trash_dir(input.home), input.expected_uid)
}

fn preflight_state_at(path: &Path, uid: u32) -> Result<PreflightState, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PreflightState::Empty),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Ok(PreflightState::Protected {
                path: path.to_path_buf(),
                message: super::permission_denied_error(
                    &format!("Trash directory `{}`", path.display()),
                    "clean Trash",
                ),
            });
        }
        Err(e) => {
            return Err(format!(
                "coffee: failed to inspect Trash directory `{}`: {e}",
                path.display()
            ));
        }
    }
    let files = match Root::open(path.to_path_buf(), uid) {
        Ok(root) => root,
        Err(err) if err.permission_denied => {
            return Ok(PreflightState::Protected {
                path: path.to_path_buf(),
                message: super::permission_denied_error(
                    &format!("Trash directory `{}`", path.display()),
                    "clean Trash",
                ),
            });
        }
        Err(err) => return Err(err.message),
    };
    let names = match read_dir_names_fd(files.fd.as_fd()) {
        Ok(names) => names,
        Err(msg)
            if msg.contains("Permission denied") || msg.contains("Operation not permitted") =>
        {
            return Ok(PreflightState::Protected {
                path: path.to_path_buf(),
                message: super::permission_denied_error(
                    &format!("Trash directory `{}`", path.display()),
                    "clean Trash",
                ),
            });
        }
        Err(msg) => return Err(msg),
    };
    if names.is_empty() {
        return Ok(PreflightState::Empty);
    }
    let info_path = freedesktop_info_dir(path);
    let info = info_path
        .map(|p| Root::open(p, uid))
        .transpose()
        .map_err(|e| e.message)?;
    if info
        .as_ref()
        .is_some_and(|i| i.identity.dev != files.identity.dev)
    {
        return Err("coffee: Trash contents and restore records are on different volumes; inspect Trash manually".into());
    }
    Ok(PreflightState::Ready(PreparedTrash { files, info, names }))
}

pub fn discover(
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
) -> Result<DiscoveryOutput, String> {
    match preflight_state(input)? {
        PreflightState::Ready(prepared) => Ok(discover_prepared(&prepared, input, snap)),
        PreflightState::Empty => Ok(DiscoveryOutput::default()),
        PreflightState::Protected { path, message } => {
            if input.scopes.len() > 1 {
                let mut out = DiscoveryOutput::default();
                out.warnings.push(Warning {
                    scope: Some(Scope::Trash),
                    code: "trash-protected".into(),
                    message: super::permission_denied_warning(
                        "Trash",
                        &format!("clean {}", path.display()),
                    ),
                });
                exclude(
                    &mut out,
                    Scope::Trash,
                    path.clone(),
                    ExclusionReason::ProtectedPath,
                    super::permission_denied_exclusion(&format!("clean {}", path.display())),
                );
                Ok(out)
            } else {
                Err(message)
            }
        }
    }
}

#[cfg(test)]
fn discover_at(
    path: &Path,
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
) -> Result<DiscoveryOutput, String> {
    match preflight_state_at(path, input.expected_uid)? {
        PreflightState::Ready(prepared) => Ok(discover_prepared(&prepared, input, snap)),
        PreflightState::Empty => Ok(DiscoveryOutput::default()),
        PreflightState::Protected { message, .. } => Err(message),
    }
}

pub(crate) fn discover_prepared(
    prepared: &PreparedTrash,
    input: &PlanBuildInput<'_>,
    snap: &ProcessSnapshot,
) -> DiscoveryOutput {
    let mut out = DiscoveryOutput::default();
    let files = &prepared.files;
    let info = prepared.info.as_ref();
    let mut ledger = InodeLedger::new();
    for name in &prepared.names {
        // Use a scratch ledger per entry so rejected/unpaired entries never pollute
        // hardlink deduplication for later accepted Trash items.
        let mut entry_ledger = InodeLedger::new();
        let pair = (|| {
            // Check sibling `.trashinfo` first on freedesktop Trash so unpaired
            // entries neither trigger a full subtree walk nor mark discovery incomplete.
            let info_action = if let Some(info) = info {
                let mut bytes = name.as_bytes().to_vec();
                bytes.extend_from_slice(b".trashinfo");
                let record_name = CString::new(bytes).expect("directory names contain no NUL");
                match crate::safety::path::fstatat_nofollow(
                    info.fd.as_fd(),
                    &record_name,
                    &info.path.join(OsStr::from_bytes(record_name.as_bytes())),
                ) {
                    Ok(_) => Some((
                        info.candidate(
                            &record_name,
                            out.actions.len() + 1,
                            input,
                            snap,
                            &mut entry_ledger,
                            true,
                        )?,
                        info.identity,
                    )),
                    Err(err) if err.kind == crate::safety::path::PathErrorKind::NotFound => {
                        return Err(SubtreeReject::Exclusion(
                            ExclusionReason::ProtectedPath,
                            "missing matching .trashinfo restore record".into(),
                        ));
                    }
                    Err(err) => return Err(SubtreeReject::Io(err.message)),
                }
            } else {
                None
            };

            let item = files.candidate(
                name,
                out.actions.len(),
                input,
                snap,
                &mut entry_ledger,
                false,
            )?;
            let mut actions = vec![(item, files.identity)];
            if let Some((mut record, root_id)) = info_action {
                record.dependencies.push(actions[0].0.id.clone());
                actions.push((record, root_id));
            }
            Ok(actions)
        })();
        match pair {
            Ok(actions) => {
                // Commit accepted entry into the shared ledger (re-check via `reconcile_links`).
                let _ = &mut ledger;
                for (action, root) in actions {
                    out.expected_roots.insert(action.id.0.clone(), root);
                    out.actions.push(action);
                }
            }
            Err(err) => {
                let (reason, detail) = match err {
                    SubtreeReject::Io(message) => {
                        out.incomplete = true;
                        (ExclusionReason::UnknownProbe, message)
                    }
                    SubtreeReject::Exclusion(reason, message) => (reason, message),
                };
                exclude(
                    &mut out,
                    Scope::Trash,
                    files.path.join(OsStr::from_bytes(name.as_bytes())),
                    reason,
                    detail,
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
