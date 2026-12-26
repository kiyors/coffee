//! `coffee space` CLI handler.

use crate::{render_table, usage_rows, volumes, Volume};
use clap::Args;
use std::path::PathBuf;
use ui::{self, Colorize, Printer};

/// Arguments for `coffee space`.
#[derive(Debug, Args)]
pub struct SpaceArgs {
    /// Directories to inspect (default: home, caches and the nix store)
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Maximum rows to show
    #[arg(long, default_value_t = 20)]
    pub top: usize,

    /// Only print warnings
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,
}

fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.clone());
        for relative in [
            "Library/Caches",
            ".cache",
            ".gradle",
            ".npm",
            ".cargo",
            ".rustup",
            "Library/Developer/Xcode/DerivedData",
            "Library/Developer/CoreSimulator",
        ] {
            roots.push(home.join(relative));
        }
    }

    roots.push(PathBuf::from("/nix/store"));
    roots
}

fn volume_line(volume: &Volume) -> String {
    let status = if volume.is_low() { "⚠️" } else { "✅" };
    let line = format!("  {status} {}  {volume}", volume.mount_point);

    if volume.is_low() {
        line.yellow().to_string()
    } else {
        line
    }
}

/// Run `coffee space`.
pub fn run(args: &SpaceArgs) -> bool {
    let out = Printer::quiet(args.quiet);
    let roots = if args.paths.is_empty() {
        default_roots()
    } else {
        args.paths.clone()
    };

    if !args.paths.is_empty() {
        let missing: Vec<&PathBuf> = roots.iter().filter(|root| !root.is_dir()).collect();
        if !missing.is_empty() {
            for root in missing {
                out.failure(format!(
                    "coffee: expected a directory, check the path `{}`",
                    root.display()
                ));
            }
            return false;
        }
    }

    out.heading("📊 Disk usage");

    for volume in volumes() {
        if !args.quiet || volume.is_low() {
            println!("{}", volume_line(&volume));
        }
    }

    // Neither volume-only mode needs to walk the home directory or Nix store.
    if args.quiet || args.top == 0 {
        return true;
    }
    out.rule();

    let rows = usage_rows(&roots, args.top);
    if rows.is_empty() {
        out.success("✨ Nothing above 1 MiB in the scanned directories");
        return true;
    }

    render_table(&rows);

    let total = rows
        .iter()
        .fold(0u64, |sum, row| sum.saturating_add(row.bytes));
    out.note(format!(
        "  {} across {} entries shown (rows may overlap)",
        ui::human_bytes(total),
        rows.len()
    ));

    true
}

#[cfg(test)]
mod tests {
    use super::{default_roots, volume_line};
    use crate::Volume;
    use ui::strip_ansi;

    #[test]
    fn default_roots_are_absolute_and_include_the_nix_store() {
        let roots = default_roots();
        assert!(roots.iter().all(|root| root.is_absolute()));
        assert!(roots.iter().any(|root| root == "/nix/store"));
    }

    #[test]
    fn the_home_directory_is_not_scanned_twice() {
        let roots = default_roots();
        let mut seen = roots.clone();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), roots.len());
    }

    #[test]
    fn a_volume_line_is_marked_bad_only_when_the_volume_is_low() {
        let healthy = Volume {
            mount_point: "/".into(),
            available: 100 * 1024 * 1024 * 1024,
            total: 100 * 1024 * 1024 * 1024,
        };
        assert!(volume_line(&healthy).contains('\u{2705}'));

        let low = Volume {
            available: 1024 * 1024 * 1024,
            ..healthy.clone()
        };
        assert!(volume_line(&low).contains('\u{26a0}'));
    }

    #[test]
    fn a_volume_line_carries_the_mount_point_and_the_free_space() {
        let volume = Volume {
            mount_point: "/System/Volumes/Data".into(),
            available: 30 * 1024 * 1024 * 1024,
            total: 80 * 1024 * 1024 * 1024,
        };
        let plain = strip_ansi(&volume_line(&volume));

        assert!(plain.contains("/System/Volumes/Data"), "{plain}");
        assert!(plain.contains("30.0 GiB free of 80.0 GiB (38%)"), "{plain}");
    }
}
