use super::*;

pub(super) fn inspect_open_fds(
    pid: libc::c_int,
    is_system_agent: bool,
    fd_buf: &mut Vec<u8>,
    deadline: Instant,
    timeout: Duration,
) -> Result<(Vec<PathBuf>, bool), ProcessProbeError> {
    clear_errno();
    // SAFETY: NULL buffer returns required byte size.
    let needed = unsafe { proc_pidinfo(pid, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed == 0 && io::Error::last_os_error().raw_os_error() == Some(0) {
        return Ok((Vec::new(), false));
    }
    if needed <= 0 {
        return Err(ProcessProbeError::io("cannot size descriptor inventory"));
    }
    let max_bytes = MAX_FDS_PER_PID * SIZE_PROC_FDINFO;
    let mut alloc_bytes = (needed as usize)
        .saturating_add(16 * SIZE_PROC_FDINFO)
        .min(max_bytes);
    let got = loop {
        if fd_buf.len() < alloc_bytes {
            fd_buf.resize(alloc_bytes, 0);
        }
        clear_errno();
        // SAFETY: `fd_buf` is writable for `alloc_bytes` bytes.
        let rc = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDLISTFDS,
                0,
                fd_buf.as_mut_ptr().cast(),
                alloc_bytes as libc::c_int,
            )
        };
        if rc <= 0 || !(rc as usize).is_multiple_of(SIZE_PROC_FDINFO) {
            return Err(ProcessProbeError::io("incomplete descriptor inventory"));
        }
        if (rc as usize) < alloc_bytes {
            break rc as usize;
        }
        if alloc_bytes >= max_bytes {
            return Err(ProcessProbeError::io("incomplete descriptor inventory"));
        }
        alloc_bytes = alloc_bytes.saturating_mul(2).min(max_bytes);
    };

    let count = got / SIZE_PROC_FDINFO;
    let mut seen = BTreeSet::new();
    let mut restricted_fd = false;
    let mut info_buf = [0u8; SIZE_VNODE_FDINFO_WITH_PATH];

    for i in 0..count {
        if i % 64 == 0 && Instant::now() >= deadline {
            return Err(ProcessProbeError::timeout(timeout));
        }
        let base = i * SIZE_PROC_FDINFO;
        let fd = i32::from_ne_bytes(
            fd_buf[base + OFFSET_PROC_FD..base + OFFSET_PROC_FD + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        let fdtype = u32::from_ne_bytes(
            fd_buf[base + OFFSET_PROC_FDTYPE..base + OFFSET_PROC_FDTYPE + 4]
                .try_into()
                .unwrap_or([0; 4]),
        );
        if fdtype != PROX_FDTYPE_VNODE {
            continue;
        }
        clear_errno();
        // SAFETY: `info_buf` matches `sizeof(struct vnode_fdinfowithpath)`.
        let rc = unsafe {
            proc_pidfdinfo(
                pid,
                fd,
                PROC_PIDFDVNODEPATHINFO,
                info_buf.as_mut_ptr().cast(),
                SIZE_VNODE_FDINFO_WITH_PATH as libc::c_int,
            )
        };
        if rc != SIZE_VNODE_FDINFO_WITH_PATH as libc::c_int {
            // A descriptor can close between the list and the lookup.
            let err = io::Error::last_os_error();
            if rc <= 0 && matches!(err.raw_os_error(), Some(libc::EBADF) | Some(libc::ENOENT)) {
                continue;
            }
            // SIP-protected Apple system agents deny `proc_pidfdinfo` even
            // to `lsof`; record it distinctly while keeping non-Apple
            // processes strictly fail-closed.
            if is_system_agent
                && rc <= 0
                && matches!(err.raw_os_error(), Some(libc::EPERM) | Some(libc::EACCES))
            {
                restricted_fd = true;
                continue;
            }
            return Err(ProcessProbeError::io(format!(
                "incomplete descriptor path: {err}"
            )));
        } else {
            if let Some(path) =
                read_cstr_path(&info_buf[OFFSET_PVIP_PATH..OFFSET_PVIP_PATH + MAXPATHLEN])
            {
                seen.insert(path);
            }
        }
    }
    Ok((seen.into_iter().collect(), restricted_fd))
}

pub(super) fn inspect_mappings(
    pid: libc::c_int,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<PathBuf>, ProcessProbeError> {
    let mut seen = BTreeSet::new();
    let mut addr: u64 = 0;
    let mut buf = [0u8; SIZE_PROC_REGIONWITHPATHINFO];

    for i in 0..MAX_REGIONS_PER_PID {
        if i % 64 == 0 && Instant::now() >= deadline {
            return Err(ProcessProbeError::timeout(timeout));
        }
        clear_errno();
        // SAFETY: `buf` matches `sizeof(struct proc_regionwithpathinfo)`.
        let rc = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDREGIONPATHINFO,
                addr,
                buf.as_mut_ptr().cast(),
                SIZE_PROC_REGIONWITHPATHINFO as libc::c_int,
            )
        };
        if rc != SIZE_PROC_REGIONWITHPATHINFO as libc::c_int {
            // Darwin reports EINVAL after the last mapped region.
            let err = io::Error::last_os_error();
            if rc == 0 && addr > 0 && err.raw_os_error() == Some(libc::EINVAL) {
                return Ok(seen.into_iter().collect());
            }
            return Err(ProcessProbeError::io(format!(
                "incomplete memory map: {err}"
            )));
        }
        let region_addr = u64::from_ne_bytes(
            buf[OFFSET_PRP_ADDRESS..OFFSET_PRP_ADDRESS + 8]
                .try_into()
                .unwrap_or([0; 8]),
        );
        let region_size = u64::from_ne_bytes(
            buf[OFFSET_PRP_SIZE..OFFSET_PRP_SIZE + 8]
                .try_into()
                .unwrap_or([0; 8]),
        );
        if let Some(path) =
            read_cstr_path(&buf[OFFSET_PRP_VIP_PATH..OFFSET_PRP_VIP_PATH + MAXPATHLEN])
        {
            seen.insert(path);
        }
        let Some(next) = region_addr.checked_add(region_size) else {
            return Ok(seen.into_iter().collect());
        };
        if next <= addr {
            break;
        }
        addr = next;
    }
    Err(ProcessProbeError::io(
        "memory map traversal stalled or exceeded the limit",
    ))
}
