use super::*;

pub fn open_dir_nofollow_raw(parent: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    loop {
        // SAFETY: `parent` is a valid borrowed dir fd and `name` is a valid NUL-terminated C string.
        let raw_fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if raw_fd >= 0 {
            // SAFETY: `openat` returned a newly allocated, owned file descriptor.
            return Ok(unsafe { OwnedFd::from_raw_fd(raw_fd) });
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(err);
    }
}

pub fn open_dir_at_nofollow(
    parent: BorrowedFd<'_>,
    name: &CStr,
    display_path: &Path,
) -> Result<OwnedFd, PathSafetyError> {
    match open_dir_nofollow_raw(parent, name) {
        Ok(fd) => Ok(fd),
        Err(err) => {
            let is_symlink = err.raw_os_error() == Some(libc::ELOOP)
                || (err.raw_os_error() == Some(libc::ENOTDIR)
                    && fstatat_nofollow(parent, name, display_path)
                        .is_ok_and(|stat| stat.is_symlink()));
            if is_symlink {
                return Err(PathSafetyError::new(
                    PathErrorKind::SymlinkEncountered,
                    display_path,
                    format!(
                        "coffee: refused to follow symlink at `{}`; rerun discovery after inspecting the path",
                        display_path.display()
                    ),
                ));
            }
            Err(PathSafetyError::io(display_path, err, "open directory"))
        }
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

#[cfg(target_os = "linux")]
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
#[cfg(target_os = "linux")]
const RESOLVE_BENEATH: u64 = 0x08;

/// On Linux, attempt `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`.
/// Returns `Ok(None)` only when the kernel reports `ENOSYS`, allowing fallback
/// to component-by-component `openat(..., O_NOFOLLOW | O_DIRECTORY)`.
#[cfg(target_os = "linux")]
fn try_openat2_dir_beneath(
    dir: BorrowedFd<'_>,
    relative: &Path,
    display_path: &Path,
) -> Result<Option<OwnedFd>, PathSafetyError> {
    let c_rel = CString::new(relative.as_os_str().as_bytes()).map_err(|_| {
        PathSafetyError::new(
            PathErrorKind::InvalidPath,
            display_path,
            "coffee: relative path contains an interior NUL byte",
        )
    })?;
    let how = OpenHow {
        flags: (libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS,
    };
    let mut retries = 0u32;
    let err = loop {
        // SAFETY: `dir` is valid, `c_rel` is NUL-terminated, and `how` matches Linux's `struct open_how`.
        let raw_fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                dir.as_raw_fd(),
                c_rel.as_ptr(),
                std::ptr::addr_of!(how),
                std::mem::size_of::<OpenHow>(),
            )
        };
        if raw_fd >= 0 {
            // SAFETY: `openat2` succeeded and returned a new fd.
            return Ok(Some(unsafe { OwnedFd::from_raw_fd(raw_fd as i32) }));
        }
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::EINTR) | Some(libc::EAGAIN)) && retries < 8 {
            retries += 1;
            continue;
        }
        break err;
    };
    match err.raw_os_error() {
        Some(libc::ENOSYS) | Some(libc::EPERM) | Some(libc::EOPNOTSUPP) | Some(libc::ENOTDIR) => {
            // Fall back to the component-by-component walker so ENOTDIR on a
            // symlink (and unsupported/blocked openat2) is classified via fstatat.
            Ok(None)
        }
        Some(libc::ELOOP) => Err(PathSafetyError::new(
            PathErrorKind::SymlinkEncountered,
            display_path,
            format!(
                "coffee: refused to follow symlink while resolving `{}`",
                display_path.display()
            ),
        )),
        Some(libc::EXDEV) => Err(PathSafetyError::new(
            PathErrorKind::InvalidPath,
            display_path,
            format!(
                "coffee: path `{}` escaped its allowed root",
                display_path.display()
            ),
        )),
        _ => Err(PathSafetyError::io(
            display_path,
            err,
            "open directory beneath root",
        )),
    }
}

/// Open a directory at `root` without following any symlink component along the way.
pub fn open_root_no_follow(root: &Path) -> Result<OwnedFd, PathSafetyError> {
    let parts = split_absolute_components(root)?;
    let slash = CString::new("/").expect("static slash");
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let raw_root = loop {
        // SAFETY: opening `/` with constant valid C string.
        let fd = unsafe { libc::open(slash.as_ptr(), flags) };
        if fd >= 0 {
            break fd;
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(PathSafetyError::io(
            Path::new("/"),
            err,
            "open root directory",
        ));
    };
    // SAFETY: `open` returned a newly allocated fd.
    let mut current = unsafe { OwnedFd::from_raw_fd(raw_root) };
    let mut walked = PathBuf::from("/");
    for part in parts {
        walked.push(OsStr::from_bytes(part.as_bytes()));
        current = open_dir_at_nofollow(current.as_fd(), &part, &walked)?;
    }
    Ok(current)
}

/// Resolve a relative directory strictly beneath `root_fd` without following symlinks.
pub fn open_dir_beneath_no_follow(
    root_fd: BorrowedFd<'_>,
    root_display: &Path,
    relative: &Path,
) -> Result<OwnedFd, PathSafetyError> {
    let parts = validate_relative_components(relative)?;
    let full = root_display.join(relative);

    #[cfg(target_os = "linux")]
    if let Some(fd) = try_openat2_dir_beneath(root_fd, relative, &full)? {
        return Ok(fd);
    }

    let mut walked = root_display.to_path_buf();
    let mut current: Option<OwnedFd> = None;
    for part in parts {
        walked.push(OsStr::from_bytes(part.as_bytes()));
        let parent = current.as_ref().map(OwnedFd::as_fd).unwrap_or(root_fd);
        current = Some(open_dir_at_nofollow(parent, &part, &walked)?);
    }
    current.ok_or_else(|| {
        PathSafetyError::new(
            PathErrorKind::InvalidPath,
            full,
            "coffee: relative directory path was empty",
        )
    })
}

/// Duplicate a borrowed fd into an `OwnedFd` with `O_CLOEXEC`.
fn dup_fd(fd: BorrowedFd<'_>, display_path: &Path) -> Result<OwnedFd, PathSafetyError> {
    // SAFETY: `fd` is valid for the duration of this borrow.
    let raw = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if raw < 0 {
        return Err(PathSafetyError::io(
            display_path,
            io::Error::last_os_error(),
            "duplicate directory descriptor",
        ));
    }
    // SAFETY: `fcntl(F_DUPFD_CLOEXEC)` returned a new owned fd.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

/// Capture `fstat` metadata from an open file descriptor.
pub fn fstat_fd(fd: BorrowedFd<'_>, display_path: &Path) -> Result<EntryStat, PathSafetyError> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is valid and `stat` is a writable `libc::stat` buffer.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) };
    if rc < 0 {
        return Err(PathSafetyError::io(
            display_path,
            io::Error::last_os_error(),
            "stat open descriptor",
        ));
    }
    // SAFETY: `fstat` succeeded and initialized `stat`.
    Ok(EntryStat::from_raw(unsafe { &*stat.as_ptr() }))
}

/// Capture `fstatat(..., AT_SYMLINK_NOFOLLOW)` metadata for a direct child of `dir_fd`.
pub fn fstatat_nofollow(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    display_path: &Path,
) -> Result<EntryStat, PathSafetyError> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir_fd` is valid, `name` is NUL-terminated, and `stat` is writable.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc < 0 {
        return Err(PathSafetyError::io(
            display_path,
            io::Error::last_os_error(),
            "inspect entry metadata",
        ));
    }
    // SAFETY: `fstatat` succeeded and initialized `stat`.
    Ok(EntryStat::from_raw(unsafe { &*stat.as_ptr() }))
}

/// Capture `lstat` metadata for a path without following a final symlink.
pub fn capture_identity(path: &Path) -> Result<EntryStat, PathSafetyError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        PathSafetyError::new(
            PathErrorKind::InvalidPath,
            path,
            "coffee: path contains an interior NUL byte",
        )
    })?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `stat` is writable.
    let rc = unsafe { libc::lstat(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc < 0 {
        return Err(PathSafetyError::io(
            path,
            io::Error::last_os_error(),
            "stat path",
        ));
    }
    // SAFETY: `lstat` succeeded and initialized `stat`.
    Ok(EntryStat::from_raw(unsafe { &*stat.as_ptr() }))
}

/// Read a symlink target relative to `dir_fd` without following the symlink.
pub fn readlinkat_os(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    display_path: &Path,
) -> Result<PathBuf, PathSafetyError> {
    let mut buf = vec![0u8; 256];
    loop {
        // SAFETY: `dir_fd` is valid, `name` is NUL-terminated, and `buf` is writable for `buf.len()` bytes.
        let n = unsafe {
            libc::readlinkat(
                dir_fd.as_raw_fd(),
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        };
        if n < 0 {
            return Err(PathSafetyError::io(
                display_path,
                io::Error::last_os_error(),
                "read symlink target",
            ));
        }
        let written = n as usize;
        if written < buf.len() {
            buf.truncate(written);
            return Ok(PathBuf::from(OsString::from_vec(buf)));
        }
        if buf.len() >= 1024 * 1024 {
            return Err(PathSafetyError::new(
                PathErrorKind::Io,
                display_path,
                format!(
                    "coffee: symlink target at `{}` exceeded maximum buffer size",
                    display_path.display()
                ),
            ));
        }
        buf.resize(buf.len() * 2, 0);
    }
}

/// Check whether `dir_fd` resides on a case-sensitive volume.
///
/// Returns `Some(true)` for case-sensitive, `Some(false)` for case-insensitive,
/// or `None` when the OS/filesystem cannot determine case behavior. Callers
/// fail closed (treat `None` as case-insensitive).
pub fn volume_case_sensitive(dir_fd: BorrowedFd<'_>) -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `dir_fd` is a valid open descriptor.
        let val = unsafe { libc::fpathconf(dir_fd.as_raw_fd(), libc::_PC_CASE_SENSITIVE) };
        match val {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = dir_fd;
        None
    }
}

/// Determine case sensitivity for a path by opening it without following symlinks.
/// Returns `None` if opening or probing fails (callers treat `None` as case-insensitive).
pub fn path_case_sensitive(path: &Path) -> Option<bool> {
    let fd = open_root_no_follow(path).ok()?;
    volume_case_sensitive(fd.as_fd())
}

/// The approved target must still have its original metadata. Only ancestors
/// can change as their other children are removed by earlier actions.
pub fn verify_identity(
    expected: &FileIdentity,
    observed: &EntryStat,
    display_path: &Path,
) -> Result<(), PathSafetyError> {
    if !expected.matches_exact(&observed.identity) {
        return Err(PathSafetyError::new(
            PathErrorKind::IdentityMismatch,
            display_path,
            format!(
                "coffee: `{}` changed since planning; skipping removal — rerun discovery to build a fresh plan",
                display_path.display()
            ),
        ));
    }
    Ok(())
}

/// Resolve `(parent_fd, leaf_cstr)` strictly beneath `root_fd` without following symlinks.
pub fn open_parent_and_leaf(
    root_fd: BorrowedFd<'_>,
    root_display: &Path,
    relative: &Path,
) -> Result<(Option<OwnedFd>, CString, PathBuf), PathSafetyError> {
    let mut parts = validate_relative_components(relative)?;
    let leaf = parts
        .pop()
        .expect("validate_relative_components checked non-empty");
    let mut parent_owned: Option<OwnedFd> = None;
    let mut parent_display = root_display.to_path_buf();

    if !parts.is_empty() {
        let mut parent_rel = PathBuf::new();
        for p in &parts {
            parent_rel.push(OsStr::from_bytes(p.as_bytes()));
        }
        let fd = open_dir_beneath_no_follow(root_fd, root_display, &parent_rel)?;
        parent_display.push(&parent_rel);
        parent_owned = Some(fd);
    }

    let target_display = parent_display.join(OsStr::from_bytes(leaf.as_bytes()));
    Ok((parent_owned, leaf, target_display))
}

/// Read all child entry names (excluding `.` and `..`) from a pinned directory fd.
pub fn read_dir_entries(
    dir_fd: BorrowedFd<'_>,
    display_path: &Path,
) -> Result<Vec<CString>, PathSafetyError> {
    let duped = dup_fd(dir_fd, display_path)?;
    // SAFETY: `duped` is an exclusively owned valid directory fd.
    let raw_dir = unsafe { libc::fdopendir(duped.as_raw_fd()) };
    if raw_dir.is_null() {
        return Err(PathSafetyError::io(
            display_path,
            io::Error::last_os_error(),
            "open directory stream",
        ));
    }
    // `fdopendir` now owns the duplicated fd; prevent `OwnedFd::drop` from double-closing it.
    std::mem::forget(duped);

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` came from `fdopendir` and is closed exactly once here.
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let guard = DirGuard(raw_dir);
    // Reset the duplicated descriptor's directory offset so a second pass over the
    // same pinned `dir_fd` (for example delete after preflight) reads from entry 0.
    // SAFETY: `guard.0` is a valid open `DIR*`.
    unsafe {
        libc::rewinddir(guard.0);
    }

    let mut names = Vec::new();
    loop {
        clear_errno();
        // SAFETY: `guard.0` is a valid open `DIR*`.
        let entry = unsafe { libc::readdir(guard.0) };
        if entry.is_null() {
            let err = io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != 0 {
                return Err(PathSafetyError::io(
                    display_path,
                    err,
                    "read directory entry",
                ));
            }
            break;
        }
        // SAFETY: `entry` is non-null and `d_name` is a NUL-terminated C string.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(name.to_owned());
    }
    names.sort();
    Ok(names)
}

pub fn clear_errno() {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    unsafe {
        *libc::__error() = 0;
    }
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location() = 0;
    }
    #[cfg(any(target_os = "openbsd", target_os = "netbsd"))]
    unsafe {
        *libc::__errno() = 0;
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "linux",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        // Best effort on other unixes.
    }
}
