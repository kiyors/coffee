//! Cleanup of loose project build clutter across repositories.

use clap::Args;
use std::path::{Path, PathBuf};
use ui::{self, Printer};

/// Arguments for `coffee clean-clutter`.
#[derive(Debug, Args)]
pub struct ClutterArgs {
    /// Preview cleanup without changing anything
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,

    /// Suppress routine progress output
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,

    /// Project roots to scan (defaults to `~/.config/mole/purge_paths` or standard dev folders)
    #[arg(short, long)]
    pub paths: Vec<PathBuf>,
}

/// Directories to skip immediately without descending into their subtrees.
pub fn is_skippable_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | "out"
            | "venv"
            | ".venv"
            | ".next"
            | ".nuxt"
            | ".output"
            | ".turbo"
            | ".cargo"
            | ".cache"
            | ".gradle"
            | "DerivedData"
            | "Pods"
            | ".cxx"
            | ".expo"
            | ".build"
            | "cmake-build-debug"
            | "cmake-build-release"
            | "_build"
            | ".zig-cache"
            | "zig-out"
    )
}

/// Whether a filename represents disposable project clutter.
pub fn is_clutter_file(name: &str) -> bool {
    if name == ".DS_Store" {
        return true;
    }
    let path = Path::new(name);
    if path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("tsbuildinfo")
            || ext.eq_ignore_ascii_case("pyc")
            || ext.eq_ignore_ascii_case("pyo")
    }) {
        return true;
    }
    if (name.starts_with("npm-debug.log")
        || name.starts_with("yarn-error.log")
        || name.starts_with("yarn-debug.log")
        || name.starts_with("pnpm-debug.log")
        || name.starts_with("vite.log"))
        && (path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
            || name.contains(".log."))
    {
        return true;
    }
    false
}

/// Whether a symlink is a Nix build output pointing to `/nix/store`.
pub fn is_clutter_symlink(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name == "result" || name.starts_with("result-") {
        return std::fs::read_link(path)
            .is_ok_and(|target| target.to_string_lossy().starts_with("/nix/store/"));
    }
    false
}

/// Discover project roots to scan.
pub fn project_roots() -> Vec<PathBuf> {
    let Ok(home) = std::env::var("HOME") else {
        return Vec::new();
    };
    let home_path = Path::new(&home);

    let config_path = home_path.join(".config/mole/purge_paths");
    if let Ok(content) = std::fs::read_to_string(&config_path) {
        let roots: Vec<PathBuf> = content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                if let Some(stripped) = line.strip_prefix("~/") {
                    home_path.join(stripped)
                } else {
                    PathBuf::from(line)
                }
            })
            .filter(|path| path.is_dir())
            .collect();
        if !roots.is_empty() {
            return roots;
        }
    }

    let defaults = [
        "workspace",
        "personal/projects",
        ".t3/worktrees",
        ".local/share/opencode/repos",
        "dev",
        "Projects",
        "GitHub",
        "Code",
        "Development",
        "Developer",
    ];

    defaults
        .iter()
        .map(|rel| home_path.join(rel))
        .filter(|path| path.is_dir())
        .collect()
}

const MAX_SCAN_DEPTH: usize = 128;

/// Recursively find all clutter items under `dir`.
pub fn scan_dir(dir: &Path, results: &mut Vec<PathBuf>) {
    scan_dir_inner(dir, 0, results);
}

fn scan_dir_inner(dir: &Path, depth: usize, results: &mut Vec<PathBuf>) {
    if depth >= MAX_SCAN_DEPTH {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        if file_type.is_symlink() {
            if is_clutter_symlink(&path) {
                results.push(path);
            }
        } else if file_type.is_dir() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if !is_skippable_dir(&name_str) {
                scan_dir_inner(&path, depth + 1, results);
            }
        } else if file_type.is_file() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if is_clutter_file(&name_str) {
                results.push(path);
            }
        }
    }
}

/// Outcome of a clutter cleanup run.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClutterStats {
    pub removed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub bytes: u64,
}

impl ClutterStats {
    pub fn accounted(&self) -> usize {
        self.removed + self.skipped
    }
}

/// Clean clutter files from `roots` (or default project roots if empty).
pub fn clean_with_roots(dry_run: bool, quiet: bool, roots: &[PathBuf]) -> ClutterStats {
    let out = Printer::quiet(quiet);
    let mut stats = ClutterStats::default();

    let target_roots: Vec<PathBuf> = if roots.is_empty() {
        project_roots()
    } else {
        roots.to_vec()
    };

    let mut clutter_paths = Vec::new();
    for root in &target_roots {
        scan_dir(root, &mut clutter_paths);
    }
    clutter_paths.sort();
    clutter_paths.dedup();

    if clutter_paths.is_empty() {
        return stats;
    }

    out.heading(if dry_run {
        "🧹 Previewing project clutter cleanup..."
    } else {
        "🧹 Cleaning project clutter..."
    });

    for path in clutter_paths {
        let meta = std::fs::symlink_metadata(&path).ok();
        let size = meta.as_ref().map_or(0, |m| m.len());

        if dry_run {
            out.dry_run(format!(
                "Would remove {} ({})",
                path.display(),
                ui::human_bytes(size)
            ));
            stats.skipped += 1;
            stats.bytes += size;
            continue;
        }

        let is_real_dir = meta.is_some_and(|m| !m.file_type().is_symlink() && m.is_dir());
        let remove_res = if is_real_dir {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };

        match remove_res {
            Ok(()) => {
                out.ok(format!(
                    "Removed {} ({})",
                    path.display(),
                    ui::human_bytes(size)
                ));
                stats.removed += 1;
                stats.bytes += size;
            }
            Err(e) => {
                stats.failed += 1;
                out.failure(format!("Failed to remove {}: {e}", path.display()));
            }
        }
    }

    stats
}

/// CLI entrypoint for `coffee clean-clutter`.
pub fn run(args: &ClutterArgs) -> bool {
    clean_with_roots(args.dry_run, args.quiet, &args.paths).failed == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ds_store_is_clutter() {
        assert!(is_clutter_file(".DS_Store"));
        assert!(!is_clutter_file(".DS_Store.bak"));
    }

    #[test]
    fn tsbuildinfo_is_clutter() {
        assert!(is_clutter_file("tsconfig.tsbuildinfo"));
        assert!(is_clutter_file("build.tsbuildinfo"));
        assert!(!is_clutter_file("tsconfig.json"));
    }

    #[test]
    fn python_bytecode_is_clutter() {
        assert!(is_clutter_file("module.cpython-312.pyc"));
        assert!(is_clutter_file("module.pyo"));
        assert!(!is_clutter_file("module.py"));
    }

    #[test]
    fn debug_logs_are_clutter() {
        assert!(is_clutter_file("npm-debug.log"));
        assert!(is_clutter_file("yarn-error.log"));
        assert!(is_clutter_file("pnpm-debug.log.12345"));
        assert!(!is_clutter_file("application.log"));
        assert!(!is_clutter_file("changelog.md"));
    }

    #[test]
    fn heavy_and_vcs_directories_are_skipped() {
        assert!(is_skippable_dir(".git"));
        assert!(is_skippable_dir("node_modules"));
        assert!(is_skippable_dir("target"));
        assert!(is_skippable_dir("dist"));
        assert!(is_skippable_dir("out"));
        assert!(is_skippable_dir(".cache"));
        assert!(!is_skippable_dir("src"));
        assert!(!is_skippable_dir("apps"));
        assert!(!is_skippable_dir("packages"));
    }

    #[test]
    fn scan_finds_clutter_and_skips_pruned_dirs() {
        let temp = std::env::temp_dir().join(format!("coffee_clutter_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(temp.join("src")).unwrap();
        std::fs::create_dir_all(temp.join("node_modules")).unwrap();

        std::fs::write(temp.join("src/.DS_Store"), "").unwrap();
        std::fs::write(temp.join("src/tsconfig.tsbuildinfo"), "cache").unwrap();
        std::fs::write(temp.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(temp.join("node_modules/.DS_Store"), "").unwrap();

        let mut found = Vec::new();
        scan_dir(&temp, &mut found);

        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|p| p.ends_with(".DS_Store")));
        assert!(found.iter().any(|p| p.ends_with("tsconfig.tsbuildinfo")));
        assert!(!found.iter().any(|p| p.ends_with("main.rs")));

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn overlapping_roots_are_deduplicated() {
        let temp =
            std::env::temp_dir().join(format!("coffee_clutter_dedup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let sub = temp.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join(".DS_Store"), "abc").unwrap();

        let stats = clean_with_roots(true, true, &[temp.clone(), sub]);
        assert_eq!(stats.skipped, 1);
        assert_eq!(stats.bytes, 3);
        assert_eq!(stats.failed, 0);

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    #[cfg(unix)]
    fn result_symlink_must_point_into_nix_store_root() {
        let temp =
            std::env::temp_dir().join(format!("coffee_clutter_symlink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();

        let real_nix = temp.join("result");
        std::os::unix::fs::symlink("/nix/store/abc-pkg", &real_nix).unwrap();
        assert!(is_clutter_symlink(&real_nix));

        let fake_nix = temp.join("result-notes");
        std::os::unix::fs::symlink("/home/user/notes/nix/store/doc", &fake_nix).unwrap();
        assert!(!is_clutter_symlink(&fake_nix));

        let _ = std::fs::remove_dir_all(&temp);
    }
}
