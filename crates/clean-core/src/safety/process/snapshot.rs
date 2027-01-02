use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct IndexedHolder {
    proc_idx: usize,
    kind_rank: u8,
    item_idx: usize,
}

const RANK_OWNER: u8 = 0;
const RANK_EXECUTABLE: u8 = 1;
const RANK_CWD: u8 = 2;
const RANK_OPEN_FD: u8 = 3;
const RANK_MAPPING: u8 = 4;
const RANK_ARGUMENT: u8 = 5;

/// Lazily constructed path and executable-name index over a [`ProcessSnapshot`].
///
/// Paths are sorted in [`Path`]'s component order so every candidate equal to or
/// beneath a normalized target occupies a single contiguous slice.
#[derive(Debug)]
pub(super) struct ProcessIndex {
    path_entries: Vec<(PathBuf, Vec<IndexedHolder>)>,
    arg_candidates: Vec<PathBuf>,
    exe_names: HashMap<String, Vec<usize>>,
}

impl ProcessIndex {
    fn build(processes: &[ProcessRecord]) -> Self {
        let mut resolve_cache: HashMap<PathBuf, (PathBuf, PathBuf)> = HashMap::new();
        let mut by_path: HashMap<PathBuf, Vec<IndexedHolder>> = HashMap::new();
        let mut arg_candidates = Vec::new();
        let mut exe_names: HashMap<String, Vec<usize>> = HashMap::new();

        let record_path =
            |candidate: &Path,
             entry: IndexedHolder,
             cache: &mut HashMap<PathBuf, (PathBuf, PathBuf)>,
             map: &mut HashMap<PathBuf, Vec<IndexedHolder>>| {
                if !candidate.is_absolute() {
                    return;
                }
                let (cand_lex, cand_phys) = matcher::resolve_cached(candidate, cache);
                map.entry(cand_lex.clone()).or_default().push(entry);
                if cand_phys != cand_lex {
                    map.entry(cand_phys.clone()).or_default().push(entry);
                }
            };

        for (proc_idx, proc_rec) in processes.iter().enumerate() {
            if let Some(ref exe) = proc_rec.exe {
                if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                    exe_names
                        .entry(name.to_string())
                        .or_default()
                        .push(proc_idx);
                }
                record_path(
                    exe,
                    IndexedHolder {
                        proc_idx,
                        kind_rank: RANK_EXECUTABLE,
                        item_idx: 0,
                    },
                    &mut resolve_cache,
                    &mut by_path,
                );
            }

            if let Some(ref cwd) = proc_rec.cwd {
                record_path(
                    cwd,
                    IndexedHolder {
                        proc_idx,
                        kind_rank: RANK_CWD,
                        item_idx: 0,
                    },
                    &mut resolve_cache,
                    &mut by_path,
                );
            }

            for (item_idx, fd) in proc_rec.open_fds.iter().enumerate() {
                record_path(
                    fd,
                    IndexedHolder {
                        proc_idx,
                        kind_rank: RANK_OPEN_FD,
                        item_idx,
                    },
                    &mut resolve_cache,
                    &mut by_path,
                );
            }

            for (item_idx, map) in proc_rec.mappings.iter().enumerate() {
                record_path(
                    map,
                    IndexedHolder {
                        proc_idx,
                        kind_rank: RANK_MAPPING,
                        item_idx,
                    },
                    &mut resolve_cache,
                    &mut by_path,
                );
            }

            // Skip argv[0] (already covered by `exe` check) and pre-compute every
            // argument candidate once (resolving relative paths against `proc_rec.cwd`).
            for arg in proc_rec.args.iter().skip(1) {
                for candidate in argument_path_candidates(arg, proc_rec.cwd.as_deref()) {
                    let item_idx = arg_candidates.len();
                    arg_candidates.push(candidate);
                    let cand_ref = &arg_candidates[item_idx];
                    record_path(
                        cand_ref,
                        IndexedHolder {
                            proc_idx,
                            kind_rank: RANK_ARGUMENT,
                            item_idx,
                        },
                        &mut resolve_cache,
                        &mut by_path,
                    );
                }
            }
        }

        let mut path_entries: Vec<(PathBuf, Vec<IndexedHolder>)> = by_path.into_iter().collect();
        path_entries.sort_by(|a, b| a.0.cmp(&b.0));

        Self {
            path_entries,
            arg_candidates,
            exe_names,
        }
    }
}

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
            index: Arc::new(OnceLock::new()),
        }
    }

    fn index(&self) -> &ProcessIndex {
        self.index
            .get_or_init(|| ProcessIndex::build(&self.processes))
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

    /// Privileged or system-protected PIDs where the OS denied part of process
    /// inspection (SIP-restricted Apple system agents on macOS, or
    /// kernel-restricted non-dumpable/setuid/capability-bearing processes on
    /// Linux) while remaining readable metadata and arguments were still checked.
    pub fn restricted_system_pids(&self) -> &[u32] {
        &self.restricted_system_pids
    }

    /// Whether this snapshot is still within `ttl` of capture time.
    pub fn is_fresh(&self, ttl: Duration) -> bool {
        self.captured_at.elapsed() <= ttl
    }

    /// Find processes holding `target` by literal path match (exe, cwd, fd, mapping, argument).
    pub fn holders_for_path(&self, target: &Path) -> Vec<ProcessHolder> {
        self.holders_for_targets(&[target], &[])
    }

    /// Find processes holding any path in `targets` by literal path match,
    /// deduplicating holders across targets in a single index lookup pass.
    pub fn holders_for_paths(&self, targets: &[&Path]) -> Vec<ProcessHolder> {
        self.holders_for_targets(targets, &[])
    }

    /// Find processes holding `target` by literal path match OR matching any exact
    /// owner executable basename in `blocking_exe_names` (used for running browsers).
    pub fn holders_for_target(
        &self,
        target: &Path,
        blocking_exe_names: &[&str],
    ) -> Vec<ProcessHolder> {
        self.holders_for_targets(&[target], blocking_exe_names)
    }

    fn holders_for_targets(
        &self,
        targets: &[&Path],
        blocking_exe_names: &[&str],
    ) -> Vec<ProcessHolder> {
        let index = self.index();
        let mut matches: Vec<IndexedHolder> = Vec::new();

        for name in blocking_exe_names {
            if let Some(proc_indices) = index.exe_names.get(*name) {
                for &proc_idx in proc_indices {
                    matches.push(IndexedHolder {
                        proc_idx,
                        kind_rank: RANK_OWNER,
                        item_idx: 0,
                    });
                }
            }
        }

        let mut lookup_targets: Vec<PathBuf> = Vec::with_capacity(targets.len() * 2);
        for target in targets {
            let lex = normalize_lexical(target);
            let phys = resolve_physical_best_effort(&lex);
            if phys != lex {
                lookup_targets.push(phys);
            }
            lookup_targets.push(lex);
        }
        lookup_targets.sort();
        lookup_targets.dedup();

        let mut last_prefix: Option<&Path> = None;
        for target in &lookup_targets {
            if last_prefix.is_some_and(|prefix| target.starts_with(prefix)) {
                continue;
            }
            last_prefix = Some(target.as_path());
            let start = index
                .path_entries
                .partition_point(|(p, _)| p.as_path() < target.as_path());
            for (path, entries) in &index.path_entries[start..] {
                if !path.starts_with(target) {
                    break;
                }
                matches.extend_from_slice(entries);
            }
        }

        if matches.is_empty() {
            return Vec::new();
        }

        matches.sort_unstable();
        matches.dedup_by_key(|h| (h.proc_idx, h.kind_rank));

        let mut holders = Vec::with_capacity(matches.len());
        for entry in matches {
            let proc_rec = &self.processes[entry.proc_idx];
            let (kind, detail) = match entry.kind_rank {
                RANK_OWNER => {
                    let name = proc_rec
                        .exe
                        .as_deref()
                        .and_then(|e| e.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_string();
                    (HolderKind::OwnerProcess, name)
                }
                RANK_EXECUTABLE => (
                    HolderKind::Executable,
                    proc_rec
                        .exe
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                ),
                RANK_CWD => (
                    HolderKind::Cwd,
                    proc_rec
                        .cwd
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                ),
                RANK_OPEN_FD => (
                    HolderKind::OpenFd,
                    proc_rec.open_fds[entry.item_idx].display().to_string(),
                ),
                RANK_MAPPING => (
                    HolderKind::Mapping,
                    proc_rec.mappings[entry.item_idx].display().to_string(),
                ),
                _ => (
                    HolderKind::Argument,
                    index.arg_candidates[entry.item_idx].display().to_string(),
                ),
            };
            holders.push(ProcessHolder {
                pid: proc_rec.pid,
                kind,
                detail,
            });
        }

        holders
    }
}
