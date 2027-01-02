use super::*;

impl<'a> DiscoveryAccumulator<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn walk_gcroots_recursive(
        &mut self,
        dir_fd: BorrowedFd<'_>,
        anchor_root: &Path,
        current_dir: &Path,
        rel_from_anchor: &Path,
        initial_dev: u64,
        anchor_dev: u64,
        expected_uid: Option<u32>,
        skip_per_user_other: Option<&str>,
        skip_all_per_user: bool,
        at_top: bool,
        visited_dirs: &mut BTreeSet<(u64, u64)>,
        direnv_groups: &mut BTreeMap<PathBuf, Vec<DirenvCandidate>>,
    ) {
        let entries = match read_dir_entries_fd(dir_fd, current_dir) {
            Ok(e) => e,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    current_dir.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        let case_sensitive = volume_case_sensitive(dir_fd);

        for name in entries {
            let child_os = OsStr::from_bytes(name.as_bytes());
            let child_full = current_dir.join(child_os);
            let child_rel = if rel_from_anchor.as_os_str().is_empty() {
                PathBuf::from(child_os)
            } else {
                rel_from_anchor.join(child_os)
            };

            if at_top && child_os == OsStr::new("per-user") && skip_all_per_user {
                continue;
            }
            if let Some(allowed_user) = skip_per_user_other {
                if rel_from_anchor == Path::new("per-user") && child_os != OsStr::new(allowed_user)
                {
                    continue;
                }
            }

            let stat = match fstatat_nofollow(dir_fd, &name, &child_full) {
                Ok(s) => s,
                Err(err) => {
                    self.incomplete = true;
                    self.exclude(child_full, ExclusionReason::UnknownProbe, Some(err.message));
                    continue;
                }
            };

            if stat.is_dir() && !stat.is_symlink() {
                let crossing = stat.identity.dev != initial_dev;
                if crossing && !self.policy.cross_filesystems {
                    self.exclude(
                        child_full,
                        ExclusionReason::MountPoint,
                        Some(format!(
                            "GC-root directory crosses filesystem boundary (root dev {initial_dev}, found {}); pass --cross-filesystems to walk",
                            stat.identity.dev
                        )),
                    );
                    continue;
                }
                let key = (stat.identity.dev, stat.identity.ino);
                if !visited_dirs.insert(key) {
                    continue;
                }
                let sub_fd = match open_child_dir_no_follow(dir_fd, current_dir, &name) {
                    Ok(fd) => fd,
                    Err(err) => {
                        self.incomplete = true;
                        self.exclude(child_full, ExclusionReason::UnknownProbe, Some(err.message));
                        continue;
                    }
                };
                // Re-anchor on filesystem crossings so `unlink_symlink_beneath` preserves
                // its same-filesystem invariant while staying strictly beneath the mount.
                let (next_anchor, next_rel, next_anchor_dev) = if stat.identity.dev != anchor_dev {
                    (child_full.as_path(), Path::new(""), stat.identity.dev)
                } else {
                    (anchor_root, child_rel.as_path(), anchor_dev)
                };
                self.walk_gcroots_recursive(
                    sub_fd.as_fd(),
                    next_anchor,
                    &child_full,
                    next_rel,
                    initial_dev,
                    next_anchor_dev,
                    expected_uid,
                    skip_per_user_other,
                    skip_all_per_user,
                    false,
                    visited_dirs,
                    direnv_groups,
                );
                continue;
            }

            if !stat.is_symlink() {
                continue;
            }

            if let Some(uid) = expected_uid {
                if stat.uid != uid {
                    let hint = if stat.uid == 0 {
                        " (pass --system to inspect root-owned GC roots)"
                    } else {
                        ""
                    };
                    self.exclude(
                        child_full,
                        ExclusionReason::NotOwned,
                        Some(format!(
                            "GC root owned by uid {} (expected {uid}){hint}",
                            stat.uid
                        )),
                    );
                    continue;
                }
            }

            if stat.identity.dev != anchor_dev && !self.policy.cross_filesystems {
                self.exclude(
                    child_full,
                    ExclusionReason::MountPoint,
                    Some("GC-root symlink crosses filesystem boundary".into()),
                );
                continue;
            }

            if let Err((reason, detail)) =
                self.check_whitelist_and_deny(&child_full, case_sensitive)
            {
                self.exclude(child_full, reason, Some(detail));
                continue;
            }

            let raw_target = match readlinkat_os(dir_fd, &name, &child_full) {
                Ok(t) => t,
                Err(err) => {
                    self.exclude(child_full, ExclusionReason::UnknownProbe, Some(err.message));
                    continue;
                }
            };
            let resolved_target = resolve_symlink_target(current_dir, &raw_target);

            if let Some(hit) = self.whitelist.check(&resolved_target, None) {
                self.exclude(
                    child_full,
                    ExclusionReason::Whitelisted,
                    Some(hit.to_string()),
                );
                continue;
            }
            match inspect_gcroot_target(current_dir, &raw_target) {
                TargetLiveness::Dead { reason } => {
                    let target_ref = TargetRef {
                        root: anchor_root.to_path_buf(),
                        relative: child_rel.clone(),
                        identity: stat.identity,
                        kind: TargetKind::NixGcRoot {
                            link_target: raw_target.clone(),
                            dangling: true,
                        },
                    };
                    if !target_ref.is_strictly_beneath_root() {
                        self.exclude(
                            child_full,
                            ExclusionReason::ProtectedPath,
                            Some("GC root is not strictly beneath root".into()),
                        );
                        continue;
                    }
                    let action_id = self.alloc_id("nix-gcroot-dead");
                    let action = Action {
                        id: action_id,
                        scope: Scope::Nix,
                        kind: ActionKind::Unlink,
                        target: target_ref,
                        display: format!("{} (dead root)", child_full.display()),
                        estimate: SizeEstimate {
                            logical: stat.identity.size,
                            allocated: stat.allocated_bytes(),
                            files: 1,
                            shared_links: u64::from(stat.nlink > 1),
                            unknown: false,
                        },
                        proof: Proof::DanglingLink {
                            link_target: raw_target.clone(),
                        },
                        guards: vec![
                            Guard::NotWhitelisted {
                                config_fingerprint: self.config_fingerprint.to_string(),
                            },
                            Guard::OwnedByUser { uid: stat.uid },
                            Guard::SameFilesystem { dev: anchor_dev },
                            Guard::NotSystemPath {
                                lexical_path: child_full.clone(),
                                physical_path: child_full.clone(),
                                denylist_version: DENYLIST_VERSION,
                            },
                            Guard::TargetSpecific {
                                name: "dead-gcroot".into(),
                                evidence: reason,
                            },
                        ],
                        sink: Sink::NixUnlink,
                        owner: None,
                        dependencies: Vec::new(),
                        timeout: DEFAULT_UNLINK_TIMEOUT,
                    };
                    let identity = NixLinkIdentity {
                        root: anchor_root.to_path_buf(),
                        relative: child_rel,
                        kind: NixLinkKind::GcRoot,
                        owner_uid: stat.uid,
                        identity: stat.identity,
                        link_target: raw_target,
                        profile_name: None,
                        profile_identity: None,
                        generation: None,
                        selected_generation: None,
                        dangling: Some(true),
                    };
                    self.links.push(DiscoveredLink { identity, action });
                }
                TargetLiveness::Uninspectable { reason } => {
                    self.exclude(child_full, ExclusionReason::UnknownProbe, Some(reason));
                }
                TargetLiveness::Live { lstat } => {
                    let build_result =
                        self.policy.build_results && is_build_result(&child_full, &resolved_target);
                    if !self.policy.direnv && !build_result {
                        self.exclude(
                            child_full,
                            ExclusionReason::ProtectedPath,
                            Some(
                                "live GC root kept (pass --direnv to age-prune direnv roots)"
                                    .into(),
                            ),
                        );
                        continue;
                    }
                    let project = if build_result {
                        Some(resolved_target.clone())
                    } else {
                        direnv_project_key(&resolved_target)
                    };
                    let Some(project_key) = project else {
                        self.exclude(
                            child_full,
                            ExclusionReason::ProtectedPath,
                            Some("live non-direnv GC root kept".into()),
                        );
                        continue;
                    };
                    direnv_groups
                        .entry(project_key)
                        .or_default()
                        .push(DirenvCandidate {
                            build_result,
                            anchor_root: anchor_root.to_path_buf(),
                            anchor_dev,
                            relative: child_rel,
                            full_path: child_full,
                            link_stat: stat,
                            raw_target,
                            resolved_target,
                            target_lstat: lstat,
                        });
                }
            }
        }
    }
}
