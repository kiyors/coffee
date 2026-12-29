use super::*;

impl<'a> DiscoveryAccumulator<'a> {
    /// Walk a GC-root directory without following symlinks.
    ///
    /// When `skip_per_user_other` is `Some(user)`, `per-user/<other>` subdirectories
    /// are never descended into. When `skip_all_per_user` is true, `per-user` is skipped.
    pub fn scan_gcroots_dir(
        &mut self,
        gcroot_root: &Path,
        expected_uid: Option<u32>,
        skip_per_user_other: Option<&str>,
        skip_all_per_user: bool,
    ) {
        let mut visited_dirs: BTreeSet<(u64, u64)> = BTreeSet::new();
        self.scan_gcroots_dir_with_visited(
            gcroot_root,
            expected_uid,
            skip_per_user_other,
            skip_all_per_user,
            &mut visited_dirs,
        );
    }

    /// Walk a GC-root directory sharing `visited_dirs` across multiple roots so
    /// overlapping directories are only traversed once.
    pub(crate) fn scan_gcroots_dir_with_visited(
        &mut self,
        gcroot_root: &Path,
        expected_uid: Option<u32>,
        skip_per_user_other: Option<&str>,
        skip_all_per_user: bool,
        visited_dirs: &mut BTreeSet<(u64, u64)>,
    ) {
        let root_fd = match open_root_no_follow(gcroot_root) {
            Ok(fd) => fd,
            Err(err) => {
                if is_not_found_error(&err.message) {
                    return;
                }
                self.incomplete = true;
                self.exclude(
                    gcroot_root.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        let root_stat = match fstat_fd(root_fd.as_fd(), gcroot_root) {
            Ok(s) => s,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    gcroot_root.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };

        if !visited_dirs.insert((root_stat.identity.dev, root_stat.identity.ino)) {
            return;
        }
        let mut direnv_groups: BTreeMap<PathBuf, Vec<DirenvCandidate>> = BTreeMap::new();

        self.walk_gcroots_recursive(
            root_fd.as_fd(),
            gcroot_root,
            gcroot_root,
            Path::new(""),
            root_stat.identity.dev,
            root_stat.identity.dev,
            expected_uid,
            skip_per_user_other,
            skip_all_per_user,
            true,
            visited_dirs,
            &mut direnv_groups,
        );

        // Apply --keep-one and --keep-since policy to live direnv roots per project.
        for (project_key, mut group) in direnv_groups {
            group.sort_by(|a, b| {
                b.target_lstat
                    .identity
                    .mtime_ns
                    .cmp(&a.target_lstat.identity.mtime_ns)
                    .then_with(|| a.anchor_root.cmp(&b.anchor_root))
                    .then_with(|| a.relative.cmp(&b.relative))
            });

            let keep_first = self.policy.keep_one;
            for (idx, item) in group.into_iter().enumerate() {
                if keep_first && !item.build_result && idx == 0 {
                    self.exclude(
                        item.full_path,
                        ExclusionReason::Other {
                            message: format!(
                                "retained newest direnv root for project `{}` (--keep-one)",
                                project_key.display()
                            ),
                        },
                        None,
                    );
                    continue;
                }

                let age = match observed_age_secs(self.now, item.target_lstat.identity.mtime_ns) {
                    Ok(secs) => secs,
                    Err(reason) => {
                        self.exclude(
                            item.full_path,
                            ExclusionReason::UnknownProbe,
                            Some(format!("cannot evaluate direnv root age: {reason}")),
                        );
                        continue;
                    }
                };
                if self.policy.keep_since_secs > 0 && age <= self.policy.keep_since_secs {
                    self.exclude(
                        item.full_path,
                        ExclusionReason::TooYoung,
                        Some(format!(
                            "live direnv root retained by --keep-since ({}s <= {}s)",
                            age, self.policy.keep_since_secs
                        )),
                    );
                    continue;
                }

                let label = if item.build_result {
                    "build-result"
                } else {
                    "direnv"
                };
                let action_id = self.alloc_id("nix-gcroot-live");
                let target_ref = TargetRef {
                    root: item.anchor_root.clone(),
                    relative: item.relative.clone(),
                    identity: item.link_stat.identity,
                    kind: TargetKind::NixGcRoot {
                        link_target: item.raw_target.clone(),
                        dangling: false,
                    },
                };
                if !target_ref.is_strictly_beneath_root() {
                    self.exclude(
                        item.full_path,
                        ExclusionReason::ProtectedPath,
                        Some("direnv GC root is not strictly beneath root".into()),
                    );
                    continue;
                }

                let action = Action {
                    id: action_id,
                    scope: Scope::Nix,
                    kind: ActionKind::Unlink,
                    target: target_ref,
                    display: format!("{} ({label} registration)", item.resolved_target.display()),
                    estimate: SizeEstimate {
                        logical: item.link_stat.identity.size,
                        allocated: item.link_stat.allocated_bytes(),
                        files: 1,
                        shared_links: u64::from(item.link_stat.nlink > 1),
                        unknown: false,
                    },
                    proof: Proof::CachePath {
                        target_id: format!("nix-{label}-gcroot"),
                        canonical_path: item.resolved_target,
                    },
                    guards: vec![
                        Guard::NotWhitelisted {
                            config_fingerprint: self.config_fingerprint.to_string(),
                        },
                        Guard::OwnedByUser {
                            uid: item.link_stat.uid,
                        },
                        Guard::SameFilesystem {
                            dev: item.anchor_dev,
                        },
                        Guard::Age {
                            min_age_secs: self.policy.keep_since_secs,
                            observed_age_secs: age,
                        },
                        Guard::NotSystemPath {
                            lexical_path: item.full_path.clone(),
                            physical_path: item.full_path.clone(),
                            denylist_version: DENYLIST_VERSION,
                        },
                        Guard::TargetSpecific {
                            name: format!("{label}-gcroot"),
                            evidence: format!(
                                "live {label} root for project `{}`; keep_one={}",
                                project_key.display(),
                                self.policy.keep_one
                            ),
                        },
                    ],
                    sink: Sink::NixUnlink,
                    owner: None,
                    dependencies: Vec::new(),
                    timeout: DEFAULT_UNLINK_TIMEOUT,
                };
                let identity = NixLinkIdentity {
                    root: item.anchor_root,
                    relative: item.relative,
                    kind: NixLinkKind::GcRoot,
                    owner_uid: item.link_stat.uid,
                    identity: item.link_stat.identity,
                    link_target: item.raw_target,
                    profile_name: None,
                    profile_identity: None,
                    generation: None,
                    selected_generation: None,
                    dangling: Some(false),
                };
                self.links.push(DiscoveredLink { identity, action });
            }
        }
    }
}

mod walk;

// Auto registrations also point at active profiles and application links.
// Only a conventional build link to a direct store child is disposable.
pub(super) fn is_build_result(source: &Path, target: &Path) -> bool {
    source.parent().is_some_and(|p| p.ends_with("gcroots/auto"))
        && target
            .file_name()
            .is_some_and(|s| s == "result" || s.as_bytes().starts_with(b"result-"))
        && std::fs::read_link(target)
            .is_ok_and(|dest| dest.parent() == Some(Path::new(NIX_STORE_DIR)))
}

struct DirenvCandidate {
    build_result: bool,
    anchor_root: PathBuf,
    anchor_dev: u64,
    relative: PathBuf,
    full_path: PathBuf,
    link_stat: EntryStat,
    raw_target: PathBuf,
    resolved_target: PathBuf,
    target_lstat: EntryStat,
}
