use super::*;

impl<'a> DiscoveryAccumulator<'a> {
    /// Scan one explicit profile symlink (`--profile PATH`).
    pub fn scan_single_profile(&mut self, profile_path: &Path, expected_uid: u32) {
        if !profile_path.is_absolute() {
            self.incomplete = true;
            self.exclude(
                profile_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                Some("coffee: `--profile` requires an absolute path".into()),
            );
            return;
        }
        let Some(parent) = profile_path.parent() else {
            self.incomplete = true;
            self.exclude(
                profile_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                Some("profile path has no parent directory".into()),
            );
            return;
        };
        let Some(name_os) = profile_path.file_name() else {
            self.incomplete = true;
            self.exclude(
                profile_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                Some("profile path has no filename".into()),
            );
            return;
        };
        let Some(profile_name) = name_os.to_str() else {
            self.incomplete = true;
            self.exclude(
                profile_path.to_path_buf(),
                ExclusionReason::UnknownProbe,
                Some("profile name is not valid UTF-8".into()),
            );
            return;
        };

        let dir_fd = match open_root_no_follow(parent) {
            Ok(fd) => fd,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    profile_path.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        let root_stat = match fstat_fd(dir_fd.as_fd(), parent) {
            Ok(s) => s,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    profile_path.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        let entries = match read_dir_entries_fd(dir_fd.as_fd(), parent) {
            Ok(e) => e,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    profile_path.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };

        self.scan_named_profile_in_dir(
            dir_fd.as_fd(),
            parent,
            &root_stat,
            &entries,
            profile_name,
            expected_uid,
        );
    }

    /// Scan all profiles inside a directory without following symlinks.
    /// When `expected_uid` is `None`, each profile inherits its own symlink owner UID.
    pub fn scan_profiles_dir(
        &mut self,
        dir: &Path,
        expected_uid: Option<u32>,
        skip_per_user_subdir: bool,
    ) {
        let dir_fd = match open_root_no_follow(dir) {
            Ok(fd) => fd,
            Err(err) => {
                if is_not_found_error(&err.message) {
                    return;
                }
                self.incomplete = true;
                self.exclude(
                    dir.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        let root_stat = match fstat_fd(dir_fd.as_fd(), dir) {
            Ok(s) => s,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    dir.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };
        self.scan_profiles_dir_fd(
            dir_fd.as_fd(),
            dir,
            &root_stat,
            expected_uid,
            skip_per_user_subdir,
        );
    }

    /// Scan all profiles inside an already-opened directory fd without re-opening from `/`.
    pub(crate) fn scan_profiles_dir_fd(
        &mut self,
        dir_fd: BorrowedFd<'_>,
        dir: &Path,
        root_stat: &EntryStat,
        expected_uid: Option<u32>,
        skip_per_user_subdir: bool,
    ) {
        let entries = match read_dir_entries_fd(dir_fd, dir) {
            Ok(e) => e,
            Err(err) => {
                self.incomplete = true;
                self.exclude(
                    dir.to_path_buf(),
                    ExclusionReason::UnknownProbe,
                    Some(err.message),
                );
                return;
            }
        };

        // Group generation links by profile prefix in a single O(N log P) pass
        // instead of rescanning every directory entry for every profile.
        let mut generation_groups: BTreeMap<String, Vec<&CString>> = BTreeMap::new();
        for entry in &entries {
            if let Ok(name) = entry.to_str() {
                if skip_per_user_subdir && name == "per-user" {
                    continue;
                }
                if let Some((prefix, _)) = parse_generation_link(name) {
                    if !prefix.is_empty() {
                        generation_groups
                            .entry(prefix.to_string())
                            .or_default()
                            .push(entry);
                    }
                }
            }
        }

        let mut profile_names: Vec<String> = Vec::new();
        for entry in &entries {
            let Ok(name) = entry.to_str() else {
                continue;
            };
            if skip_per_user_subdir && name == "per-user" {
                continue;
            }
            if parse_generation_link(name).is_some() {
                continue;
            }
            if generation_groups.contains_key(name) {
                profile_names.push(name.to_string());
            }
        }
        profile_names.sort();

        for profile_name in profile_names {
            let owner_uid = match expected_uid {
                Some(uid) => uid,
                None => {
                    let c_name = match CString::new(profile_name.as_bytes()) {
                        Ok(c) => c,
                        Err(_) => continue,
                    };
                    let display = dir.join(&profile_name);
                    match fstatat_nofollow(dir_fd, &c_name, &display) {
                        Ok(st) => st.uid,
                        Err(err) => {
                            self.incomplete = true;
                            self.exclude(display, ExclusionReason::UnknownProbe, Some(err.message));
                            continue;
                        }
                    }
                }
            };
            let group_entries = generation_groups
                .get(&profile_name)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            self.scan_named_profile_in_dir_grouped(
                dir_fd,
                dir,
                root_stat,
                group_entries,
                &profile_name,
                owner_uid,
            );
        }
    }
}

mod generations;
