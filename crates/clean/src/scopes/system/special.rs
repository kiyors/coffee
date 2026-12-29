//! Higher-risk system entries need positive evidence beyond age and location.
use super::*;
use crate::apps::plist::{parse_plist_file, PlistValue};
use crate::safety::path::{
    capture_identity, fstat_fd, fstatat_nofollow, inspect_beneath, open_root_no_follow,
    read_dir_entries,
};
use std::os::fd::AsFd;

const DAY: i128 = 86_400_000_000_000;

fn old(id: &FileIdentity, days: i128) -> bool {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    id.mtime_ns > 0 && now.as_nanos() as i128 - id.mtime_ns >= days * DAY
}

fn installer_name(name: &str) -> bool {
    name.starts_with("Install macOS ") && name.ends_with(".app")
}

fn major(value: &str) -> Option<u32> {
    value.trim().split('.').next()?.parse().ok()
}

fn apple_installer(info: &PlistValue, current: u32) -> bool {
    info.get_str("CFBundleIdentifier").is_some_and(|id| {
        id == "com.apple.InstallAssistant" || id.starts_with("com.apple.InstallAssistant.")
    }) && info
        .get_str("DTPlatformVersion")
        .and_then(major)
        .is_some_and(|version| version >= 10 && version < current)
}

fn idle_updates() -> bool {
    let Ok(state) = parse_plist_file(Path::new(
        "/Library/Preferences/com.apple.SoftwareUpdate.plist",
    )) else {
        return false;
    };
    let empty = state
        .as_dict()
        .and_then(|d| d.get("RecommendedUpdates"))
        .and_then(PlistValue::as_array)
        .is_some_and(|v| v.is_empty());
    if !empty {
        return false;
    }
    let Ok(ps) = scan::probe("/bin/ps", &["-axo", "comm="]) else {
        return false;
    };
    !String::from_utf8_lossy(&ps).lines().any(|line| {
        line.contains("/Install macOS ")
            || [
                "InstallAssistant",
                "osinstallersetupd",
                "startosinstall",
                "softwareupdate",
                "InstallAssistant_springboard",
            ]
            .contains(&line.rsplit('/').next().unwrap_or_default())
    })
}

fn command_ok(program: &str, args: &[&str], path: &Path, expected: i32) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .arg(path)
        .env_clear()
        .current_dir("/")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    run_bounded(
        cmd,
        BoundedRunOptions::new(Duration::from_secs(8), 65536, program),
    )
    .is_ok_and(|o| {
        o.exit_code == Some(expected)
            && !o.cancelled
            && !o.timed_out
            && !o.stdout_truncated
            && !o.stderr_truncated
            && o.stdout.is_empty()
            && o.stderr.is_empty()
    })
}

pub(super) fn installer_eligible(path: &Path, identity: &FileIdentity) -> bool {
    if path.parent() != Some(Path::new("/Applications"))
        || !identity.is_dir()
        || !path
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(installer_name)
        || !old(identity, 14)
        || !idle_updates()
        || open_root_no_follow(&path.join("Contents")).is_err()
    {
        return false;
    }
    let Ok(info) = parse_plist_file(&path.join("Contents/Info.plist")) else {
        return false;
    };
    let Ok(os) = scan::probe("/usr/bin/sw_vers", &["-productVersion"]) else {
        return false;
    };
    let Some(current) = major(&String::from_utf8_lossy(&os)) else {
        return false;
    };
    apple_installer(&info, current)
        && command_ok(
            "/usr/bin/codesign",
            &["--verify", "--strict", "-R=anchor apple"],
            path,
            0,
        )
        && command_ok("/usr/sbin/lsof", &["-nP", "+D"], path, 1)
        && idle_updates()
        && capture_identity(path).is_ok_and(|st| st.uid == 0 && st.identity.matches_exact(identity))
}

// Restrict orphan removal to direct, missing GUI bundles and matching
// third-party registrations. A missing executable on a volume, a package
// manager path or an unknown helper ownership chain is insufficient.
fn missing_app_key<'a>(plist: &'a PlistValue, filename: &str) -> Option<(&'a str, &'a str)> {
    let label = plist.get_str("Label")?;
    if filename.strip_suffix(".plist")? != label
        || label.split('.').count() < 3
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        || !["com.", "org.", "net.", "io."]
            .iter()
            .any(|p| label.starts_with(p))
        || [
            "com.apple.",
            "org.nixos.",
            "org.nix-darwin.",
            "com.google.",
            "com.microsoft.",
            "com.adobe.",
        ]
        .iter()
        .any(|p| label.to_ascii_lowercase().starts_with(p))
    {
        return None;
    }
    let dict = plist.as_dict()?;
    if [
        "KeepAlive",
        "MachServices",
        "Sockets",
        "WatchPaths",
        "QueueDirectories",
        "BundleProgram",
    ]
    .iter()
    .any(|key| dict.contains_key(*key))
    {
        return None;
    }
    let program = if dict.contains_key("Program") {
        plist.get_str("Program")?
    } else {
        dict.get("ProgramArguments")?
            .as_array()?
            .first()?
            .as_str()?
    };
    let (app, exe) = program
        .strip_prefix("/Applications/")?
        .split_once(".app/Contents/MacOS/")?;
    if [app, exe].iter().any(|s| {
        s.is_empty() || s.starts_with('.') || s.contains('/') || s.chars().any(char::is_control)
    }) || !label
        .split('.')
        .any(|part| part.eq_ignore_ascii_case(&app.replace(' ', "")))
    {
        return None;
    }
    Some((label, app))
}

fn orphaned(path: &Path, ps: &str) -> bool {
    let Ok(plist) = parse_plist_file(path) else {
        return false;
    };
    let Some((label, app)) = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| missing_app_key(&plist, n))
    else {
        return false;
    };
    let bundle = format!("{app}.app");
    if ps.contains(&bundle) || ps.contains(label) {
        return false;
    }
    for base in [
        "/Applications",
        "/Applications/Utilities",
        "/Applications/Nix Apps",
        "/System/Applications",
    ] {
        if !matches!(Path::new(base).join(&bundle).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return false;
        }
    }
    // A complete Spotlight answer can veto an app that moved or was renamed.
    // Never interpolate plist strings into shell commands or query syntax.
    if !app.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ') {
        return false;
    }
    let query =
        format!("kMDItemFSName == '{bundle}'cd || kMDItemCFBundleIdentifier == '{label}*'cd");
    if !command_ok("/usr/bin/mdfind", &[], Path::new(&query), 0) {
        return false;
    }
    let Ok(list) = scan::probe("/bin/launchctl", &["list"]) else {
        return false;
    };
    !String::from_utf8_lossy(&list)
        .lines()
        .any(|line| line.split_whitespace().last() == Some(label))
}

pub(super) fn discover(scan: &mut Scan, ps: &str, deadline: Instant) {
    for dir in [
        "/Library/LaunchAgents",
        "/Library/LaunchDaemons",
        "/Applications",
    ] {
        let root = Path::new(dir);
        let Ok(fd) = open_root_no_follow(root) else {
            continue;
        };
        let Ok(parent) = fstat_fd(fd.as_fd(), root) else {
            continue;
        };
        if parent.uid != 0 {
            continue;
        }
        let Ok(names) = read_dir_entries(fd.as_fd(), root) else {
            continue;
        };
        for name in names {
            if scan.files.len() >= LIMIT
                || received_signal().is_some()
                || Instant::now() >= deadline
            {
                scan.limited = true;
                return;
            }
            let Ok(text) = name.to_str() else { continue };
            if text.chars().any(char::is_control) {
                continue;
            }
            let installer = dir == "/Applications";
            if !(if installer {
                installer_name(text)
            } else {
                text.ends_with(".plist")
            }) {
                continue;
            }
            let path = root.join(text);
            let Ok(st) = fstatat_nofollow(fd.as_fd(), &name, &path) else {
                continue;
            };
            if st.uid != 0
                || st.identity.dev != parent.identity.dev
                || st.is_unlink_protected()
                || st.is_dataless()
                || st.is_symlink()
                || st.identity.mode & 0o022 != 0
            {
                continue;
            }
            let (label, estimate) = if installer {
                if !installer_eligible(&path, &st.identity) {
                    continue;
                }
                let Ok((_, target, estimate)) = inspect_beneath(root, Path::new(text)) else {
                    continue;
                };
                if !target.identity.matches_exact(&st.identity) {
                    continue;
                }
                ("Old macOS installers", estimate)
            } else {
                if !st.is_file() || st.nlink != 1 || !old(&st.identity, 30) || !orphaned(&path, ps)
                {
                    continue;
                }
                (
                    "Orphaned app registrations",
                    SizeEstimate {
                        logical: st.identity.size,
                        allocated: st.allocated_bytes(),
                        files: 1,
                        ..Default::default()
                    },
                )
            };
            scan.files.push(File {
                path,
                label: label.into(),
                identity: st.identity,
                parent: parent.identity,
                estimate,
            });
        }
    }
}

pub(super) fn snapshots() -> Option<usize> {
    // tmutil may touch every mounted volume. Skip it on network mounts.
    let mounts = scan::probe("/sbin/mount", &[]).ok()?;
    for line in std::str::from_utf8(&mounts).ok()?.lines() {
        let (_, options) = line.strip_suffix(')')?.rsplit_once(" (")?;
        if !options.starts_with("autofs,") && !options.split(", ").any(|o| o == "local") {
            return None;
        }
    }
    let list = scan::probe("/usr/bin/tmutil", &["listlocalsnapshots", "/"]).ok()?;
    let count = std::str::from_utf8(&list)
        .ok()?
        .lines()
        .filter(|s| s.starts_with("com.") || s.starts_with("net.") || s.starts_with("org."))
        .count();
    (count > 0).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_old_apple_installer_metadata_passes() {
        let info = PlistValue::Dict(BTreeMap::from([
            (
                "CFBundleIdentifier".into(),
                PlistValue::String("com.apple.InstallAssistant.Sequoia".into()),
            ),
            (
                "DTPlatformVersion".into(),
                PlistValue::String("15.3".into()),
            ),
        ]));
        assert!(apple_installer(&info, 26));
        assert!(!apple_installer(&info, 15));
        assert!(!apple_installer(&info, 14));
        assert!(!apple_installer(&PlistValue::Null, 26));
    }

    #[test]
    fn service_proof_excludes_managed_paths_and_unrelated_apps() {
        for (program, expected) in [
            ("/Applications/Foo.app/Contents/MacOS/worker", true),
            ("/Applications/Bar.app/Contents/MacOS/worker", false),
            ("/Volumes/Apps/Foo.app/Contents/MacOS/worker", false),
            ("/Applications/../Foo.app/Contents/MacOS/bin", false),
            ("/nix/store/abc/bin/foo", false),
            ("/Library/PrivilegedHelperTools/foo", false),
        ] {
            let info = PlistValue::Dict(BTreeMap::from([
                ("Label".into(), PlistValue::String("com.foo.worker".into())),
                ("Program".into(), PlistValue::String(program.into())),
            ]));
            assert_eq!(
                missing_app_key(&info, "com.foo.worker.plist").is_some(),
                expected
            );
            assert!(missing_app_key(&info, "com.apple.worker.plist").is_none());
        }
    }
}
