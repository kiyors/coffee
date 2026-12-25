use super::*;
use std::fs;
use std::io;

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
        match read_proc_status(&proc_dir) {
            Ok(Some(st)) if st.real_uid == uid || st.effective_uid == uid => {
                if st.is_zombie {
                    continue;
                }
            }
            Ok(Some(_)) => continue,
            Ok(None) => {
                unreadable_pids.push(pid);
                continue;
            }
            Err(err) if err.raw_os_error() == Some(libc::ENOENT) => continue,
            Err(err) if matches!(err.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) => {
                unreadable_pids.push(pid);
                continue;
            }
            Err(e) => return Err(ProcessProbeError::io(e.to_string())),
        }
        match inspect_pid(&proc_dir, pid, deadline, timeout) {
            Err(err) if err.kind == ProcessProbeErrorKind::Timeout => return Err(err),
            Err(_) if !proc_dir.try_exists().unwrap_or(true) => continue,
            Ok(Some(rec)) => records.push(rec),
            Ok(None) => {}
            Err(_) => {
                unreadable_pids.push(pid);
            }
        }
    }

    Ok(ProcessSnapshot::from_records_with_unreadable(
        records,
        unreadable_pids,
        Instant::now(),
    ))
}

struct ProcStatus {
    real_uid: u32,
    effective_uid: u32,
    is_zombie: bool,
}

fn read_proc_status(proc_dir: &Path) -> io::Result<Option<ProcStatus>> {
    let status = fs::read_to_string(proc_dir.join("status"))?;
    let mut real_uid = None;
    let mut effective_uid = None;
    let mut is_zombie = false;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut cols = rest.split_whitespace();
            real_uid = cols.next().and_then(|s| s.parse::<u32>().ok());
            effective_uid = cols.next().and_then(|s| s.parse::<u32>().ok()).or(real_uid);
        } else if let Some(rest) = line.strip_prefix("State:") {
            is_zombie = rest.split_whitespace().next() == Some("Z");
        }
    }
    match (real_uid, effective_uid) {
        (Some(real_uid), Some(effective_uid)) => Ok(Some(ProcStatus {
            real_uid,
            effective_uid,
            is_zombie,
        })),
        _ => Ok(None),
    }
}

fn inspect_pid(
    proc_dir: &Path,
    pid: u32,
    deadline: Instant,
    timeout: Duration,
) -> Result<Option<ProcessRecord>, ProcessProbeError> {
    let exe = match fs::read_link(proc_dir.join("exe")) {
        Ok(p) => Some(p),
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => None,
        Err(err) if err.raw_os_error() == Some(libc::EACCES) => {
            return Err(ProcessProbeError::permission(format!(
                "readlink {}/exe: {err}",
                proc_dir.display()
            )));
        }
        Err(e) => return Err(ProcessProbeError::io(e.to_string())),
    };

    let cwd = match fs::read_link(proc_dir.join("cwd")) {
        Ok(p) => Some(p),
        Err(err) if err.raw_os_error() == Some(libc::ENOENT) => return Ok(None),
        Err(err) if err.raw_os_error() == Some(libc::EACCES) => {
            return Err(ProcessProbeError::permission(format!(
                "readlink {}/cwd: {err}",
                proc_dir.display()
            )));
        }
        Err(e) => return Err(ProcessProbeError::io(e.to_string())),
    };

    let mut seen_fds = BTreeSet::new();
    let probe_err = |e: io::Error| ProcessProbeError::io(e.to_string());
    for (i, fd_entry) in fs::read_dir(proc_dir.join("fd"))
        .map_err(probe_err)?
        .enumerate()
    {
        if i % 64 == 0 && Instant::now() >= deadline {
            return Err(ProcessProbeError::timeout(timeout));
        }
        let path = fd_entry.map_err(probe_err)?.path();
        match fs::read_link(path) {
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
            Err(e) => return Err(probe_err(e)),
        }
    }
    let open_fds: Vec<PathBuf> = seen_fds.into_iter().collect();

    let mut seen_maps = BTreeSet::new();
    {
        let maps_bytes = fs::read(proc_dir.join("maps")).map_err(probe_err)?;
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
    let mappings: Vec<PathBuf> = seen_maps.into_iter().collect();

    let args = match fs::read(proc_dir.join("cmdline")) {
        Ok(bytes) => bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
        Err(e) => return Err(probe_err(e)),
    };

    Ok(Some(ProcessRecord {
        pid,
        exe,
        cwd,
        open_fds,
        mappings,
        args,
    }))
}
