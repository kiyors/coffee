use super::*;

pub(super) fn compute_snapshot_id(
    processes: &[ProcessRecord],
    unreadable: &[u32],
    restricted_system: &[u32],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(u64::try_from(processes.len()).unwrap_or(0).to_le_bytes());
    for p in processes {
        hasher.update(p.pid.to_le_bytes());
        if let Some(ref exe) = p.exe {
            hasher.update(exe.as_os_str().as_encoded_bytes());
        }
        hasher.update(b"\0");
        if let Some(ref cwd) = p.cwd {
            hasher.update(cwd.as_os_str().as_encoded_bytes());
        }
        hasher.update(b"\0");
        hasher.update(u64::try_from(p.open_fds.len()).unwrap_or(0).to_le_bytes());
        for fd in &p.open_fds {
            hasher.update(fd.as_os_str().as_encoded_bytes());
            hasher.update(b"\0");
        }
        hasher.update(u64::try_from(p.mappings.len()).unwrap_or(0).to_le_bytes());
        for m in &p.mappings {
            hasher.update(m.as_os_str().as_encoded_bytes());
            hasher.update(b"\0");
        }
        hasher.update(u64::try_from(p.args.len()).unwrap_or(0).to_le_bytes());
        for a in &p.args {
            hasher.update(a.as_bytes());
            hasher.update(b"\0");
        }
    }
    hasher.update(u64::try_from(unreadable.len()).unwrap_or(0).to_le_bytes());
    for pid in unreadable {
        hasher.update(pid.to_le_bytes());
    }
    hasher.update(
        u64::try_from(restricted_system.len())
            .unwrap_or(0)
            .to_le_bytes(),
    );
    for pid in restricted_system {
        hasher.update(pid.to_le_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(21);
    out.push_str("proc-");
    for byte in &digest[..8] {
        use fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(super) fn path_holds_target(
    candidate: &Path,
    target_lex: &Path,
    target_phys: &Path,
    cache: &mut HashMap<PathBuf, (PathBuf, PathBuf)>,
) -> bool {
    if !candidate.is_absolute() {
        return false;
    }
    let (cand_lex, cand_phys) = match cache.get(candidate) {
        Some(pair) => pair,
        None => {
            let lex = normalize_lexical(candidate);
            let phys = resolve_physical_best_effort(&lex);
            cache.entry(candidate.to_path_buf()).or_insert((lex, phys))
        }
    };
    if is_equal_or_beneath(cand_lex, target_lex) || is_equal_or_beneath(cand_lex, target_phys) {
        return true;
    }
    cand_phys != cand_lex
        && (is_equal_or_beneath(cand_phys, target_lex)
            || is_equal_or_beneath(cand_phys, target_phys))
}

pub(super) fn is_equal_or_beneath(candidate: &Path, target: &Path) -> bool {
    candidate == target || candidate.starts_with(target)
}

/// Extract literal path candidates from a single argv entry.
///
/// Handles both standalone paths and `--option=/path` values. Relative paths
/// are resolved against the process's `cwd` when known.
pub(super) fn argument_path_candidates(arg: &str, cwd: Option<&Path>) -> Vec<PathBuf> {
    if arg.is_empty() || arg.contains('\0') || arg.contains('\n') {
        return Vec::new();
    }
    let mut raw_values = Vec::new();
    if arg.starts_with('-') {
        if let Some((_, value)) = arg.split_once('=') {
            if !value.is_empty() {
                raw_values.push(value);
            }
        } else {
            return Vec::new();
        }
    } else {
        raw_values.push(arg);
    }

    let mut out = Vec::new();
    for val in raw_values {
        let p = Path::new(val);
        if p.is_absolute() {
            out.push(normalize_lexical(p));
        } else if let Some(base) = cwd.filter(|c| c.is_absolute()) {
            out.push(normalize_lexical(&base.join(p)));
        }
    }
    out
}
