use super::*;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Probe `(available_bytes, total_bytes)` for the filesystem containing `path`
/// via POSIX `statvfs`.
#[allow(clippy::unnecessary_cast)]
pub fn probe_statvfs(path: &Path) -> io::Result<(u64, u64)> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in path"))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `stat` is a writable `statvfs` buffer.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` succeeded and initialized `stat`.
    let s = unsafe { stat.assume_init() };
    let unit = if s.f_frsize > 0 {
        s.f_frsize as u64
    } else {
        s.f_bsize as u64
    };
    let available = (s.f_bavail as u64).saturating_mul(unit);
    let total = (s.f_blocks as u64).saturating_mul(unit);
    Ok((available, total))
}

/// Build a [`VolumeSample`] for `mount_point`, attaching an APFS container key
/// if present in `apfs_map`, otherwise falling back to `st_dev`.
pub fn sample_volume(
    mount_point: &Path,
    dev: u64,
    apfs_map: &BTreeMap<PathBuf, String>,
) -> io::Result<VolumeSample> {
    let apfs_by_dev = resolve_apfs_devs(apfs_map);
    sample_volume_with_devs(mount_point, dev, &apfs_by_dev)
}

fn resolve_apfs_devs(apfs_map: &BTreeMap<PathBuf, String>) -> BTreeMap<u64, (&Path, &str)> {
    use std::os::unix::fs::MetadataExt;
    let mut by_dev = BTreeMap::new();
    for (path, id) in apfs_map {
        if let Ok(m) = std::fs::metadata(path) {
            by_dev
                .entry(m.dev())
                .or_insert((path.as_path(), id.as_str()));
        }
    }
    by_dev
}

fn sample_volume_with_devs(
    mount_point: &Path,
    dev: u64,
    apfs_by_dev: &BTreeMap<u64, (&Path, &str)>,
) -> io::Result<VolumeSample> {
    let (available_bytes, total_bytes) = probe_statvfs(mount_point)?;
    use std::os::unix::fs::MetadataExt;
    // Match the actual filesystem for nested roots and macOS firmlinks.
    let device = std::fs::metadata(mount_point)
        .map(|m| m.dev())
        .unwrap_or(dev);
    let matched = apfs_by_dev.get(&device).copied();
    let key = matched
        .map(|(_, id)| VolumeKey::ApfsContainer { id: id.to_string() })
        .unwrap_or(VolumeKey::Device { dev: device });
    let mount_point = matched.map_or(mount_point, |(p, _)| p);
    Ok(VolumeSample {
        key,
        mount_point: mount_point.to_path_buf(),
        available_bytes,
        total_bytes,
    })
}

/// Probe macOS APFS container membership via `diskutil apfs list -plist`.
/// Returns an empty map on non-macOS systems or if `diskutil` fails.
pub fn probe_apfs_containers() -> BTreeMap<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        use crate::safety::proc_exec::{run_bounded, BoundedRunOptions};
        let mut cmd = std::process::Command::new("/usr/sbin/diskutil");
        cmd.args(["apfs", "list", "-plist"]);
        let opts = BoundedRunOptions::new(
            std::time::Duration::from_secs(5),
            8 << 20,
            "diskutil apfs list",
        );
        match run_bounded(cmd, opts) {
            Ok(out) if out.success && !out.stdout_truncated => std::str::from_utf8(&out.stdout)
                .map(parse_apfs_container_plist)
                .unwrap_or_default(),
            _ => BTreeMap::new(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        BTreeMap::new()
    }
}

/// Extract `mount_point -> container_reference` mappings from `diskutil apfs list -plist` XML
/// using [`crate::apps::plist::parse_plist_bytes`].
///
/// Kept pure so unit tests can verify APFS pool collapsing without invoking `diskutil`.
pub fn parse_apfs_container_plist(xml: &str) -> BTreeMap<PathBuf, String> {
    use crate::apps::plist::{parse_plist_bytes, PlistValue};

    let mut map = BTreeMap::new();
    let Ok(root) = parse_plist_bytes(xml.as_bytes()) else {
        return map;
    };
    let Some(containers) = root
        .as_dict()
        .and_then(|d| d.get("Containers"))
        .and_then(PlistValue::as_array)
    else {
        return map;
    };

    fn collect_mounts(val: &PlistValue, container: &str, out: &mut BTreeMap<PathBuf, String>) {
        match val {
            PlistValue::Dict(dict) => {
                if let Some(mp) = dict.get("MountPoint").and_then(PlistValue::as_str) {
                    if !mp.is_empty() {
                        out.insert(PathBuf::from(mp), container.to_string());
                    }
                }
                for v in dict.values() {
                    collect_mounts(v, container, out);
                }
            }
            PlistValue::Array(items) => {
                for item in items {
                    collect_mounts(item, container, out);
                }
            }
            _ => {}
        }
    }

    for entry in containers {
        let Some(dict) = entry.as_dict() else {
            continue;
        };
        let Some(container) = dict.get("ContainerReference").and_then(PlistValue::as_str) else {
            continue;
        };
        if container.is_empty() {
            continue;
        }
        collect_mounts(entry, container, &mut map);
    }
    map
}

/// Sample each device once so actions on the same filesystem share a delta.
pub fn sample_plan_volumes(plan: &crate::plan::Plan) -> Vec<VolumeSample> {
    if plan.actions.is_empty() {
        return Vec::new();
    }
    let apfs_map = probe_apfs_containers();
    let apfs_by_dev = resolve_apfs_devs(&apfs_map);
    let mut seen_devs = std::collections::BTreeSet::new();
    let mut samples = Vec::new();
    for action in &plan.actions {
        let dev = action.target.identity.dev;
        if seen_devs.insert(dev) {
            if let Ok(sample) = sample_volume_with_devs(&action.target.root, dev, &apfs_by_dev) {
                samples.push(sample);
            }
        }
    }
    samples
}
