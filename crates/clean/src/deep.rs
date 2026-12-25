//! Optional, destructive deep cleanup: developer caches, Homebrew, nanobrew, and macOS.

use common::log::Mode;
use common::tool;
use std::path::PathBuf;
use sysinfo::System;
use ui::{self, Printer};

/// A global build cache that is safe to remove only when nothing is using it.
pub struct DevCache {
    pub path: PathBuf,
    /// A process command-line fragment that means the cache is in use.
    pub busy_marker: &'static str,
}

/// Global build caches paired with the process fragment indicating active use.
pub fn dev_caches() -> Vec<DevCache> {
    let Ok(home) = std::env::var("HOME") else {
        return Vec::new();
    };

    let entries: &[(&str, &str)] = &[
        (".gradle/caches", "gradle"),
        (".gradle/daemon", "gradle"),
        ("Library/Developer/Xcode/DerivedData", "xcodebuild"),
        ("Library/Developer/CoreSimulator/Caches", "CoreSimulator"),
        (".npm/_npx", "npx"),
        (".cache/pnpm/dlx", "pnpm"),
        (".cache/opencode", "opencode"),
        (".local/share/opencode/tool-output", "opencode"),
        (".codex/.tmp", "codex"),
        (".claude/shell-snapshots", "claude"),
        (".t3/caches", "t3"),
        (".t3/scratch", "t3"),
    ];

    entries
        .iter()
        .map(|(relative, busy_marker)| DevCache {
            path: PathBuf::from(&home).join(relative),
            busy_marker,
        })
        .collect()
}

/// Remove global build caches whose tools are not currently running.
pub fn clean_dev_caches(dry_run: bool, quiet: bool, system: &System) -> u64 {
    let out = Printer::quiet(quiet);
    let mut freed = 0;

    let existing: Vec<(DevCache, std::fs::Metadata)> = dev_caches()
        .into_iter()
        .filter_map(|cache| {
            let meta = std::fs::symlink_metadata(&cache.path).ok()?;
            Some((cache, meta))
        })
        .collect();

    if existing.is_empty() {
        return 0;
    }

    let commands: Vec<String> = system
        .processes()
        .values()
        .map(|process| reap::command_line(process).to_lowercase())
        .collect();

    for (cache, meta) in existing {
        let marker = cache.busy_marker.to_lowercase();
        if commands.iter().any(|cmd| cmd.contains(&marker)) {
            out.warn(format!(
                "Skipping {} — a `{}` process is running",
                cache.path.display(),
                cache.busy_marker
            ));
            continue;
        }

        let bytes = space::dir_size(&cache.path);

        if dry_run {
            out.dry_run(format!(
                "Would remove {} ({})",
                cache.path.display(),
                ui::human_bytes(bytes)
            ));
            freed += bytes;
            continue;
        }

        let result = if !meta.file_type().is_symlink() && meta.is_dir() {
            std::fs::remove_dir_all(&cache.path)
        } else {
            std::fs::remove_file(&cache.path)
        };

        if let Err(error) = result {
            out.failure(format!(
                "Failed to remove {}: {error}",
                cache.path.display()
            ));
        } else {
            freed += bytes;
            out.ok(format!(
                "Removed {} ({})",
                cache.path.display(),
                ui::human_bytes(bytes)
            ));
        }
    }

    freed
}

/// Drop stale Homebrew downloads and prune all outdated formulae.
pub fn brew_cleanup(dry_run: bool, quiet: bool) {
    let out = Printer::quiet(quiet);

    let mut args = vec!["cleanup".to_string(), "-s".to_string()];
    if dry_run {
        args.push("-n".to_string());
    } else {
        args.push("--prune=all".to_string());
    }

    out.step("brew", &args);

    let launch = Mode::from_quiet(quiet).run("brew", &args);
    let Some(status) = launch.status() else {
        return;
    };

    if launch.is_success() {
        out.ok("Successfully executed brew cleanup");
    } else {
        out.failure(format!("brew cleanup exited with status: {status}"));
    }
}

/// Drop nanobrew's downloaded bottles, casks, cached API data and unused store entries.
pub fn nanobrew_cleanup(dry_run: bool, quiet: bool) {
    let out = Printer::quiet(quiet);
    let args = vec!["cleanup".to_string()];

    out.step("nb", &args);

    if dry_run {
        out.dry_run("Would execute nb cleanup");
        return;
    }

    let launch = Mode::from_quiet(quiet).run("nb", &args);
    let Some(status) = launch.status() else {
        return;
    };

    if launch.is_success() {
        out.ok("Successfully executed nb cleanup");
    } else {
        out.failure(format!("nb cleanup exited with status: {status}"));
    }
}

/// Rebuild macOS DNS caches and thumbnail cache.
pub fn flush_macos_caches(dry_run: bool, quiet: bool) {
    let out = Printer::quiet(quiet);

    if !tool::is_macos() {
        return;
    }

    if dry_run {
        out.dry_run("Would flush macOS DNS & thumbnail caches");
        return;
    }

    for (program, args) in [
        ("dscacheutil", &["-flushcache"][..]),
        ("killall", &["-HUP", "mDNSResponder"][..]),
        ("qlmanage", &["-r", "cache"][..]),
    ] {
        Mode::Quiet.run_discarding(program, args);
    }

    out.ok("Flushed macOS DNS & QuickLook caches");
}

#[cfg(test)]
mod tests {
    use super::dev_caches;

    #[test]
    fn dev_caches_are_absolute_and_have_a_busy_marker() {
        let caches = dev_caches();
        if std::env::var("HOME").is_ok() {
            assert_eq!(caches.len(), 12);
            for cache in &caches {
                assert!(cache.path.is_absolute());
                assert!(!cache.busy_marker.is_empty());
            }
        }
    }

    #[test]
    fn every_dev_cache_points_inside_the_user_home_directory() {
        let Ok(home) = std::env::var("HOME") else {
            return;
        };

        for cache in dev_caches() {
            assert!(cache.path.starts_with(&home));
        }
    }
}
