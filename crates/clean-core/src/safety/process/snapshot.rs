use super::*;

impl ProcessSnapshot {
    /// Construct a snapshot from explicit records (for tests and adapters).
    pub fn from_records(records: Vec<ProcessRecord>) -> Self {
        Self::from_records_with_details(records, Vec::new(), Vec::new(), Instant::now())
    }

    /// Construct a snapshot with explicit unreadable PIDs and capture instant.
    pub fn from_records_with_unreadable(
        processes: Vec<ProcessRecord>,
        unreadable_pids: Vec<u32>,
        captured_at: Instant,
    ) -> Self {
        Self::from_records_with_details(processes, unreadable_pids, Vec::new(), captured_at)
    }

    /// Construct a snapshot with unreadable PIDs and SIP-restricted Apple
    /// system-agent PIDs whose `proc_pidfdinfo` returned `EPERM`/`EACCES`
    /// while `cwd`, mappings, arguments, and readable descriptors succeeded.
    pub fn from_records_with_details(
        mut processes: Vec<ProcessRecord>,
        mut unreadable_pids: Vec<u32>,
        mut restricted_system_pids: Vec<u32>,
        captured_at: Instant,
    ) -> Self {
        processes.sort_by_key(|p| p.pid);
        unreadable_pids.sort_unstable();
        unreadable_pids.dedup();
        restricted_system_pids.sort_unstable();
        restricted_system_pids.dedup();
        let snapshot_id =
            compute_snapshot_id(&processes, &unreadable_pids, &restricted_system_pids);
        Self {
            snapshot_id,
            captured_at,
            processes,
            unreadable_pids,
            restricted_system_pids,
            resolve_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Stable digest identifying this snapshot for [`crate::plan::Guard::NoProcessHolder`].
    pub fn snapshot_id(&self) -> &str {
        &self.snapshot_id
    }

    /// Capture instant of this snapshot.
    pub fn captured_at(&self) -> Instant {
        self.captured_at
    }

    /// Processes recorded in this snapshot.
    pub fn processes(&self) -> &[ProcessRecord] {
        &self.processes
    }

    /// Current-user PIDs whose metadata could not be inspected.
    pub fn unreadable_pids(&self) -> &[u32] {
        &self.unreadable_pids
    }

    /// Apple system-agent PIDs (`/System/Library/` or `/usr/libexec/`) where
    /// macOS denied `proc_pidfdinfo` on protected descriptors while `cwd`,
    /// memory mappings, arguments, and all readable descriptors succeeded.
    pub fn restricted_system_pids(&self) -> &[u32] {
        &self.restricted_system_pids
    }

    /// Whether this snapshot is still within `ttl` of capture time.
    pub fn is_fresh(&self, ttl: Duration) -> bool {
        self.captured_at.elapsed() <= ttl
    }

    /// Find processes holding `target` by literal path match (exe, cwd, fd, mapping, argument).
    pub fn holders_for_path(&self, target: &Path) -> Vec<ProcessHolder> {
        self.holders_for_target(target, &[])
    }

    /// Find processes holding `target` by literal path match OR matching any exact
    /// owner executable basename in `blocking_exe_names` (used for running browsers).
    pub fn holders_for_target(
        &self,
        target: &Path,
        blocking_exe_names: &[&str],
    ) -> Vec<ProcessHolder> {
        let target_lex = normalize_lexical(target);
        let target_phys = resolve_physical_best_effort(&target_lex);
        let mut holders = Vec::new();
        let mut seen = BTreeSet::new();
        let mut cache = self
            .resolve_cache
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());

        for proc_rec in &self.processes {
            if !blocking_exe_names.is_empty() {
                if let Some(ref exe) = proc_rec.exe {
                    if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                        if blocking_exe_names.contains(&name)
                            && seen.insert((proc_rec.pid, HolderKind::OwnerProcess))
                        {
                            holders.push(ProcessHolder {
                                pid: proc_rec.pid,
                                kind: HolderKind::OwnerProcess,
                                detail: name.to_string(),
                            });
                        }
                    }
                }
            }

            if let Some(ref exe) = proc_rec.exe {
                if path_holds_target(exe, &target_lex, &target_phys, &mut cache)
                    && seen.insert((proc_rec.pid, HolderKind::Executable))
                {
                    holders.push(ProcessHolder {
                        pid: proc_rec.pid,
                        kind: HolderKind::Executable,
                        detail: exe.display().to_string(),
                    });
                }
            }

            if let Some(ref cwd) = proc_rec.cwd {
                if path_holds_target(cwd, &target_lex, &target_phys, &mut cache)
                    && seen.insert((proc_rec.pid, HolderKind::Cwd))
                {
                    holders.push(ProcessHolder {
                        pid: proc_rec.pid,
                        kind: HolderKind::Cwd,
                        detail: cwd.display().to_string(),
                    });
                }
            }

            for fd in &proc_rec.open_fds {
                if path_holds_target(fd, &target_lex, &target_phys, &mut cache)
                    && seen.insert((proc_rec.pid, HolderKind::OpenFd))
                {
                    holders.push(ProcessHolder {
                        pid: proc_rec.pid,
                        kind: HolderKind::OpenFd,
                        detail: fd.display().to_string(),
                    });
                    break;
                }
            }

            for map in &proc_rec.mappings {
                if path_holds_target(map, &target_lex, &target_phys, &mut cache)
                    && seen.insert((proc_rec.pid, HolderKind::Mapping))
                {
                    holders.push(ProcessHolder {
                        pid: proc_rec.pid,
                        kind: HolderKind::Mapping,
                        detail: map.display().to_string(),
                    });
                    break;
                }
            }

            // Skip argv[0] (already covered by `exe` check) and check every argument
            // that can represent a path (resolving relative paths against `proc_rec.cwd`).
            'args: for arg in proc_rec.args.iter().skip(1) {
                for candidate in argument_path_candidates(arg, proc_rec.cwd.as_deref()) {
                    if path_holds_target(&candidate, &target_lex, &target_phys, &mut cache)
                        && seen.insert((proc_rec.pid, HolderKind::Argument))
                    {
                        holders.push(ProcessHolder {
                            pid: proc_rec.pid,
                            kind: HolderKind::Argument,
                            detail: candidate.display().to_string(),
                        });
                        break 'args;
                    }
                }
            }
        }

        holders
    }
}
