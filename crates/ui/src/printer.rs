//! Quiet-aware terminal output matching coffee's `nh`/`rom`-inspired visual style.

use crate::style::{glyph, Palette};
use std::fmt::Display;

const RULE_WIDTH: usize = 50;

/// Quiet-aware output. Failures are exempt and always go to stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Printer {
    quiet: bool,
    out: Palette,
    err: Palette,
}

impl Printer {
    /// A printer that emits routine output when `quiet` is false, auto-detecting
    /// ANSI color independently for stdout and stderr.
    pub fn quiet(quiet: bool) -> Self {
        Self::quiet_no_color(quiet, false)
    }

    /// A printer that additionally respects an explicit `--no-color` flag.
    pub fn quiet_no_color(quiet: bool, no_color: bool) -> Self {
        Self {
            quiet,
            out: Palette::stdout(no_color),
            err: Palette::stderr(no_color),
        }
    }

    /// A printer with color explicitly enabled or disabled (useful in tests).
    pub const fn with_color(quiet: bool, use_color: bool) -> Self {
        Self {
            quiet,
            out: Palette::new(use_color),
            err: Palette::new(use_color),
        }
    }

    /// Whether routine output is being suppressed.
    pub fn is_quiet(self) -> bool {
        self.quiet
    }

    /// Palette used for stdout lines.
    pub const fn stdout_palette(self) -> Palette {
        self.out
    }

    /// Palette used for stderr lines.
    pub const fn stderr_palette(self) -> Palette {
        self.err
    }

    /// A cyan, bold section heading.
    pub fn heading(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{}", self.out.bold_cyan(&text.to_string()));
    }

    /// A dimmed horizontal separator.
    pub fn rule(&self) {
        if self.quiet {
            return;
        }
        println!("{}", self.out.dim(&"─".repeat(RULE_WIDTH)));
    }

    /// Announce a child process or remote check that is about to run.
    pub fn step(&self, program: impl Display, args: &[String]) {
        if self.quiet {
            return;
        }
        let marker = self.out.blue(glyph::RUN);
        let prog = self.out.bold(&program.to_string());
        if args.is_empty() {
            println!("{marker} {prog}");
        } else {
            let joined = args
                .iter()
                .map(|a| crate::text::sanitize_terminal(a))
                .collect::<Vec<_>>()
                .join(" ");
            println!("{marker} {prog} {}", self.out.dim(&joined));
        }
    }

    /// A successful child process or completed action.
    pub fn ok(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", self.out.green(glyph::OK), text);
    }

    /// An informational detail line.
    pub fn info(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", self.out.blue(glyph::INFO), text);
    }

    /// Something unexpected that did not stop the run.
    pub fn warn(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", self.out.yellow(glyph::WARN), text);
    }

    /// A failed child process or action, printed even when quiet to stderr.
    pub fn failure(&self, text: impl Display) {
        eprintln!("  {} {}", self.err.red(glyph::FAIL), text);
    }

    /// A fatal problem that aborts the whole command, printed even when quiet.
    pub fn fatal(&self, text: impl Display) {
        eprintln!("{} {}", self.err.bold_red(glyph::FAIL), text);
    }

    /// An action that was skipped because `--dry-run` was given.
    pub fn dry_run(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", self.out.magenta("[dry run]"), text);
    }

    /// A final green, bold result line.
    pub fn success(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{}", self.out.bold_green(&text.to_string()));
    }

    /// A plain unadorned line, suppressed when quiet.
    pub fn line(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{text}");
    }

    /// A dimmed explanatory note, suppressed when quiet.
    pub fn note(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{}", self.out.dim(&text.to_string()));
    }
}

#[cfg(test)]
mod tests;
