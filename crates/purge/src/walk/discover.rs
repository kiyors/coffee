use super::candidates::evaluate_candidate;
use super::*;
use clean::plan::Outcome;

/// Inputs required to run purge discovery across resolved roots.
pub struct DiscoveryContext<'a> {
    pub home: &'a Path,
    pub whitelist: &'a Whitelist,
    pub config_fingerprint: &'a str,
    pub min_age: Duration,
    pub max_depth: usize,
    pub include_empty: bool,
    pub allow_cloud: bool,
    pub enabled_targets: &'a BTreeSet<&'static str>,
    pub now: SystemTime,
    pub action_timeout: Duration,
    pub audit_timeout: Duration,
    pub git_timeout: Duration,
    pub process_probe: &'a dyn ProcessProbe,
    pub git_runner: &'a dyn GitRunner,
    pub launchd: &'a LaunchAgentSnapshot,
    pub cancel: Option<&'a AtomicBool>,
}

/// Output produced by [`discover_purge_candidates`].
#[derive(Debug, Clone, Default)]
pub struct DiscoveryResult {
    pub actions: Vec<Action>,
    pub exclusions: Vec<Exclusion>,
    pub warnings: Vec<Warning>,
    pub had_unreadable: bool,
    pub cancelled: bool,
}

/// Walk each effective root deterministically and collect proven purge actions plus exclusions.
pub fn discover_purge_candidates(
    roots: &[EffectiveRoot],
    ctx: &DiscoveryContext<'_>,
) -> DiscoveryResult {
    discover_purge_candidates_with_progress(
        roots,
        ctx,
        &mut clean::engine::ProgressSink::disabled(),
    )
}

/// Scope parent row shared with `clean`'s scope task numbering.
const PURGE_TASK_ID: u64 = 100 + Scope::Purge.order_rank() as u64;

/// Root scan rows sit below the scope parent and clear the action range.
const ROOT_TASK_BASE: u64 = 200;

/// Walk each effective root while reporting live progress under one scope row.
pub fn discover_purge_candidates_with_progress(
    roots: &[EffectiveRoot],
    ctx: &DiscoveryContext<'_>,
    progress: &mut clean::engine::ProgressSink,
) -> DiscoveryResult {
    let deny = Denylist::for_home(ctx.home);
    let uid = current_uid();
    let mut result = DiscoveryResult::default();
    let mut next_id = 1usize;
    // Share visited `(dev, ino)` across all roots so overlapping roots (`~/dev` + `~/dev/app`)
    // never emit duplicate actions for the same candidate.
    let mut seen_dirs = BTreeSet::new();

    let parent_id = PURGE_TASK_ID;
    let parent_label = Scope::Purge.display_label();
    progress.task_queued_in(None, parent_id, parent_label, 0);
    progress.task_started_in(None, parent_id, parent_label, 0, 0);
    for (idx, root) in roots.iter().enumerate() {
        let label = ui::text::sanitize_os_str(root.physical.as_os_str());
        progress.task_queued_in(Some(parent_id), ROOT_TASK_BASE + idx as u64, &label, 0);
    }

    for (idx, root) in roots.iter().enumerate() {
        let task_id = ROOT_TASK_BASE + idx as u64;
        if result.cancelled
            || ctx.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
            || clean::engine::SignalGuard::received().is_some()
        {
            result.cancelled = true;
            progress.task_skipped(task_id, Some("cancelled"));
            continue;
        }
        let label = ui::text::sanitize_os_str(root.physical.as_os_str());
        progress.task_started_in(Some(parent_id), task_id, &label, 0, 0);
        let before_count = result.actions.len();

        let root_fd = match open_root_no_follow(&root.physical) {
            Ok(fd) => fd,
            Err(err) => {
                result.had_unreadable = true;
                progress.task_done_with_detail(task_id, true, Some("unreadable"));
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: root.physical.clone(),
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };
        let root_stat = match fstat_fd(root_fd.as_fd(), &root.physical) {
            Ok(st) => st,
            Err(err) => {
                result.had_unreadable = true;
                progress.task_done_with_detail(task_id, true, Some("unreadable"));
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: root.physical.clone(),
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };
        let case_sensitive = volume_case_sensitive(root_fd.as_fd());
        if !seen_dirs.insert((root_stat.identity.dev, root_stat.identity.ino)) {
            progress.task_skipped(task_id, Some("duplicate"));
            continue;
        }

        walk_root_dir(
            root,
            root_fd.as_fd(),
            Path::new(""),
            0,
            root_stat.identity.dev,
            uid,
            case_sensitive,
            &deny,
            ctx,
            &mut seen_dirs,
            &mut next_id,
            &mut result,
        );
        let found_total = result.actions.len();
        progress.task_detail(parent_id, Some(&found_detail(found_total)));
        if result.cancelled {
            progress.task_skipped(task_id, Some("cancelled"));
            continue;
        }
        let found = found_total.saturating_sub(before_count);
        progress.task_done_with_detail(task_id, false, Some(&found_detail(found)));
    }

    let detail = found_detail(result.actions.len());
    progress.task_detail(parent_id, Some(&detail));
    if result.cancelled {
        progress.task_finished(parent_id, &Outcome::Cancelled { partial: false });
    } else if result.had_unreadable {
        progress.task_done_with_detail(parent_id, true, Some(&detail));
    } else {
        progress.task_done_with_detail(parent_id, false, Some(&detail));
    }

    result
}

fn found_detail(found: usize) -> String {
    if found == 0 {
        "none found".to_string()
    } else {
        format!("{found} found")
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_root_dir(
    root: &EffectiveRoot,
    dir_fd: BorrowedFd<'_>,
    rel_dir: &Path,
    depth: usize,
    root_dev: u64,
    uid: u32,
    case_sensitive: Option<bool>,
    deny: &Denylist,
    ctx: &DiscoveryContext<'_>,
    seen_dirs: &mut BTreeSet<(u64, u64)>,
    next_id: &mut usize,
    result: &mut DiscoveryResult,
) {
    if ctx.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        result.cancelled = true;
        return;
    }

    let current_abs = if rel_dir.as_os_str().is_empty() {
        root.physical.clone()
    } else {
        root.physical.join(rel_dir)
    };

    let names = match read_dir_entries_fd(dir_fd, &current_abs) {
        Ok(list) => list,
        Err(err) => {
            result.had_unreadable = true;
            result.exclusions.push(Exclusion {
                scope: Scope::Purge,
                path: current_abs,
                reason: ExclusionReason::UnknownProbe,
                detail: Some(format!("{err:?}")),
            });
            return;
        }
    };

    let child_depth = depth + 1;
    for name in names {
        if clean::engine::SignalGuard::received().is_some()
            || ctx.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        {
            result.cancelled = true;
            return;
        }

        let name_os = OsStr::from_bytes(name.as_bytes());
        let name_str = name_os.to_str();
        let child_rel = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(name_os)
        } else {
            rel_dir.join(name_os)
        };
        let child_abs = root.physical.join(&child_rel);

        // Skip VCS directories outright.
        if name_str.is_some_and(|s| SKIP_VCS_DIRS.contains(&s)) {
            continue;
        }

        let stat = match fstatat_nofollow(dir_fd, &name, &child_abs) {
            Ok(st) => st,
            Err(err) => {
                result.had_unreadable = true;
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: child_abs,
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };

        // Check if basename is an enabled purge target in the registry.
        let matching_entry = name_str.and_then(registry::lookup_target).filter(|entry| {
            entry.status == TargetStatus::Enabled && ctx.enabled_targets.contains(entry.name)
        });

        // Never follow symlinked directories or select symlink candidates.
        if stat.is_symlink() {
            if matching_entry.is_some() {
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: child_abs,
                    reason: ExclusionReason::Other {
                        message: "symlink candidate is not a directory target".to_string(),
                    },
                    detail: Some("symlinks are never followed or selected as purge targets".into()),
                });
            }
            continue;
        }

        if !stat.is_dir() {
            continue;
        }

        // Enforce same-filesystem (no mount crossing).
        if stat.identity.dev != root_dev {
            result.exclusions.push(Exclusion {
                scope: Scope::Purge,
                path: child_abs,
                reason: ExclusionReason::MountPoint,
                detail: Some(format!(
                    "device {} differs from root device {root_dev}",
                    stat.identity.dev
                )),
            });
            continue;
        }

        // Enforce cloud and system-root denylist during walk.
        let deny_ctx = DenyContext {
            allow_cloud: ctx.allow_cloud && root.is_cloud,
            ..Default::default()
        };
        if deny.is_cloud_path_physical(&child_abs) && !deny_ctx.allow_cloud {
            result.exclusions.push(Exclusion {
                scope: Scope::Purge,
                path: child_abs,
                reason: ExclusionReason::Cloud,
                detail: Some("cloud-synced directory requires --allow-cloud".into()),
            });
            continue;
        }
        if let Some(hit) = deny.check_physical(&child_abs, deny_ctx) {
            result.exclusions.push(Exclusion {
                scope: Scope::Purge,
                path: child_abs,
                reason: ExclusionReason::SystemPath,
                detail: Some(hit.to_string()),
            });
            continue;
        }

        // Do not recurse through SwiftPM's dependencies, even with a target filter.
        // Only the known output directories are eligible, each with its own guards.
        if name_os == ".build" {
            if let Some(entry) = matching_entry {
                if stat.uid != uid {
                    result.exclusions.push(Exclusion {
                        scope: Scope::Purge,
                        path: child_abs,
                        reason: ExclusionReason::NotOwned,
                        detail: Some(format!("owned by uid {} (expected {uid})", stat.uid)),
                    });
                    continue;
                }
                if stat.is_dataless() {
                    result.exclusions.push(Exclusion {
                        scope: Scope::Purge,
                        path: child_abs,
                        reason: ExclusionReason::Dataless,
                        detail: Some("cloud dataless placeholder".into()),
                    });
                    continue;
                }
                let scratch = match open_dir_at_nofollow(dir_fd, &name, &child_abs) {
                    Ok(fd) => fd,
                    Err(err) => {
                        result.had_unreadable = true;
                        result.exclusions.push(Exclusion {
                            scope: Scope::Purge,
                            path: child_abs,
                            reason: ExclusionReason::UnknownProbe,
                            detail: Some(err),
                        });
                        continue;
                    }
                };
                let outputs = match read_dir_entries_fd(scratch.as_fd(), &child_abs) {
                    Ok(entries) => entries,
                    Err(err) => {
                        result.had_unreadable = true;
                        result.exclusions.push(Exclusion {
                            scope: Scope::Purge,
                            path: child_abs,
                            reason: ExclusionReason::UnknownProbe,
                            detail: Some(format!("{err:?}")),
                        });
                        continue;
                    }
                };
                for output in outputs {
                    let Ok(part) = output.to_str() else {
                        continue;
                    };
                    if !crate::proof::SWIFT_OUTPUTS.contains(&part) {
                        continue;
                    }
                    evaluate_candidate(
                        root,
                        entry,
                        &child_rel.join(part),
                        &child_abs.join(part),
                        child_depth + 1,
                        uid,
                        case_sensitive,
                        deny,
                        ctx,
                        next_id,
                        result,
                    );
                }
            }
            continue;
        }
        if let Some(entry) = matching_entry {
            evaluate_candidate(
                root,
                entry,
                &child_rel,
                &child_abs,
                child_depth,
                uid,
                case_sensitive,
                deny,
                ctx,
                next_id,
                result,
            );
            // Do not descend into a selected/considered purge target so nested targets
            // never produce overlapping actions.
            continue;
        }

        if child_depth >= ctx.max_depth {
            // Check whether any immediate child would have been a target so we record TooDeep
            // conservatively without descending past max_depth.
            continue;
        }

        let dir_key = (stat.identity.dev, stat.identity.ino);
        if !seen_dirs.insert(dir_key) {
            continue;
        }

        let sub_fd = match open_dir_at_nofollow(dir_fd, &name, &child_abs) {
            Ok(fd) => fd,
            Err(err) => {
                result.had_unreadable = true;
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: child_abs,
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err),
                });
                continue;
            }
        };
        let sub_stat = match fstat_fd(sub_fd.as_fd(), &child_abs) {
            Ok(st) => st,
            Err(err) => {
                result.had_unreadable = true;
                result.exclusions.push(Exclusion {
                    scope: Scope::Purge,
                    path: child_abs,
                    reason: ExclusionReason::UnknownProbe,
                    detail: Some(err.message),
                });
                continue;
            }
        };
        if !stat.identity.matches_node(&sub_stat.identity) {
            continue;
        }

        walk_root_dir(
            root,
            sub_fd.as_fd(),
            &child_rel,
            child_depth,
            root_dev,
            uid,
            case_sensitive,
            deny,
            ctx,
            seen_dirs,
            next_id,
            result,
        );
    }
}

pub(super) fn open_dir_at_nofollow(
    parent: BorrowedFd<'_>,
    name: &CStr,
    display_path: &Path,
) -> Result<OwnedFd, String> {
    clean::safety::path::open_dir_at_nofollow(parent, name, display_path).map_err(|err| err.message)
}
