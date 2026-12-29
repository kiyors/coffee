use super::*;

/// Reason a candidate subtree audit halted and kept the candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditViolation {
    NotOwned { path: PathBuf, uid: u32 },
    MountCrossing { path: PathBuf, dev: u64 },
    NestedRepo { path: PathBuf },
    KeyMaterial { path: PathBuf },
    AuthoredManifest { path: PathBuf },
    Dataless { path: PathBuf },
    Whitelisted { path: PathBuf, detail: String },
    NewerThanInstallRecord { path: PathBuf },
    SymlinkTarget { path: PathBuf },
    IdentityDrift { path: PathBuf },
    Timeout,
    Cancelled,
    Io(String),
}

/// Collected evidence from a passing single-pass candidate subtree audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtreeAudit {
    pub root_identity: FileIdentity,
    pub target_identity: FileIdentity,
    pub target_mtime_ns: i128,
    pub target_dev: u64,
    pub estimate: SizeEstimate,
    pub scanned_entries: u64,
}

/// Options controlling [`audit_candidate_subtree`].
pub struct AuditOptions<'a> {
    pub expected_uid: u32,
    pub whitelist: &'a Whitelist,
    pub case_sensitive: Option<bool>,
    /// When auditing `node_modules`, enforce that no non-cache file is newer than this mtime (ns).
    pub node_modules_record_mtime_ns: Option<i128>,
    pub pnpm: bool,
    pub deadline: Option<Instant>,
    pub cancel: Option<&'a AtomicBool>,
}

/// Perform a single-pass fd-relative, no-follow safety audit of a candidate directory
/// strictly beneath `root_path`.
#[allow(clippy::too_many_arguments)]
pub fn audit_candidate_subtree(
    root_path: &Path,
    relative: &Path,
    opts: &AuditOptions<'_>,
) -> Result<SubtreeAudit, AuditViolation> {
    let root_fd = open_root_no_follow(root_path).map_err(|e| AuditViolation::Io(e.message))?;
    let root_stat =
        fstat_fd(root_fd.as_fd(), root_path).map_err(|e| AuditViolation::Io(e.message))?;

    let parts =
        validate_relative_components(relative).map_err(|e| AuditViolation::Io(e.message))?;
    let target_full = root_path.join(relative);
    let (parent_owned, leaf) = if parts.len() == 1 {
        (None, parts[0].clone())
    } else {
        let mut parent_rel = PathBuf::new();
        for part in &parts[..parts.len() - 1] {
            parent_rel.push(OsStr::from_bytes(part.as_bytes()));
        }
        let fd = open_dir_beneath_no_follow(root_fd.as_fd(), root_path, &parent_rel)
            .map_err(|e| AuditViolation::Io(e.message))?;
        (Some(fd), parts[parts.len() - 1].clone())
    };
    let parent_fd = parent_owned
        .as_ref()
        .map(OwnedFd::as_fd)
        .unwrap_or(root_fd.as_fd());

    let target_stat = fstatat_nofollow(parent_fd, &leaf, &target_full)
        .map_err(|e| AuditViolation::Io(e.message))?;
    if target_stat.is_symlink() || !target_stat.is_dir() {
        return Err(AuditViolation::SymlinkTarget { path: target_full });
    }
    if target_stat.identity.dev != root_stat.identity.dev {
        return Err(AuditViolation::MountCrossing {
            path: target_full,
            dev: target_stat.identity.dev,
        });
    }
    if target_stat.uid != opts.expected_uid {
        return Err(AuditViolation::NotOwned {
            path: target_full,
            uid: target_stat.uid,
        });
    }
    if target_stat.is_dataless() {
        return Err(AuditViolation::Dataless { path: target_full });
    }
    if let Some(hit) = opts.whitelist.check(&target_full, opts.case_sensitive) {
        return Err(AuditViolation::Whitelisted {
            path: target_full,
            detail: hit.to_string(),
        });
    }

    let target_fd = open_dir_at_nofollow(parent_fd, &leaf, &target_full).map_err(|e| match e {
        AuditViolation::SymlinkTarget { .. } => AuditViolation::SymlinkTarget {
            path: target_full.clone(),
        },
        other => other,
    })?;
    let opened_stat =
        fstat_fd(target_fd.as_fd(), &target_full).map_err(|e| AuditViolation::Io(e.message))?;
    if !target_stat.identity.matches_node(&opened_stat.identity) {
        return Err(AuditViolation::IdentityDrift { path: target_full });
    }

    let mut ledger = InodeLedger::new();
    let mut estimate = SizeEstimate::default();
    let mut scanned_entries = 0u64;
    let mut seen_dirs = BTreeSet::new();
    seen_dirs.insert((opened_stat.identity.dev, opened_stat.identity.ino));

    walk_audit_dir(
        target_fd.as_fd(),
        &target_full,
        0,
        false,
        target_stat.identity.dev,
        opts,
        &mut ledger,
        &mut estimate,
        &mut scanned_entries,
        &mut seen_dirs,
    )?;

    Ok(SubtreeAudit {
        root_identity: root_stat.identity,
        target_identity: target_stat.identity,
        target_mtime_ns: target_stat.identity.mtime_ns,
        target_dev: target_stat.identity.dev,
        estimate,
        scanned_entries,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_audit_dir(
    dir_fd: BorrowedFd<'_>,
    dir_path: &Path,
    depth: usize,
    in_mtime_exempt_cache: bool,
    expected_dev: u64,
    opts: &AuditOptions<'_>,
    ledger: &mut InodeLedger,
    estimate: &mut SizeEstimate,
    scanned_entries: &mut u64,
    seen_dirs: &mut BTreeSet<(u64, u64)>,
) -> Result<(), AuditViolation> {
    if opts.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        || clean::safety::proc_exec::received_signal().is_some()
    {
        return Err(AuditViolation::Cancelled);
    }
    if opts.deadline.is_some_and(|d| Instant::now() >= d) {
        return Err(AuditViolation::Timeout);
    }

    let names = read_dir_entries_fd(dir_fd, dir_path)?;
    for name in names {
        if opts.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
            || clean::safety::proc_exec::received_signal().is_some()
        {
            return Err(AuditViolation::Cancelled);
        }
        if opts.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(AuditViolation::Timeout);
        }

        let child_os = OsStr::from_bytes(name.as_bytes());
        let child_path = dir_path.join(child_os);
        *scanned_entries = scanned_entries.saturating_add(1);

        // Nested repository check runs before everything else, even inside cache exemptions.
        if [".git", ".hg", ".svn"]
            .iter()
            .any(|v| child_os.eq_ignore_ascii_case(v))
        {
            return Err(AuditViolation::NestedRepo { path: child_path });
        }

        // Key-material check uses names only; never reads contents.
        if is_key_material_name(child_os) {
            return Err(AuditViolation::KeyMaterial { path: child_path });
        }

        // Authored manifest directly at candidate root protects the folder even if untracked.
        if depth == 0 && is_authored_root_manifest(child_os) {
            return Err(AuditViolation::AuthoredManifest { path: child_path });
        }

        if let Some(hit) = opts
            .whitelist
            .check_physical(&child_path, opts.case_sensitive)
        {
            return Err(AuditViolation::Whitelisted {
                path: child_path,
                detail: hit.to_string(),
            });
        }

        let stat: EntryStat = fstatat_nofollow(dir_fd, &name, &child_path)
            .map_err(|e| AuditViolation::Io(e.message))?;

        if stat.identity.dev != expected_dev {
            return Err(AuditViolation::MountCrossing {
                path: child_path,
                dev: stat.identity.dev,
            });
        }
        if stat.uid != opts.expected_uid {
            return Err(AuditViolation::NotOwned {
                path: child_path,
                uid: stat.uid,
            });
        }
        if stat.is_dataless() {
            return Err(AuditViolation::Dataless { path: child_path });
        }

        if stat.is_dir() && !stat.is_symlink() {
            let key = (stat.identity.dev, stat.identity.ino);
            if !seen_dirs.insert(key) {
                return Err(AuditViolation::Io(format!(
                    "coffee: detected repeated directory inode at `{}`",
                    child_path.display()
                )));
            }

            let child_exempt =
                in_mtime_exempt_cache || (depth == 0 && is_node_modules_cache_exempt_dir(child_os));
            let sub_fd = open_dir_at_nofollow(dir_fd, &name, &child_path)?;
            let sub_stat =
                fstat_fd(sub_fd.as_fd(), &child_path).map_err(|e| AuditViolation::Io(e.message))?;
            if !stat.identity.matches_node(&sub_stat.identity) {
                return Err(AuditViolation::IdentityDrift { path: child_path });
            }

            walk_audit_dir(
                sub_fd.as_fd(),
                &child_path,
                depth + 1,
                child_exempt,
                expected_dev,
                opts,
                ledger,
                estimate,
                scanned_entries,
                seen_dirs,
            )?;
        } else {
            // Check for files modified after the node_modules install record unless exempt.
            if let Some(record_mtime_ns) = opts.node_modules_record_mtime_ns {
                let is_top_ds_store =
                    depth == 0 && child_os == OsStr::new(NODE_MODULES_CACHE_EXEMPT_FILE);
                // pnpm writes this generated lock copy after .modules.yaml.
                // Package files anywhere else in the virtual store stay guarded.
                let pnpm_metadata = opts.pnpm
                    && ((depth == 1 && child_path.ends_with(".pnpm/lock.yaml"))
                        || (depth == 0 && child_os == OsStr::new(".pnpm-workspace-state-v1.json")));
                if stat.is_file()
                    && !pnpm_metadata
                    && !in_mtime_exempt_cache
                    && !is_top_ds_store
                    && stat.identity.mtime_ns > record_mtime_ns
                {
                    return Err(AuditViolation::NewerThanInstallRecord { path: child_path });
                }
            }

            ledger.record_entry(
                estimate,
                stat.identity.dev,
                stat.identity.ino,
                stat.identity.size,
                stat.allocated_bytes(),
                stat.nlink,
            );
        }
    }
    Ok(())
}

fn open_dir_at_nofollow(
    parent: BorrowedFd<'_>,
    name: &CStr,
    display_path: &Path,
) -> Result<OwnedFd, AuditViolation> {
    clean::safety::path::open_dir_at_nofollow(parent, name, display_path).map_err(|err| {
        if err.kind == clean::safety::path::PathErrorKind::SymlinkEncountered {
            AuditViolation::SymlinkTarget {
                path: display_path.to_path_buf(),
            }
        } else {
            AuditViolation::Io(err.message)
        }
    })
}

pub(crate) fn read_dir_entries_fd(
    dir_fd: BorrowedFd<'_>,
    display_path: &Path,
) -> Result<Vec<CString>, AuditViolation> {
    clean::safety::path::read_dir_entries(dir_fd, display_path)
        .map_err(|err| AuditViolation::Io(err.message))
}
