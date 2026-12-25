use super::*;

pub(super) fn measure_target_best_effort(
    parent_fd: BorrowedFd<'_>,
    leaf: &CString,
    relative: &Path,
    display_path: &Path,
    target_stat: &EntryStat,
) -> SizeEstimate {
    let mut ledger = crate::accounting::InodeLedger::new();
    match crate::safety::path::inspect_entry_at(
        parent_fd,
        leaf,
        relative,
        display_path,
        target_stat,
        &mut ledger,
    ) {
        Ok(est) => est,
        Err(_) => SizeEstimate {
            logical: target_stat.identity.size,
            allocated: target_stat.allocated_bytes(),
            files: 1,
            shared_links: u64::from(target_stat.nlink > 1),
            unknown: true,
        },
    }
}

pub(super) fn can_write_dir(dir_fd: BorrowedFd<'_>) -> bool {
    let dot = c".";
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "freebsd"))]
    let flags = libc::AT_EACCESS;
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
    let flags = 0;
    // SAFETY: `dir_fd` is valid and `dot` is NUL-terminated.
    let rc = unsafe {
        libc::faccessat(
            dir_fd.as_raw_fd(),
            dot.as_ptr(),
            libc::W_OK | libc::X_OK,
            flags,
        )
    };
    rc == 0
}

pub(super) fn ensure_and_open_trash_dir(trash_dir: &Path) -> Result<OwnedFd, TrashError> {
    match open_root_no_follow(trash_dir) {
        Ok(fd) => Ok(fd),
        Err(err) if err.kind == PathErrorKind::SymlinkEncountered => Err(TrashError::new(
            TrashErrorKind::SymlinkEncountered,
            trash_dir,
            format!(
                "coffee: Trash path `{}` traverses a symlink; refusing to move items there",
                trash_dir.display()
            ),
        )),
        Err(err) if err.kind == PathErrorKind::NotFound => {
            create_dir_0700_nofollow(trash_dir)?;
            open_root_no_follow(trash_dir).map_err(TrashError::from_path_err)
        }
        Err(err) => Err(TrashError::from_path_err(err)),
    }
}

fn create_dir_0700_nofollow(dir: &Path) -> Result<(), TrashError> {
    // Walk up only to create missing leaf Trash components (`files`/`info`, and on
    // Linux their parent `Trash` directory) relative to a verified existing parent.
    let invalid = || {
        TrashError::new(
            TrashErrorKind::InvalidPath,
            dir,
            "coffee: invalid Trash path; check HOME",
        )
    };
    let parent = dir.parent().ok_or_else(invalid)?;
    let parent_fd = match open_root_no_follow(parent) {
        Ok(fd) => fd,
        Err(err) if err.kind == PathErrorKind::NotFound => {
            if freedesktop_info_dir(dir).is_some()
                || dir.file_name() == Some(OsStr::new("info"))
                    && parent.file_name() == Some(OsStr::new("Trash"))
            {
                create_dir_0700_nofollow(parent)?;
                open_root_no_follow(parent).map_err(TrashError::from_path_err)?
            } else {
                return Err(TrashError::from_path_err(err));
            }
        }
        Err(err) => return Err(TrashError::from_path_err(err)),
    };
    let name =
        CString::new(dir.file_name().ok_or_else(invalid)?.as_bytes()).map_err(|_| invalid())?;
    // SAFETY: the parent is pinned and name is a single NUL-terminated component.
    if unsafe { libc::mkdirat(parent_fd.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::AlreadyExists {
            return Err(TrashError::new(
                TrashErrorKind::Io,
                dir,
                format!("coffee: cannot create Trash: {err}; check permissions"),
            ));
        }
    }
    Ok(())
}

pub(super) use crate::safety::path::open_parent_and_leaf;

pub(super) fn rename_collision_safe(
    src_parent_fd: BorrowedFd<'_>,
    src_leaf: &CStr,
    trash_fd: BorrowedFd<'_>,
    trash_dir: &Path,
    original_name: &OsStr,
    now: SystemTime,
    target_display: &Path,
) -> Result<OsString, TrashError> {
    let mut stamp: Option<String> = None;

    for attempt in 0..MAX_COLLISION_ATTEMPTS {
        let name = if attempt == 0 {
            original_name.to_os_string()
        } else {
            let ts = stamp.get_or_insert_with(|| format_trash_timestamp(now));
            if attempt == 1 {
                format_collision_candidate(original_name, &format!(" {ts}"))
            } else {
                let n = attempt - 1;
                format_collision_candidate(original_name, &format!(" {ts} ({n})"))
            }
        };
        let c_dest = CString::new(name.as_bytes()).map_err(|_| {
            TrashError::new(
                TrashErrorKind::InvalidPath,
                target_display,
                "coffee: Trash destination name contains an interior NUL byte",
            )
        })?;
        let dest_display = trash_dir.join(&name);

        match try_rename_excl(src_parent_fd, src_leaf, trash_fd, &c_dest) {
            Ok(()) => return Ok(name),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => continue,
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                return Err(TrashError::new(
                    TrashErrorKind::CrossVolume,
                    target_display,
                    format!(
                        "coffee: moving `{}` to Trash `{}` failed with cross-device link (EXDEV); refusing without deleting directly",
                        target_display.display(),
                        trash_dir.display()
                    ),
                ));
            }
            Err(err) if matches!(err.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) => {
                return Err(TrashError::new(
                    TrashErrorKind::PermissionDenied,
                    target_display,
                    format!(
                        "coffee: permission denied moving `{}` to Trash `{}`: {err}; use the app's installer or an administrator — coffee never runs sudo for uninstall",
                        target_display.display(),
                        trash_dir.display()
                    ),
                ));
            }
            Err(err) => {
                return Err(TrashError::new(
                    TrashErrorKind::RenameFailed,
                    target_display,
                    format!(
                        "coffee: failed to move `{}` to Trash `{}`: {err}; refusing without deleting directly",
                        target_display.display(),
                        dest_display.display()
                    ),
                ));
            }
        }
    }

    Err(TrashError::new(
        TrashErrorKind::RenameFailed,
        target_display,
        format!(
            "coffee: exhausted {MAX_COLLISION_ATTEMPTS} collision-safe Trash names for `{}`; refusing move",
            target_display.display()
        ),
    ))
}

fn try_rename_excl(
    src_parent_fd: BorrowedFd<'_>,
    src_leaf: &CStr,
    trash_fd: BorrowedFd<'_>,
    dest_leaf: &CStr,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn renameatx_np(
                fromfd: libc::c_int,
                from: *const libc::c_char,
                tofd: libc::c_int,
                to: *const libc::c_char,
                flags: libc::c_uint,
            ) -> libc::c_int;
        }
        const RENAME_EXCL: libc::c_uint = 0x0000_0004;
        // SAFETY: both fds are valid open dirs and both names are NUL-terminated.
        let rc = unsafe {
            renameatx_np(
                src_parent_fd.as_raw_fd(),
                src_leaf.as_ptr(),
                trash_fd.as_raw_fd(),
                dest_leaf.as_ptr(),
                RENAME_EXCL,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "linux")]
    {
        const RENAME_NOREPLACE: libc::c_uint = 1;
        // SAFETY: syscall `SYS_renameat2` with valid fds and NUL-terminated names.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                src_parent_fd.as_raw_fd(),
                src_leaf.as_ptr(),
                trash_fd.as_raw_fd(),
                dest_leaf.as_ptr(),
                RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (src_parent_fd, src_leaf, trash_fd, dest_leaf);
        Err(io::Error::from_raw_os_error(libc::ENOTSUP))
    }
}

pub(super) fn write_trashinfo(
    info_dir: &Path,
    dest_name: &OsStr,
    original_path: &Path,
    now: SystemTime,
) -> io::Result<()> {
    use std::io::Write;
    use std::os::fd::FromRawFd;

    let info_fd = ensure_and_open_trash_dir(info_dir).map_err(|e| io::Error::other(e.message))?;
    let mut info_name = dest_name.to_os_string();
    info_name.push(".trashinfo");
    let c_name = CString::new(info_name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in trashinfo"))?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `info_fd` is a valid pinned directory fd and `c_name` is NUL-terminated.
    let raw_fd = unsafe { libc::openat(info_fd.as_raw_fd(), c_name.as_ptr(), flags, 0o600) };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a newly allocated owned file descriptor.
    let mut file = unsafe { std::fs::File::from_raw_fd(raw_fd) };
    let encoded_path = percent_encode_path(original_path.as_os_str().as_bytes());
    let content = format!(
        "[Trash Info]\nPath={encoded_path}\nDeletionDate={}\n",
        format_iso8601_utc(now)
    );
    file.write_all(content.as_bytes())
}

fn percent_encode_path(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}
