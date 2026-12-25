use super::*;

impl<'a> DiscoveryAccumulator<'a> {
    pub(super) fn scan_named_profile_in_dir(
        &mut self,
        dir_fd: BorrowedFd<'_>,
        dir: &Path,
        root_stat: &EntryStat,
        entries: &[CString],
        profile_name: &str,
        expected_uid: u32,
    ) {
        let refs: Vec<&CString> = entries.iter().collect();
        self.scan_named_profile_in_dir_grouped(
            dir_fd,
            dir,
            root_stat,
            &refs,
            profile_name,
            expected_uid,
        );
    }

    pub(super) fn scan_named_profile_in_dir_grouped(
        &mut self,
        dir_fd: BorrowedFd<'_>,
        dir: &Path,
        root_stat: &EntryStat,
        entries: &[&CString],
        profile_name: &str,
        expected_uid: u32,
    ) {
        let profile_path = dir.join(profile_name);
        let c_profile = match CString::new(profile_name.as_bytes()) {
            Ok(c) => c,
            Err(_) => {
                self.exclude(
                    profile_path,
                    ExclusionReason::UnknownProbe,
                    Some("profile name contains an interior NUL byte".into()),
                );
                return;
            }
        };

        let profile_stat = match fstatat_nofollow(dir_fd, &c_profile, &profile_path) {
            Ok(s) => s,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    profile_path,
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };

        if !profile_stat.is_symlink() {
            self.exclude(
                profile_path,
                ExclusionReason::UnknownProbe,
                Some("profile entry is not a symlink".into()),
            );
            return;
        }
        if profile_stat.uid != expected_uid {
            self.exclude(
                profile_path,
                ExclusionReason::NotOwned,
                Some(format!(
                    "profile owned by uid {} (expected {expected_uid})",
                    profile_stat.uid
                )),
            );
            return;
        }
        if profile_stat.identity.dev != root_stat.identity.dev {
            self.exclude(
                profile_path,
                ExclusionReason::MountPoint,
                Some("profile symlink resides on a different filesystem from profile dir".into()),
            );
            return;
        }

        let profile_target = match readlinkat_os(dir_fd, &c_profile, &profile_path) {
            Ok(t) => t,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    profile_path,
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };

        let Some(selected_gen) = parse_selected_generation(profile_name, &profile_target) else {
            self.exclude(
                profile_path,
                ExclusionReason::UnknownProbe,
                Some(format!(
                    "cannot determine selected generation from profile target `{}`",
                    profile_target.display()
                )),
            );
            return;
        };

        let case_sensitive = volume_case_sensitive(dir_fd);

        // Collect all generation links belonging to this profile.
        let mut generations: BTreeMap<u64, (CString, String, EntryStat, PathBuf)> = BTreeMap::new();
        for entry in entries {
            let Ok(name_str) = entry.to_str() else {
                continue;
            };
            let Some((prefix, gen)) = parse_generation_link(name_str) else {
                continue;
            };
            if prefix != profile_name {
                continue;
            }

            let full = dir.join(name_str);
            let stat = match fstatat_nofollow(dir_fd, entry, &full) {
                Ok(s) => s,
                Err(err) => {
                    self.incomplete = true;
                    self.exclude(full, ExclusionReason::UnknownProbe, Some(err.message));
                    continue;
                }
            };
            if !stat.is_symlink() {
                self.exclude(
                    full,
                    ExclusionReason::UnknownProbe,
                    Some("generation entry is not a symlink".into()),
                );
                continue;
            }
            if stat.uid != expected_uid {
                self.exclude(
                    full,
                    ExclusionReason::NotOwned,
                    Some(format!(
                        "generation owned by uid {} (expected {expected_uid})",
                        stat.uid
                    )),
                );
                continue;
            }
            if stat.identity.dev != root_stat.identity.dev {
                self.exclude(
                    full,
                    ExclusionReason::MountPoint,
                    Some("generation symlink crosses filesystem boundary".into()),
                );
                continue;
            }

            let link_target = match readlinkat_os(dir_fd, entry, &full) {
                Ok(t) => t,
                Err(err) => {
                    self.incomplete = true;
                    self.exclude(full, ExclusionReason::UnknownProbe, Some(err.message));
                    continue;
                }
            };
            if let Some((_, prev_name, _, _)) = generations.insert(
                gen,
                ((*entry).clone(), name_str.to_string(), stat, link_target),
            ) {
                self.exclude(
                    dir.join(prev_name),
                    ExclusionReason::ProtectedPath,
                    Some(format!(
                        "duplicate generation link for generation {gen}; keeping for manual review"
                    )),
                );
            }
        }

        // Compute the retention union:
        // 1. selected generation (never removed; --delete-current is disallowed)
        // 2. newest `policy.keep` generations by generation number
        // 3. generations newer than `policy.keep_since_secs` (0 disables age retention)
        let newest_keep: BTreeSet<u64> = generations
            .keys()
            .rev()
            .take(self.policy.keep as usize)
            .copied()
            .collect();

        for (gen, (_c_name, name_str, stat, link_target)) in generations {
            let full = dir.join(&name_str);
            if gen == selected_gen {
                self.exclude(
                    full,
                    ExclusionReason::ProtectedPath,
                    Some(format!("selected generation {gen}")),
                );
                continue;
            }
            if newest_keep.contains(&gen) {
                self.exclude(
                    full,
                    ExclusionReason::Other {
                        message: format!(
                            "retained by --keep {} (generation {gen})",
                            self.policy.keep
                        ),
                    },
                    None,
                );
                continue;
            }

            let age = match observed_age_secs(self.now, stat.identity.mtime_ns) {
                Ok(secs) => secs,
                Err(reason) => {
                    self.exclude(
                        full,
                        ExclusionReason::UnknownProbe,
                        Some(format!("cannot evaluate generation age: {reason}")),
                    );
                    continue;
                }
            };
            if self.policy.keep_since_secs > 0 && age <= self.policy.keep_since_secs {
                self.exclude(
                    full,
                    ExclusionReason::TooYoung,
                    Some(format!(
                        "retained by --keep-since ({}s <= {}s)",
                        age, self.policy.keep_since_secs
                    )),
                );
                continue;
            }

            if let Err((reason, detail)) = self.check_whitelist_and_deny(&full, case_sensitive) {
                self.exclude(full, reason, Some(detail));
                continue;
            }

            let relative = PathBuf::from(&name_str);
            let target_ref = TargetRef {
                root: dir.to_path_buf(),
                relative: relative.clone(),
                identity: stat.identity,
                kind: TargetKind::NixGeneration {
                    profile_identity: profile_stat.identity,
                    link_target: link_target.clone(),
                    generation: gen,
                    selected_generation: selected_gen,
                },
            };
            if !target_ref.is_strictly_beneath_root() {
                self.exclude(
                    full,
                    ExclusionReason::ProtectedPath,
                    Some("target is not strictly beneath profile directory".into()),
                );
                continue;
            }

            let action_id = self.alloc_id("nix-gen");
            let retention_reason = format!(
                "older than {}s and outside newest {} (selected={selected_gen})",
                self.policy.keep_since_secs, self.policy.keep
            );
            let action = Action {
                id: action_id,
                scope: Scope::Nix,
                kind: ActionKind::Unlink,
                target: target_ref,
                display: format!("{} (gen {gen})", full.display()),
                estimate: SizeEstimate {
                    logical: stat.identity.size,
                    allocated: stat.allocated_bytes(),
                    files: 1,
                    shared_links: u64::from(stat.nlink > 1),
                    unknown: false,
                },
                proof: Proof::NixGeneration {
                    profile: profile_path.clone(),
                    generation: gen,
                    selected_generation: selected_gen,
                    retention_reason,
                },
                guards: vec![
                    Guard::NotWhitelisted {
                        config_fingerprint: self.config_fingerprint.to_string(),
                    },
                    Guard::OwnedByUser { uid: expected_uid },
                    Guard::SameFilesystem {
                        dev: root_stat.identity.dev,
                    },
                    Guard::Age {
                        min_age_secs: self.policy.keep_since_secs,
                        observed_age_secs: age,
                    },
                    Guard::NotSystemPath {
                        lexical_path: full.clone(),
                        physical_path: full.clone(),
                        denylist_version: DENYLIST_VERSION,
                    },
                    Guard::TargetSpecific {
                        name: "selected-generation-protected".into(),
                        evidence: format!("selected={selected_gen} != candidate={gen}"),
                    },
                ],
                sink: Sink::NixUnlink,
                owner: None,
                dependencies: Vec::new(),
                timeout: DEFAULT_UNLINK_TIMEOUT,
            };
            let identity = NixLinkIdentity {
                root: dir.to_path_buf(),
                relative,
                kind: NixLinkKind::Generation,
                owner_uid: expected_uid,
                identity: stat.identity,
                link_target,
                profile_name: Some(profile_name.to_string()),
                profile_identity: Some(profile_stat.identity),
                generation: Some(gen),
                selected_generation: Some(selected_gen),
                dangling: None,
            };
            self.links.push(DiscoveredLink { identity, action });
        }
    }
}
