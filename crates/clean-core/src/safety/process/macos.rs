use super::*;
use std::io;

const PROC_UID_ONLY: u32 = 4;
const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
const PROC_PIDLISTFDS: libc::c_int = 1;
const PROC_PIDVNODEPATHINFO: libc::c_int = 9;
const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
const PROX_FDTYPE_VNODE: u32 = 1;

const SIZE_PROC_FDINFO: usize = 8;
const OFFSET_PROC_FD: usize = 0;
const OFFSET_PROC_FDTYPE: usize = 4;

const SIZE_PROC_VNODEPATHINFO: usize = 2352;
const OFFSET_PVI_CDIR_PATH: usize = 152;
const MAXPATHLEN: usize = 1024;

const SIZE_VNODE_FDINFO_WITH_PATH: usize = 1200;
const OFFSET_PVIP_PATH: usize = 176;

const SIZE_PROC_REGIONWITHPATHINFO: usize = 1272;
const OFFSET_PRP_ADDRESS: usize = 80;
const OFFSET_PRP_SIZE: usize = 88;
const OFFSET_PRP_VIP_PATH: usize = 248;

const MAX_REGIONS_PER_PID: usize = 262_144;
const MAX_FDS_PER_PID: usize = 65_536;

extern "C" {
    fn proc_listpids(
        kind: u32,
        typeinfo: u32,
        buffer: *mut libc::c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
    fn proc_pidpath(pid: libc::c_int, buffer: *mut libc::c_void, buffersize: u32) -> libc::c_int;
    fn proc_pidinfo(
        pid: libc::c_int,
        flavor: libc::c_int,
        arg: u64,
        buffer: *mut libc::c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
    fn proc_pidfdinfo(
        pid: libc::c_int,
        fd: libc::c_int,
        flavor: libc::c_int,
        buffer: *mut libc::c_void,
        buffersize: libc::c_int,
    ) -> libc::c_int;
}

pub(super) fn is_apple_system_agent(exe: Option<&Path>) -> bool {
    use std::path::Component;
    let Some(path) = exe else {
        return false;
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    path.starts_with("/System/Library") || path.starts_with("/usr/libexec")
}

pub(super) fn probe_macos(
    uid: u32,
    self_pid: u32,
    deadline: Instant,
    timeout: Duration,
) -> Result<ProcessSnapshot, ProcessProbeError> {
    let pids = list_user_pids(uid)?;
    let mut records = Vec::with_capacity(pids.len());
    let mut exe_buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
    let mut fd_buf = Vec::new();
    let mut unreadable_pids = Vec::new();
    let mut restricted_system_pids = Vec::new();

    for pid in pids {
        if Instant::now() >= deadline {
            return Err(ProcessProbeError::timeout(timeout));
        }
        if pid <= 0 || pid as u32 == self_pid {
            continue;
        }
        match inspect_pid(pid, &mut exe_buf, &mut fd_buf, deadline, timeout) {
            Ok(Some((rec, restricted_fd))) => {
                if restricted_fd {
                    restricted_system_pids.push(rec.pid);
                }
                records.push(rec);
            }
            Ok(None) => {
                // Process exited mid-scan.
            }
            Err(err) if err.kind == ProcessProbeErrorKind::Timeout => return Err(err),
            // The process may have exited while its descriptors were read.
            Err(_)
                if unsafe { libc::kill(pid, 0) } != 0
                    && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) =>
            {
                continue
            }
            Err(_) => {
                unreadable_pids.push(pid as u32);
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

use crate::safety::path::clear_errno;

fn list_user_pids(uid: u32) -> Result<Vec<libc::c_int>, ProcessProbeError> {
    // Query required buffer size first.
    clear_errno();
    // SAFETY: NULL buffer asks libproc for the required byte count.
    let needed = unsafe { proc_listpids(PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        let err = io::Error::last_os_error();
        return Err(ProcessProbeError::io(format!(
            "proc_listpids failed: {err}"
        )));
    }

    let mut capacity = (needed as usize / std::mem::size_of::<libc::c_int>()).saturating_add(64);
    loop {
        let mut buf = vec![0 as libc::c_int; capacity];
        let byte_len = libc::c_int::try_from(buf.len() * std::mem::size_of::<libc::c_int>())
            .unwrap_or(libc::c_int::MAX);
        clear_errno();
        // SAFETY: `buf` is a writable slice of `byte_len` bytes.
        let got = unsafe { proc_listpids(PROC_UID_ONLY, uid, buf.as_mut_ptr().cast(), byte_len) };
        if got <= 0 {
            let err = io::Error::last_os_error();
            return Err(ProcessProbeError::io(format!(
                "proc_listpids failed: {err}"
            )));
        }
        let count = got as usize / std::mem::size_of::<libc::c_int>();
        if count < buf.len() {
            buf.truncate(count);
            return Ok(buf);
        }
        if capacity >= 65_536 {
            return Err(ProcessProbeError::io("truncated process list"));
        }
        capacity *= 2;
    }
}

fn inspect_pid(
    pid: libc::c_int,
    exe_buf: &mut [u8],
    fd_buf: &mut Vec<u8>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Option<(ProcessRecord, bool)>, ProcessProbeError> {
    clear_errno();
    // SAFETY: `exe_buf` is writable for `exe_buf.len()` bytes.
    let exe_len = unsafe { proc_pidpath(pid, exe_buf.as_mut_ptr().cast(), exe_buf.len() as u32) };
    let exe = if exe_len > 0 {
        read_cstr_path(&exe_buf[..exe_len as usize])
    } else {
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::ESRCH) => return Ok(None),
            // Upgraded or unlinked executables can return ENOENT while
            // the process is still live; keep inspecting cwd/fds/maps/args.
            Some(libc::ENOENT) => None,
            Some(libc::EPERM) | Some(libc::EACCES) => {
                return Err(ProcessProbeError::permission(format!(
                    "proc_pidpath({pid}): {err}"
                )));
            }
            _ => return Err(ProcessProbeError::io(format!("proc_pidpath: {err}"))),
        }
    };

    let mut vpi_buf = [0u8; SIZE_PROC_VNODEPATHINFO];
    clear_errno();
    // SAFETY: buffer matches `sizeof(struct proc_vnodepathinfo)`.
    let vpi_rc = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDVNODEPATHINFO,
            0,
            vpi_buf.as_mut_ptr().cast(),
            SIZE_PROC_VNODEPATHINFO as libc::c_int,
        )
    };
    let cwd = if vpi_rc == SIZE_PROC_VNODEPATHINFO as libc::c_int {
        read_cstr_path(&vpi_buf[OFFSET_PVI_CDIR_PATH..OFFSET_PVI_CDIR_PATH + MAXPATHLEN])
    } else if vpi_rc <= 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(None);
        }
        return Err(ProcessProbeError::io(format!("proc_pidinfo cwd: {err}")));
    } else {
        return Err(ProcessProbeError::io("short cwd record"));
    };

    let is_system_agent = is_apple_system_agent(exe.as_deref());
    let (open_fds, restricted_fd) =
        inspect_open_fds(pid, is_system_agent, fd_buf, deadline, timeout)?;
    let mappings = inspect_mappings(pid, deadline, timeout)?;
    let args = inspect_args(pid)?;

    Ok(Some((
        ProcessRecord {
            pid: pid as u32,
            exe,
            cwd,
            open_fds,
            mappings,
            args,
        },
        restricted_fd,
    )))
}
mod args;
mod fds;

use args::inspect_args;
#[cfg(test)]
pub(super) use args::parse_kern_procargs2;
use fds::{inspect_mappings, inspect_open_fds};

fn read_cstr_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end])))
}
