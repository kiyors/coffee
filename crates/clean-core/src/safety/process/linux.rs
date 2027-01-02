use super::*;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;

pub(super) fn probe_linux(
    uid: u32,
    self_pid: u32,
    deadline: Instant,
    timeout: Duration,
) -> Result<ProcessSnapshot, ProcessProbeError> {
    let entries = fs::read_dir("/proc")
        .map_err(|err| ProcessProbeError::io(format!("failed to read /proc: {err}")))?;
    let mut records = Vec::new();
    let mut unreadable_pids = Vec::new();
    let mut restricted_system_pids = Vec::new();

    for entry in entries {
        if Instant::now() >= deadline {
            return Err(ProcessProbeError::timeout(timeout));
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => return Err(ProcessProbeError::io(e.to_string())),
        };
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let proc_dir = entry.path();
        let st = match read_proc_status(&proc_dir) {
            Ok(Some(st)) if st.real_uid == uid || st.effective_uid == uid => {
                if st.is_zombie {
                    continue;
                }
                st
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                unreadable_pids.push(pid);
                continue;
            }
            Err(err) if err.raw_os_error() == Some(libc::ENOENT) => continue,
            Err(err) if is_permission_denied(&err) => {
                unreadable_pids.push(pid);
                continue;
            }
            Err(e) => return Err(ProcessProbeError::io(e.to_string())),
        };
        match inspect_pid(&proc_dir, pid, &st, uid, deadline, timeout) {
            Err(err) if err.kind == ProcessProbeErrorKind::Timeout => return Err(err),
            Err(_) if !proc_dir.try_exists().unwrap_or(true) => continue,
            Ok(Some((rec, restricted))) => {
                if restricted {
                    restricted_system_pids.push(rec.pid);
                }
                records.push(rec);
            }
            Ok(None) => {}
            Err(_) => {
                unreadable_pids.push(pid);
            }
        }
    }

    Ok(ProcessSnapshot::from_records_with_details(
        records,
        unreadable_pids,
        restricted_system_pids,
        Instant::now(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProcStatus {
    pub(super) real_uid: u32,
    pub(super) effective_uid: u32,
    pub(super) real_gid: u32,
    pub(super) effective_gid: u32,
    pub(super) has_cap_eff: bool,
    pub(super) is_zombie: bool,
}

fn is_permission_denied(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM))
}

pub(super) fn is_kernel_restricted(st: &ProcStatus, caller_uid: u32, entry_path: &Path) -> bool {
    if st.effective_uid != st.real_uid || st.effective_gid != st.real_gid || st.has_cap_eff {
        return true;
    }
    // Linux marks non-dumpable / privilege-dropped /proc entries (e.g. `(sd-pam)`)
    // as owned by root even when `Uid:`/`CapEff:` match the user.
    caller_uid != 0
        && fs::symlink_metadata(entry_path)
            .map(|m| m.uid() == 0)
            .unwrap_or(false)
}

pub(super) fn parse_proc_status(status: &str) -> Option<ProcStatus> {
    let mut real_uid = None;
    let mut effective_uid = None;
    let mut real_gid = None;
    let mut effective_gid = None;
    let mut has_cap_eff = false;
    let mut is_zombie = false;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut cols = rest.split_whitespace();
            real_uid = cols.next().and_then(|s| s.parse::<u32>().ok());
            effective_uid = cols.next().and_then(|s| s.parse::<u32>().ok()).or(real_uid);
        } else if let Some(rest) = line.strip_prefix("Gid:") {
            let mut cols = rest.split_whitespace();
            real_gid = cols.next().and_then(|s| s.parse::<u32>().ok());
            effective_gid = cols.next().and_then(|s| s.parse::<u32>().ok()).or(real_gid);
        } else if let Some(rest) = line.strip_prefix("CapEff:") {
            has_cap_eff = rest
                .trim()
                .bytes()
                .any(|b| b.is_ascii_hexdigit() && b != b'0');
        } else if let Some(rest) = line.strip_prefix("State:") {
            is_zombie = rest.split_whitespace().next() == Some("Z");
        }
    }
    let real_uid = real_uid?;
    let effective_uid = effective_uid.unwrap_or(real_uid);
    let real_gid = real_gid.unwrap_or(0);
    let effective_gid = effective_gid.unwrap_or(real_gid);
    Some(ProcStatus {
        real_uid,
        effective_uid,
        real_gid,
        effective_gid,
        has_cap_eff,
        is_zombie,
    })
}

fn read_proc_status(proc_dir: &Path) -> io::Result<Option<ProcStatus>> {
    let status = fs::read_to_string(proc_dir.join("status"))?;
    Ok(parse_proc_status(&status))
}

fn inspect_pid(
    proc_dir: &Path,
    pid: u32,
    st: &ProcStatus,
    caller_uid: u32,
    deadline: Instant,
    timeout: Duration,
) -> Result<Option<(ProcessRecord, bool)>, ProcessProbeError> {
    let mut restricted = false;

    let exe_path = proc_dir.join("exe");
    let exe = match fs::read_link(&exe_path) {
        Ok(p) => Some(p),
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => None,
        Err(err) if is_permission_denied(&err) => {
            if is_kernel_restricted(st, caller_uid, &exe_path) {
                restricted = true;
                None
            } else {
                return Err(ProcessProbeError::permission(format!(
                    "readlink {}: {err}",
                    exe_path.display()
                )));
            }
        }
        Err(e) => return Err(ProcessProbeError::io(e.to_string())),
    };

    let cwd_path = proc_dir.join("cwd");
    let cwd = match fs::read_link(&cwd_path) {
        Ok(p) => Some(p),
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => return Ok(None),
        Err(err) if is_permission_denied(&err) => {
            if is_kernel_restricted(st, caller_uid, &cwd_path) {
                restricted = true;
                None
            } else {
                return Err(ProcessProbeError::permission(format!(
                    "readlink {}: {err}",
                    cwd_path.display()
                )));
            }
        }
        Err(e) => return Err(ProcessProbeError::io(e.to_string())),
    };

    let mut seen_fds = BTreeSet::new();
    let probe_err = |e: io::Error| ProcessProbeError::io(e.to_string());
    let fd_dir = proc_dir.join("fd");
    match fs::read_dir(&fd_dir) {
        Ok(fd_entries) => {
            for (i, fd_entry) in fd_entries.enumerate() {
                if i % 64 == 0 && Instant::now() >= deadline {
                    return Err(ProcessProbeError::timeout(timeout));
                }
                let path = match fd_entry {
                    Ok(e) => e.path(),
                    Err(e) if is_permission_denied(&e) => {
                        if is_kernel_restricted(st, caller_uid, &fd_dir) {
                            restricted = true;
                            break;
                        }
                        return Err(probe_err(e));
                    }
                    Err(e) => return Err(probe_err(e)),
                };
                match fs::read_link(&path) {
                    Ok(target) if target.is_absolute() => {
                        let bytes = target.as_os_str().as_encoded_bytes();
                        let cleaned = bytes
                            .strip_suffix(b" (deleted)")
                            .map(|b| {
                                use std::os::unix::ffi::OsStrExt;
                                PathBuf::from(std::ffi::OsStr::from_bytes(b))
                            })
                            .unwrap_or(target);
                        seen_fds.insert(cleaned);
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) if is_permission_denied(&e) => {
                        if is_kernel_restricted(st, caller_uid, &path) {
                            restricted = true;
                            continue;
                        }
                        return Err(probe_err(e));
                    }
                    Err(e) => return Err(probe_err(e)),
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if is_permission_denied(&e) => {
            if is_kernel_restricted(st, caller_uid, &fd_dir) {
                restricted = true;
            } else {
                return Err(probe_err(e));
            }
        }
        Err(e) => return Err(probe_err(e)),
    }
    let open_fds: Vec<PathBuf> = seen_fds.into_iter().collect();

    let mut seen_maps = BTreeSet::new();
    let maps_path = proc_dir.join("maps");
    match fs::read(&maps_path) {
        Ok(maps_bytes) => {
            for (i, line) in maps_bytes.split(|&b| b == b'\n').enumerate() {
                if i % 64 == 0 && Instant::now() >= deadline {
                    return Err(ProcessProbeError::timeout(timeout));
                }
                // Format: addr perms offset dev inode [pathname]
                let mut fields = line
                    .split(|&b| b == b' ' || b == b'\t')
                    .filter(|s| !s.is_empty());
                for _ in 0..5 {
                    if fields.next().is_none() {
                        break;
                    }
                }
                let Some(first_path_field) = fields.next() else {
                    continue;
                };
                if !first_path_field.starts_with(b"/") {
                    continue;
                }
                let start = first_path_field.as_ptr() as usize - line.as_ptr() as usize;
                let raw_path = line[start..].trim_ascii_end();
                let cleaned = raw_path.strip_suffix(b" (deleted)").unwrap_or(raw_path);
                if !cleaned.is_empty() {
                    use std::os::unix::ffi::OsStrExt;
                    seen_maps.insert(PathBuf::from(std::ffi::OsStr::from_bytes(cleaned)));
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if is_permission_denied(&e) => {
            if is_kernel_restricted(st, caller_uid, &maps_path) {
                restricted = true;
            } else {
                return Err(probe_err(e));
            }
        }
        Err(e) => return Err(probe_err(e)),
    }
    let mappings: Vec<PathBuf> = seen_maps.into_iter().collect();

    let cmdline_path = proc_dir.join("cmdline");
    let args = match fs::read(&cmdline_path) {
        Ok(bytes) => bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if is_permission_denied(&e) => {
            if is_kernel_restricted(st, caller_uid, &cmdline_path) {
                restricted = true;
                Vec::new()
            } else {
                return Err(probe_err(e));
            }
        }
        Err(e) => return Err(probe_err(e)),
    };

    Ok(Some((
        ProcessRecord {
            pid,
            exe,
            cwd,
            open_fds,
            mappings,
            args,
        },
        restricted,
    )))
}
