use super::*;

pub(super) fn inspect_args(pid: libc::c_int) -> Result<Vec<String>, ProcessProbeError> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut buf = Vec::new();
    let mut size: libc::size_t = 0;
    let mut got_ok = false;

    for _ in 0..4 {
        size = 0;
        // SAFETY: NULL output buffer queries the required size for `KERN_PROCARGS2`.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || !(4..=1024 * 1024).contains(&size) {
            return Err(ProcessProbeError::io("unavailable process arguments"));
        }
        let alloc = size.saturating_add(256).min(1024 * 1024);
        buf.resize(alloc, 0);
        size = alloc;
        // SAFETY: `buf` is writable for `size` bytes.
        let rc = unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 && size >= 4 {
            got_ok = true;
            break;
        }
        if io::Error::last_os_error().raw_os_error() != Some(libc::ENOMEM) {
            return Err(ProcessProbeError::io("unavailable process arguments"));
        }
    }
    if !got_ok {
        return Err(ProcessProbeError::io("unavailable process arguments"));
    }
    buf.truncate(size);
    let argc = i32::from_ne_bytes(buf[..4].try_into().unwrap());
    if argc < 0 {
        return Err(ProcessProbeError::io("invalid process argument count"));
    }
    let args = parse_kern_procargs2(&buf);
    if args.len() != argc as usize {
        return Err(ProcessProbeError::io("truncated process arguments"));
    }
    Ok(args)
}

pub(in crate::safety::process) fn parse_kern_procargs2(buf: &[u8]) -> Vec<String> {
    if buf.len() < 4 {
        return Vec::new();
    }
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if argc <= 0 {
        return Vec::new();
    }
    let mut pos = 4usize;
    // Skip saved exec_path string.
    while pos < buf.len() && buf[pos] != 0 {
        pos += 1;
    }
    // Skip trailing NUL padding between exec_path and argv[0].
    while pos < buf.len() && buf[pos] == 0 {
        pos += 1;
    }
    let mut args = Vec::with_capacity((argc as usize).min(256));
    for _ in 0..argc {
        if pos >= buf.len() {
            break;
        }
        let start = pos;
        while pos < buf.len() && buf[pos] != 0 {
            pos += 1;
        }
        let slice = &buf[start..pos];
        args.push(String::from_utf8_lossy(slice).into_owned());
        pos += 1;
    }
    args
}
