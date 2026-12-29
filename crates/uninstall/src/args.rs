//! Clap arguments, validation, and interactive selector for `coffee uninstall` (plan section 7.4).

use super::data::DataMode;
use super::inventory::InstalledApp;
use clap::Args;
use std::io::{BufRead, Write};
use ui::text::sanitize_terminal;

/// CLI arguments for `coffee uninstall`.
#[derive(Debug, Clone, Default, Args)]
pub struct UninstallArgs {
    /// App names, bundle IDs, or `.app` paths (use `--` to end options).
    #[arg(value_name = "APP", conflicts_with = "list")]
    pub apps: Vec<String>,

    /// List installed apps with path, bundle ID, and size when measurable (read-only).
    #[arg(long, default_value_t = false, conflicts_with = "apps")]
    pub list: bool,

    /// Build and print the sealed plan without modifying anything.
    #[arg(short = 'n', long, default_value_t = false)]
    pub dry_run: bool,

    /// Skip interactive confirmation (required for non-TTY mutation).
    #[arg(short = 'y', long, default_value_t = false)]
    pub yes: bool,

    /// Delete directly instead of moving to Trash (irreversible; requires typed `yes` on TTY).
    #[arg(long, default_value_t = false)]
    pub permanent: bool,

    /// Preselect owned personal data rows except holdbacks.
    #[arg(long, default_value_t = false, conflicts_with = "keep_data")]
    pub with_data: bool,

    /// Remove only the app bundle; keep all data rows.
    #[arg(long, default_value_t = false, conflicts_with = "with_data")]
    pub keep_data: bool,

    /// Emit a single versioned JSON document to stdout and disable live progress.
    #[arg(long, default_value_t = false)]
    pub json: bool,

    /// Suppress routine human output and progress (errors and JSON are unaffected).
    #[arg(short = 'q', long, default_value_t = false)]
    pub quiet: bool,

    /// Disable live progress output even on a TTY.
    #[arg(long, default_value_t = false)]
    pub no_progress: bool,

    /// Disable colored output.
    #[arg(long, default_value_t = false)]
    pub no_color: bool,

    /// Include proof, guard, and exclusion details in human output.
    #[arg(short = 'v', long, default_value_t = false)]
    pub verbose: bool,
}

impl UninstallArgs {
    /// Resolve the active [`DataMode`] from `--with-data` / `--keep-data` flags.
    pub fn data_mode(&self) -> DataMode {
        if self.keep_data {
            DataMode::KeepData
        } else if self.with_data {
            DataMode::WithData
        } else {
            DataMode::Own
        }
    }

    /// Validate argument combinations independent of filesystem state.
    pub fn validate(&self, is_tty: bool) -> Result<(), String> {
        if self.list && !self.apps.is_empty() {
            return Err(
                "coffee: `--list` cannot be combined with APP arguments; pass either `--list` or app targets"
                    .to_string(),
            );
        }
        if self.with_data && self.keep_data {
            return Err(
                "coffee: `--with-data` and `--keep-data` conflict; pass at most one".to_string(),
            );
        }
        if !self.list && self.apps.is_empty() && !is_tty {
            return Err(
                "coffee: `coffee uninstall` requires an APP argument (or `--list`) in non-interactive mode; run `coffee uninstall --list` to inspect installed apps"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Interactive numbered selector shown on a TTY when no app argument and no `--list` were given.
///
/// Defaults to cancel on empty input, `q`, EOF, or invalid input. Protected apps
/// are displayed with a `[protected]` marker and cannot be chosen.
pub fn prompt_app_selection<R: BufRead, W: Write>(
    apps: &[InstalledApp],
    reader: &mut R,
    writer: &mut W,
) -> Option<usize> {
    prompt_app_selection_styled(apps, false, reader, writer)
}

/// Like [`prompt_app_selection`], optionally applying ANSI colors to numbers,
/// metadata, and protected tags.
pub fn prompt_app_selection_styled<R: BufRead, W: Write>(
    apps: &[InstalledApp],
    use_color: bool,
    reader: &mut R,
    writer: &mut W,
) -> Option<usize> {
    let pal = ui::Palette::new(use_color);
    if apps.is_empty() {
        let _ = writeln!(writer, "No installed applications found.");
        return None;
    }

    let _ = writeln!(writer, "{}", pal.bold("Installed applications:"));
    for (idx, app) in apps.iter().enumerate() {
        let name = sanitize_terminal(&app.display_name);
        let id = app
            .bundle_id
            .as_deref()
            .map(sanitize_terminal)
            .unwrap_or_else(|| "-".to_string());
        let size = if app.estimate.unknown {
            "unmeasured".to_string()
        } else {
            ui::human_bytes(app.estimate.allocated)
        };
        let is_protected = app.protected || app.read_only;
        let num = pal.cyan(&format!("{:>3})", idx + 1));
        let tag = if is_protected {
            format!(" {}", pal.yellow("[protected]"))
        } else {
            String::new()
        };
        let name_styled = if is_protected {
            pal.dim(&name)
        } else {
            pal.bold(&name)
        };
        let meta = pal.dim(&format!(
            "({id}) — {size} — {}",
            sanitize_terminal(&app.path.to_string_lossy())
        ));
        let _ = writeln!(writer, "  {num} {name_styled} {meta}{tag}");
    }
    let _ = write!(
        writer,
        "{}",
        pal.bold("Select app number to uninstall [default: cancel]: ")
    );
    let _ = writer.flush();

    let mut line = String::new();
    match clean::safety::proc_exec::read_line_interruptible(reader, &mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("q") {
                return None;
            }
            let choice: usize = trimmed.parse().ok()?;
            if choice == 0 || choice > apps.len() {
                return None;
            }
            let selected = choice - 1;
            if apps[selected].protected || apps[selected].read_only {
                let _ = writeln!(
                    writer,
                    "coffee: `{}` is a protected system app and cannot be uninstalled",
                    sanitize_terminal(&apps[selected].display_name)
                );
                return None;
            }
            Some(selected)
        }
    }
}

/// The global confirmation and --yes never authorize a held personal data row.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn prompt_holdback(
    path: &std::path::Path,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> bool {
    prompt_holdback_styled(path, false, reader, writer)
}

pub(super) fn prompt_holdback_styled(
    path: &std::path::Path,
    use_color: bool,
    reader: &mut impl BufRead,
    writer: &mut impl Write,
) -> bool {
    let pal = ui::Palette::new(use_color);
    let mut answer = String::new();
    let label = pal.bold_yellow("Include protected personal data");
    let tail = pal.bold("Type yes to include [default: keep] ");
    write!(
        writer,
        "{label} at `{}`? {tail}",
        ui::text::sanitize_os_str(path.as_os_str())
    )
    .is_ok()
        && writer.flush().is_ok()
        && clean::safety::proc_exec::read_line_interruptible(reader, &mut answer).is_ok()
        && answer.trim() == "yes"
}

#[cfg(test)]
#[test]
fn holdbacks_require_full_explicit_selection() {
    for (answer, allowed) in [("y", false), ("", false), ("no", false), ("yes", true)] {
        let mut out = Vec::new();
        assert_eq!(
            prompt_holdback(
                std::path::Path::new("user/\x1b[2J"),
                &mut answer.as_bytes(),
                &mut out
            ),
            allowed
        );
        assert!(!out.contains(&0x1b));
    }
}
