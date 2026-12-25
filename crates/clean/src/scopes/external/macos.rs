use super::*;
use crate::safety::path::{capture_identity, open_root_no_follow};
use std::io;
use std::process::Command;

const DISKUTIL_BIN: &str = "/usr/sbin/diskutil";
const PLUTIL_BIN: &str = "/usr/bin/plutil";
const KILL_GRACE: Duration = Duration::from_millis(200);

pub(super) fn open_volume_root_verified(volume: &Path) -> Result<(OwnedFd, EntryStat), String> {
    let meta = std::fs::symlink_metadata(volume).map_err(|err| {
        format!(
            "coffee: cannot inspect external volume `{}`: {err}",
            volume.display()
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "coffee: external volume path `{}` is a symlink; pass the real mount point",
            volume.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!(
            "coffee: external volume path `{}` is not a directory",
            volume.display()
        ));
    }

    let parent = volume.parent().ok_or_else(|| {
        format!(
            "coffee: external volume path `{}` has no parent directory",
            volume.display()
        )
    })?;
    let parent_stat = capture_identity(parent).map_err(|err| err.message)?;
    let root_fd = open_root_no_follow(volume).map_err(|err| err.message)?;
    let root_stat = fstat_fd(root_fd.as_fd(), volume).map_err(|err| err.message)?;

    if root_stat.identity.dev == parent_stat.identity.dev {
        return Err(format!(
            "coffee: `{}` is not a mount point (shares device with `{}`); pass the volume mount point itself",
            volume.display(),
            parent.display()
        ));
    }

    Ok((root_fd, root_stat))
}

fn check_probe_output(out: &ProbeOutput, label: &str, volume: Option<&Path>) -> Result<(), String> {
    let ctx = volume
        .map(|v| format!(" for `{}`", v.display()))
        .unwrap_or_default();
    if out.timed_out {
        return Err(format!(
            "coffee: `{label}` timed out after {:.1}s{ctx}; refusing external volume cleanup",
            DEFAULT_PROBE_TIMEOUT.as_secs_f64()
        ));
    }
    if out.stdout_truncated {
        return Err(format!(
            "coffee: `{label}` stdout exceeded {MAX_PROBE_OUTPUT_BYTES} bytes{ctx}; refusing external volume cleanup"
        ));
    }
    if out.stderr_truncated {
        return Err(format!(
            "coffee: `{label}` stderr exceeded {MAX_PROBE_OUTPUT_BYTES} bytes{ctx}; refusing external volume cleanup"
        ));
    }
    if !out.success {
        let detail = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "coffee: `{label}` failed{ctx}: {}; refusing external volume cleanup",
            detail.trim()
        ));
    }
    if out.stdout.is_empty() {
        return Err(format!(
            "coffee: `{label}` returned empty output{ctx}; refusing external volume cleanup"
        ));
    }
    Ok(())
}

pub(super) fn probe_and_validate_volume(volume: &Path) -> Result<VolumeInfo, String> {
    let vol_arg = volume.as_os_str().to_owned();
    let diskutil_out = run_bounded_command(
        DISKUTIL_BIN,
        &[
            std::ffi::OsStr::new("info"),
            std::ffi::OsStr::new("-plist"),
            &vol_arg,
        ],
        None,
        DEFAULT_PROBE_TIMEOUT,
        "diskutil info -plist",
    )?;
    check_probe_output(&diskutil_out, "diskutil info -plist", Some(volume))?;

    let plutil_out = run_bounded_command(
        PLUTIL_BIN,
        &[
            std::ffi::OsStr::new("-convert"),
            std::ffi::OsStr::new("json"),
            std::ffi::OsStr::new("-o"),
            std::ffi::OsStr::new("-"),
            std::ffi::OsStr::new("-"),
        ],
        Some(&diskutil_out.stdout),
        DEFAULT_PROBE_TIMEOUT,
        "plutil -convert json",
    )?;
    check_probe_output(&plutil_out, "/usr/bin/plutil", None)?;

    let value: serde_json::Value = serde_json::from_slice(&plutil_out.stdout).map_err(|err| {
        format!("coffee: malformed JSON from `/usr/bin/plutil`: {err}; refusing external volume cleanup")
    })?;

    parse_and_validate_volume_json(&value, volume)
}

pub(super) fn verify_mount_statfs(
    root_fd: BorrowedFd<'_>,
    info: &VolumeInfo,
) -> Result<(), String> {
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `root_fd` is a valid open directory fd and `st` is writable.
    let rc = unsafe { libc::fstatfs(root_fd.as_raw_fd(), st.as_mut_ptr()) };
    if rc != 0 {
        return Err(format!(
            "coffee: `fstatfs` failed for `{}`: {}; refusing external volume cleanup",
            info.mount_point.display(),
            io::Error::last_os_error()
        ));
    }
    // SAFETY: `fstatfs` succeeded and initialized `st`.
    let fs = unsafe { st.assume_init() };

    if (fs.f_flags & libc::MNT_ROOTFS as u32) != 0 {
        return Err(format!(
            "coffee: `{}` is the root filesystem; refusing external volume cleanup",
            info.mount_point.display()
        ));
    }
    if (fs.f_flags & libc::MNT_RDONLY as u32) != 0 {
        return Err(format!(
            "coffee: `{}` is mounted read-only; refusing external volume cleanup",
            info.mount_point.display()
        ));
    }
    if (fs.f_flags & libc::MNT_LOCAL as u32) == 0 {
        return Err(format!(
            "coffee: `{}` is not a local mount (likely network/remote); refusing external volume cleanup",
            info.mount_point.display()
        ));
    }

    let fs_type = c_char_array_to_str(&fs.f_fstypename)?;
    if is_refused_fs_type(fs_type) {
        return Err(format!(
            "coffee: `{}` uses refused filesystem type `{fs_type}`; refusing external volume cleanup",
            info.mount_point.display()
        ));
    }

    let mnt_on = normalize_mount_path(Path::new(c_char_array_to_str(&fs.f_mntonname)?))
        .ok_or_else(|| {
            "coffee: statfs reported invalid mount point; refusing external volume cleanup"
                .to_string()
        })?;
    if mnt_on != info.mount_point {
        return Err(format!(
            "coffee: live mount point `{}` does not match diskutil `MountPoint` `{}`; refusing external volume cleanup",
            mnt_on.display(),
            info.mount_point.display()
        ));
    }

    let mnt_from = c_char_array_to_str(&fs.f_mntfromname)?;
    if mnt_from != info.device_node {
        return Err(format!(
            "coffee: live mount device `{mnt_from}` does not match diskutil `DeviceNode` `{}`; refusing external volume cleanup",
            info.device_node
        ));
    }

    Ok(())
}

fn c_char_array_to_str(buf: &[libc::c_char]) -> Result<&str, String> {
    if !buf.contains(&0) {
        return Err(
            "coffee: statfs returned an unterminated string; refusing external volume cleanup"
                .into(),
        );
    }
    // SAFETY: confirmed a NUL terminator exists within `buf`.
    let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
    cstr.to_str().map_err(|_| {
        "coffee: statfs returned non-UTF-8 mount metadata; refusing external volume cleanup".into()
    })
}

struct ProbeOutput {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

fn run_bounded_command(
    program: &str,
    args: &[&OsStr],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    label: &str,
) -> Result<ProbeOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).env_clear();

    let mut opts =
        crate::safety::proc_exec::BoundedRunOptions::new(timeout, MAX_PROBE_OUTPUT_BYTES, label);
    opts.stdin_bytes = stdin_bytes.map(<[u8]>::to_vec);
    opts.kill_grace = KILL_GRACE;

    let out = crate::safety::proc_exec::run_bounded(cmd, opts)?;
    if out.cancelled {
        return Err(format!("coffee: `{label}` cancelled by signal"));
    }
    Ok(ProbeOutput {
        success: out.success,
        stdout: out.stdout,
        stderr: out.stderr,
        timed_out: out.timed_out,
        stdout_truncated: out.stdout_truncated,
        stderr_truncated: out.stderr_truncated,
    })
}
