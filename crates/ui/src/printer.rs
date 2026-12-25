//! Quiet-aware terminal output.

use colored::Colorize;
use std::fmt::Display;

const RULE_WIDTH: usize = 50;

/// Quiet-aware output. Failures are exempt and always go to stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Printer {
    quiet: bool,
}

impl Printer {
    /// A printer that emits routine output when `quiet` is false.
    pub fn quiet(quiet: bool) -> Self {
        Self { quiet }
    }

    /// Whether routine output is being suppressed.
    pub fn is_quiet(self) -> bool {
        self.quiet
    }

    /// A cyan, bold section heading.
    pub fn heading(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{}", text.to_string().cyan().bold());
    }

    /// A horizontal separator.
    pub fn rule(&self) {
        if self.quiet {
            return;
        }
        println!("{}", "─".repeat(RULE_WIDTH).bright_black());
    }

    /// Announce a child process that is about to run.
    pub fn step(&self, program: impl Display, args: &[String]) {
        if self.quiet {
            return;
        }
        println!("{} {} {:?}", "▶".blue(), program.to_string().bold(), args);
    }

    /// A successful child process or completed action.
    pub fn ok(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", "✅".green(), text);
    }

    /// Something unexpected that did not stop the run.
    pub fn warn(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", "⚠️".yellow(), text);
    }

    /// A failed child process or action, printed even when quiet to stderr.
    pub fn failure(&self, text: impl Display) {
        eprintln!("  {} {}", "❌".red(), text);
    }

    /// A fatal problem that aborts the whole command, printed even when quiet.
    pub fn fatal(&self, text: impl Display) {
        eprintln!("{} {}", "❌".red(), text);
    }

    /// An action that was skipped because `--dry-run` was given.
    pub fn dry_run(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("  {} {}", "[DRY RUN]".magenta(), text);
    }

    /// A final green, bold result line.
    pub fn success(&self, text: impl Display) {
        if self.quiet {
            return;
        }
        println!("{}", text.to_string().green().bold());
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
        println!("{}", text.to_string().dimmed());
    }
}

#[cfg(test)]
mod tests {
    use super::Printer;

    #[test]
    fn a_quiet_printer_is_flagged_and_a_loud_one_is_not() {
        assert!(Printer::quiet(true).is_quiet());
        assert!(!Printer::quiet(false).is_quiet());
    }

    #[test]
    fn quiet_never_panics_on_any_output_kind() {
        let printer = Printer::quiet(true);
        printer.heading("heading");
        printer.rule();
        printer.step("nh", &["clean".to_string()]);
        printer.ok("ok");
        printer.warn("warn");
        printer.dry_run("dry run");
        printer.success("success");
        printer.line("line");
        printer.note("note");
        printer.failure("failure");
        printer.fatal("fatal");

        let loud = Printer::quiet(false);
        assert!(!loud.is_quiet());
        loud.rule();
    }
}
