//! `coffee analyze` CLI handler.

use crate::progress::ScanProgress;
use crate::{render_table_styled, usage_rows_with_progress, volumes, Volume};
use clap::Args;
use std::io::IsTerminal;
use std::path::PathBuf;
use ui::{self, glyph, Palette, Printer};

const VOLUME_BAR_WIDTH: usize = 12;

/// Arguments for `coffee analyze` (alias: `analyse`).
#[derive(Debug, Args)]
pub struct AnalyzeArgs {
    /// Directories to inspect (default: machine-wide overview skipping external drives)
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Maximum rows to show (static table mode)
    #[arg(long)]
    pub top: Option<usize>,

    /// Output analysis as JSON (JSONL for multiple paths)
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Open the interactive terminal disk explorer (default on a TTY)
    #[arg(short = 'i', long, default_value_t = false)]
    pub interactive: bool,

    /// Disable live stderr progress animation
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Only print warnings
    #[arg(short, long, default_value_t = false)]
    pub quiet: bool,
}

fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.clone());
        for relative in [".cache", ".gradle", ".npm", ".cargo", ".rustup"] {
            roots.push(home.join(relative));
        }
        #[cfg(target_os = "macos")]
        for relative in [
            "Library/Caches",
            "Library/Developer/Xcode/DerivedData",
            "Library/Developer/CoreSimulator",
        ] {
            roots.push(home.join(relative));
        }
    }

    roots.push(PathBuf::from("/nix/store"));
    roots
}

#[cfg(test)]
fn volume_line(volume: &Volume) -> String {
    volume_line_styled(volume, Palette::stdout(false))
}

fn volume_line_styled(volume: &Volume, pal: Palette) -> String {
    let is_low = volume.is_low();
    let is_critical = volume.is_critical();
    let status = if is_critical {
        pal.red(glyph::FAIL)
    } else if is_low {
        pal.yellow(glyph::WARN)
    } else {
        pal.green(glyph::OK)
    };
    let used_fraction = (1.0 - volume.free_fraction()).clamp(0.0, 1.0);
    let fill_sgr = if is_critical {
        "31"
    } else if is_low {
        "33"
    } else {
        "32"
    };
    let bar = pal.bar(used_fraction, VOLUME_BAR_WIDTH, fill_sgr);
    let mount = ui::text::sanitize_terminal(&volume.mount_point);
    let info = volume.to_string();
    let info_styled = if is_critical {
        pal.red(&info)
    } else if is_low {
        pal.yellow(&info)
    } else {
        pal.dim(&info)
    };
    format!("  {status} {mount}  {bar}  {info_styled}")
}

/// Run `coffee analyze` (alias: `analyse`).
pub fn run(args: &AnalyzeArgs) -> bool {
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

    if args.json {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let reports = if args.paths.is_empty() {
            vec![crate::scan::scan_overview(&home)]
        } else {
            args.paths
                .iter()
                .map(|p| crate::scan::scan_dir(p))
                .collect()
        };
        for report in reports {
            match serde_json::to_string(&report) {
                Ok(line) => println!("{line}"),
                Err(err) => {
                    eprintln!("coffee: failed to serialize analysis: {err}");
                    return false;
                }
            }
        }
        return true;
    }

    if args.interactive && args.top.is_some() {
        out.failure("coffee: `--interactive` cannot be combined with `--top`; remove one of them");
        return false;
    }

    let is_interactive_tty = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let wants_tui = !args.quiet && args.top.is_none() && is_interactive_tty;
    if args.interactive && !wants_tui {
        eprintln!("coffee: note: interactive explorer requires a TTY (and not `--quiet`); showing table output");
    }
    if wants_tui {
        #[cfg(feature = "live")]
        {
            let target = args.paths.first().map(PathBuf::as_path);
            let notice = (args.paths.len() > 1)
                .then_some("Showing first path (use --top or --json for multiple paths)");
            let color = ui::color_enabled(ui::ColorStream::Stderr, false);
            return crate::tui::run_explorer(target, color, args.no_progress, notice);
        }
        #[cfg(not(feature = "live"))]
        {
            eprintln!("coffee: interactive explorer was not compiled into this build; falling back to table output");
        }
    }

    let top = args.top.unwrap_or(20);
    out.heading("coffee analyze");
    let pal = out.stdout_palette();

    for volume in volumes() {
        if !args.quiet || volume.is_low() {
            println!("{}", volume_line_styled(&volume, pal));
        }
    }

    // Neither volume-only mode needs to walk the home directory or Nix store.
    if args.quiet || top == 0 {
        return true;
    }
    out.rule();

    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let mut progress = ScanProgress::maybe_enable(
        args.no_progress,
        args.quiet,
        args.json,
        false,
        "coffee analyze",
        "Scanning directories",
    );
    let rows = usage_rows_with_progress(&roots, top, &mut |count, dir| {
        let label = match home.as_deref().and_then(|h| dir.strip_prefix(h).ok()) {
            Some(rel) if rel.as_os_str().is_empty() => "~".into(),
            Some(rel) => format!("~/{}", rel.display()),
            None => dir.display().to_string(),
        };
        progress.update(count, label);
    });
    progress.finish();
    if rows.is_empty() {
        out.success("Nothing above 1 MiB in the scanned directories");
        return true;
    }

    render_table_styled(&rows, pal);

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
        assert!(volume_line(&healthy).contains(ui::glyph::OK));

        let low = Volume {
            available: 15 * 1024 * 1024 * 1024,
            ..healthy.clone()
        };
        assert!(volume_line(&low).contains(ui::glyph::WARN));

        let critical = Volume {
            available: 1024 * 1024 * 1024,
            ..healthy.clone()
        };
        assert!(volume_line(&critical).contains(ui::glyph::FAIL));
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
