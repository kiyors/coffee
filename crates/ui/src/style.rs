//! Shared ANSI palette, stream-aware color detection, and glyph constants.
//!
//! All styling uses explicit SGR escape sequences controlled by [`Palette`]
//! rather than process-global terminal state, so tests stay race-free and
//! `--no-color`, `NO_COLOR`, and non-TTY redirection are honored consistently.

use std::io::{self, IsTerminal};

/// Standard glyph vocabulary shared across live progress, reports, and printers.
pub mod glyph {
    pub const RUN: &str = "▸";
    pub const OK: &str = "✓";
    pub const FAIL: &str = "✗";
    pub const WARN: &str = "▲";
    pub const INFO: &str = "·";
    pub const SKIP: &str = "-";
    pub const CANCEL: &str = "!";
    pub const WAIT: &str = "⏸";
    pub const TIME: &str = "⏱";
    pub const TOTAL: &str = "Σ";
    pub const BAR_FILL: &str = "━";
    pub const BAR_EMPTY: &str = "─";
}

/// Output stream checked when deciding whether to emit ANSI colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorStream {
    Stdout,
    Stderr,
}

/// Return `true` when `NO_COLOR` is set to a non-empty value.
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Return `true` when `TERM` is set to `dumb`.
pub fn term_is_dumb_from_env() -> bool {
    std::env::var_os("TERM").is_some_and(|term| term == "dumb")
}

/// Resolve whether ANSI color escapes should be written to `stream`.
pub fn color_enabled(stream: ColorStream, no_color_flag: bool) -> bool {
    if no_color_flag || no_color_from_env() || term_is_dumb_from_env() {
        return false;
    }
    match stream {
        ColorStream::Stdout => io::stdout().is_terminal(),
        ColorStream::Stderr => io::stderr().is_terminal(),
    }
}

/// Minimal ANSI styling helper independent of process-global state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    enabled: bool,
}

impl Palette {
    /// Create a palette with color explicitly enabled or disabled.
    pub const fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    /// Create a palette configured for stdout.
    pub fn stdout(no_color_flag: bool) -> Self {
        Self::new(color_enabled(ColorStream::Stdout, no_color_flag))
    }

    /// Create a palette configured for stderr.
    pub fn stderr(no_color_flag: bool) -> Self {
        Self::new(color_enabled(ColorStream::Stderr, no_color_flag))
    }

    /// Whether ANSI styling sequences are emitted.
    pub const fn enabled(self) -> bool {
        self.enabled
    }

    /// Wrap non-empty `text` with the given SGR parameter list when enabled.
    pub fn paint(self, sgr: &str, text: &str) -> String {
        if self.enabled && !text.is_empty() {
            format!("\x1b[{sgr}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    pub fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }

    pub fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }

    pub fn red(self, text: &str) -> String {
        self.paint("31", text)
    }

    pub fn green(self, text: &str) -> String {
        self.paint("32", text)
    }

    pub fn yellow(self, text: &str) -> String {
        self.paint("33", text)
    }

    pub fn blue(self, text: &str) -> String {
        self.paint("34", text)
    }

    pub fn magenta(self, text: &str) -> String {
        self.paint("35", text)
    }

    pub fn cyan(self, text: &str) -> String {
        self.paint("36", text)
    }

    pub fn bold_red(self, text: &str) -> String {
        self.paint("1;31", text)
    }

    pub fn bold_green(self, text: &str) -> String {
        self.paint("1;32", text)
    }

    pub fn bold_yellow(self, text: &str) -> String {
        self.paint("1;33", text)
    }

    pub fn bold_cyan(self, text: &str) -> String {
        self.paint("1;36", text)
    }

    /// Render a horizontal `━`/`─` bar of `width` cells filled to `fraction`.
    ///
    /// Mirrors rom's half-cell leading edge: the last filled cell is `╸` so a
    /// gap always separates the heavy fill from the light track.
    pub fn bar(self, fraction: f64, width: usize, fill_sgr: &str) -> String {
        let clamped = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let filled = ((clamped * width as f64).floor() as usize).min(width);
        let mut out = String::new();
        if filled > 0 {
            let mut fill = glyph::BAR_FILL.repeat(filled - 1);
            fill.push('╸');
            out.push_str(&self.paint(fill_sgr, &fill));
        }
        let empty = width.saturating_sub(filled);
        if empty > 0 {
            out.push_str(&self.dim(&glyph::BAR_EMPTY.repeat(empty)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_emits_no_escapes_when_disabled() {
        let pal = Palette::new(false);
        assert_eq!(pal.bold("hi"), "hi");
        assert_eq!(pal.dim("hi"), "hi");
        assert_eq!(pal.bold_cyan("hi"), "hi");
        assert_eq!(pal.bar(0.5, 8, "32"), "━━━╸────");
        assert!(!pal.bar(0.5, 8, "32").contains('\x1b'));
    }

    #[test]
    fn palette_styles_non_empty_text_when_enabled() {
        let pal = Palette::new(true);
        assert_eq!(pal.bold(""), "");
        assert_eq!(pal.green("ok"), "\x1b[32mok\x1b[0m");
        let bar = pal.bar(0.5, 8, "32");
        assert_eq!(crate::strip_ansi(&bar), "━━━╸────");
        assert!(bar.contains("\x1b[32m━━━╸\x1b[0m"));
        assert!(bar.contains("\x1b[2m────\x1b[0m"));
    }

    #[test]
    fn bar_clamps_out_of_range_and_non_finite_fractions() {
        let pal = Palette::new(false);
        assert_eq!(pal.bar(-1.0, 4, "32"), "────");
        assert_eq!(pal.bar(2.0, 4, "32"), "━━━╸");
        assert_eq!(pal.bar(f64::NAN, 4, "32"), "────");
        assert_eq!(pal.bar(f64::INFINITY, 4, "32"), "────");
    }
}
