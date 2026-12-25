//! Private shared helpers for Nix generation parsing, direnv matching,
//! fd-relative directory enumeration, validation, and owner-command execution.

pub mod runner;

use crate::safety::deny::normalize_lexical;
use crate::safety::path::{self, EntryStat, PathSafetyError};
use std::ffi::CString;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Parse a Nix generation symlink filename matching `^(.*)-(\d+)-link$`.
///
/// Returns `(profile_name_prefix, generation_number)`. Rejects non-matching
/// names, non-digit generation suffixes, and numbers that overflow `u64`.
pub fn parse_generation_link(file_name: &str) -> Option<(&str, u64)> {
    let stem = file_name.strip_suffix("-link")?;
    let dash = stem.rfind('-')?;
    let prefix = &stem[..dash];
    let digits = &stem[dash + 1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<u64>().ok()?;
    Some((prefix, number))
}

/// Parse the selected generation number from a profile symlink's target path.
///
/// Matches only generation links belonging to `profile_name`.
pub fn parse_selected_generation(profile_name: &str, link_target: &Path) -> Option<u64> {
    let target_name = link_target.file_name()?.to_str()?;
    let (prefix, gen) = parse_generation_link(target_name)?;
    (prefix == profile_name).then_some(gen)
}

/// Extract a stable project grouping key for a direnv GC-root target.
///
/// Recognizes `.../.direnv/<entry>` (key is the project directory before `.direnv`)
/// and `.../direnv/layouts/<layout-id>/<entry>` (key is `.../direnv/layouts/<layout-id>`).
/// Returns `None` for non-direnv targets.
pub fn direnv_project_key(target_path: &Path) -> Option<PathBuf> {
    let comps: Vec<Component<'_>> = target_path.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let Component::Normal(name) = comp else {
            continue;
        };
        if *name == ".direnv" && idx > 0 && idx + 1 < comps.len() {
            let mut key = PathBuf::new();
            for c in &comps[..idx] {
                key.push(c.as_os_str());
            }
            return Some(key);
        }
        if *name == "direnv"
            && idx > 0
            && idx + 3 < comps.len()
            && matches!(comps[idx + 1], Component::Normal(s) if s == "layouts")
            && matches!(comps[idx + 2], Component::Normal(_))
        {
            let mut key = PathBuf::new();
            for c in &comps[..=idx + 2] {
                key.push(c.as_os_str());
            }
            return Some(key);
        }
    }
    None
}

/// Resolve a symlink's target lexically relative to its parent directory without
/// following symlinks on disk.
pub fn resolve_symlink_target(link_parent_dir: &Path, raw_target: &Path) -> PathBuf {
    if raw_target.is_absolute() {
        normalize_lexical(raw_target)
    } else {
        normalize_lexical(&link_parent_dir.join(raw_target))
    }
}

/// Read-only liveness classification of a GC-root symlink's target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetLiveness {
    /// Target is missing (`ENOENT` / `ENOTDIR`) or points to a missing store path.
    Dead { reason: String },
    /// Target exists and its metadata was readable.
    Live { lstat: EntryStat },
    /// Target could not be inspected (e.g. permission denied, loop, IO error).
    Uninspectable { reason: String },
}

/// Inspect a GC-root symlink target without mutating anything or crossing into
/// unreadable locations.
///
/// An indirect GC root symlink (for example under `/nix/var/nix/gcroots/auto`)
/// commonly points to a second symlink (for example a project's `result` or
/// `.direnv/flake-profile-*` link), which itself points into `/nix/store`.
/// Both hops are checked: if either is missing, the root is dead; if inspection
/// fails due to permissions, loops, or IO errors, it is classified as uninspectable
/// so we fail closed and keep it.
pub fn inspect_gcroot_target(link_parent_dir: &Path, raw_target: &Path) -> TargetLiveness {
    let resolved = resolve_symlink_target(link_parent_dir, raw_target);
    let c_path = match CString::new(resolved.as_os_str().as_bytes()) {
        Ok(c) => c,
        Err(_) => {
            return TargetLiveness::Uninspectable {
                reason: "target path contains an interior NUL byte".into(),
            };
        }
    };

    let lstat = match path::capture_identity(&resolved) {
        Ok(stat) => stat,
        Err(_) => match lstat_raw_errno(&c_path) {
            Some(libc::ENOENT | libc::ENOTDIR) => {
                return TargetLiveness::Dead {
                    reason: format!("target `{}` does not exist", resolved.display()),
                };
            }
            Some(code) => {
                return TargetLiveness::Uninspectable {
                    reason: format!(
                        "cannot inspect target `{}`: {}",
                        resolved.display(),
                        io::Error::from_raw_os_error(code)
                    ),
                };
            }
            None => {
                return TargetLiveness::Uninspectable {
                    reason: format!("cannot inspect target `{}`", resolved.display()),
                };
            }
        },
    };

    // If the target itself is a symlink (indirect GC root), follow it read-only via
    // `stat` (kernel enforces ELOOP) to verify the referenced store path still exists.
    if lstat.is_symlink() {
        let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: `c_path` is NUL-terminated and `st` is writable.
        let rc = unsafe { libc::stat(c_path.as_ptr(), st.as_mut_ptr()) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR) => TargetLiveness::Dead {
                    reason: format!(
                        "indirect GC root target `{}` points to a missing path",
                        resolved.display()
                    ),
                },
                _ => TargetLiveness::Uninspectable {
                    reason: format!(
                        "cannot inspect resolved target of `{}`: {err}",
                        resolved.display()
                    ),
                },
            };
        }
    }

    TargetLiveness::Live { lstat }
}

fn lstat_raw_errno(c_path: &CString) -> Option<i32> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `st` is writable.
    let rc = unsafe { libc::lstat(c_path.as_ptr(), st.as_mut_ptr()) };
    if rc < 0 {
        io::Error::last_os_error().raw_os_error()
    } else {
        None
    }
}

/// Convert a nanosecond Unix timestamp (`mtime_ns`) to `SystemTime`.
pub fn system_time_from_ns(ns: i128) -> Option<SystemTime> {
    if ns >= 0 {
        let secs = u64::try_from(ns / 1_000_000_000).ok()?;
        let sub_ns = u32::try_from(ns % 1_000_000_000).ok()?;
        UNIX_EPOCH.checked_add(Duration::new(secs, sub_ns))
    } else {
        let abs = ns.checked_abs()?;
        let secs = u64::try_from(abs / 1_000_000_000).ok()?;
        let sub_ns = u32::try_from(abs % 1_000_000_000).ok()?;
        UNIX_EPOCH.checked_sub(Duration::new(secs, sub_ns))
    }
}

/// Compute non-negative age in seconds between `now` and `mtime_ns`.
/// Returns `Err` when the timestamp is invalid or in the future (caller keeps entry).
pub fn observed_age_secs(now: SystemTime, mtime_ns: i128) -> Result<u64, &'static str> {
    let mtime = system_time_from_ns(mtime_ns).ok_or("timestamp out of representable range")?;
    now.duration_since(mtime)
        .map(|d| d.as_secs())
        .map_err(|_| "timestamp is in the future")
}

/// Read all child entry names (excluding `.` and `..`) from a pinned directory fd,
/// sorted deterministically.
pub fn read_dir_entries_fd(
    dir_fd: BorrowedFd<'_>,
    display_path: &Path,
) -> Result<Vec<CString>, PathSafetyError> {
    path::read_dir_entries(dir_fd, display_path)
}

/// Open a direct child directory beneath `parent_fd` without following symlinks.
pub fn open_child_dir_no_follow(
    parent_fd: BorrowedFd<'_>,
    parent_display: &Path,
    child_name: &CString,
) -> Result<OwnedFd, PathSafetyError> {
    let rel = Path::new(std::ffi::OsStr::from_bytes(child_name.as_bytes()));
    path::open_dir_beneath_no_follow(parent_fd.as_fd(), parent_display, rel)
}

/// Validate a Nix `--max` GC size argument (e.g. `10G`, `512M`, `2GiB`, `1024`).
/// Rejects empty values, leading `-` (flag injection), whitespace, and unknown units.
pub fn validate_max_size(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "coffee: --max value cannot be empty; provide a size such as `10G` or `512MiB`".into(),
        );
    }
    if trimmed.starts_with('-') || trimmed.bytes().any(|b| b.is_ascii_whitespace() || b == 0) {
        return Err(format!(
            "coffee: invalid --max value `{raw}`; pass a positive size such as `10G` or `512MiB`"
        ));
    }
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);
    if digits.is_empty() || digits.parse::<u64>().is_err() {
        return Err(format!(
            "coffee: invalid --max value `{raw}`; start with a non-negative integer followed by an optional unit (K, M, G, T, P, KiB, MiB, GiB, TiB, PiB)"
        ));
    }
    let valid_unit = matches!(
        unit,
        "" | "B"
            | "K"
            | "M"
            | "G"
            | "T"
            | "P"
            | "KB"
            | "MB"
            | "GB"
            | "TB"
            | "PB"
            | "KiB"
            | "MiB"
            | "GiB"
            | "TiB"
            | "PiB"
    );
    if !valid_unit {
        return Err(format!(
            "coffee: unsupported unit `{unit}` in --max `{raw}`; use B, K, M, G, T, P, KiB, MiB, GiB, TiB, or PiB"
        ));
    }
    Ok(trimmed.to_string())
}

/// Defense-in-depth check ensuring no forbidden wrapper, shell, or destructive
/// Nix command is ever constructed or executed at runtime.
pub fn assert_no_forbidden_nix_command(program: &Path, args: &[String]) -> Result<(), String> {
    let name = program
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if matches!(
        name,
        "nh" | "mo" | "sudo" | "nix-collect-garbage" | "sh" | "bash" | "zsh" | "dash" | "fish"
    ) {
        return Err(format!(
            "coffee: refused forbidden program `{name}` in Nix cleanup runner"
        ));
    }
    for arg in args {
        if arg == "--delete-current" {
            return Err(
                "coffee: --delete-current is refused; switch the profile to another generation first"
                    .into(),
            );
        }
        if name == "nix-collect-garbage" || (arg == "nix-collect-garbage") {
            return Err(
                "coffee: nix-collect-garbage is never invoked; use native link pruning and nix store gc"
                    .into(),
            );
        }
        if arg == "--zap" {
            return Err("coffee: --zap is refused".into());
        }
    }
    Ok(())
}
