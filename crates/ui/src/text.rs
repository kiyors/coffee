//! Terminal text sanitization, Unicode cell width, truncation, and padding.
//!
//! Functions in this module are for display only. Callers must keep original
//! bytes or `OsStr` values for matching, hashing, and filesystem operations.
//! [`crate::format::strip_ansi`] is only for trusted styled strings and must
//! not be used as a sanitizer for untrusted input.

use std::ffi::OsStr;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Ellipsis appended when truncating text if it fits within the target width.
pub const ELLIPSIS: &str = "…";

/// Replace control and bidirectional override characters with safe display text.
///
/// Replaces:
/// - `\n`, `\r`, `\t`, `U+2028`, and `U+2029` with a single ASCII space;
/// - ESC (`\x1b`), DEL (`\x7f`), and other C0 controls with `\xNN`;
/// - C1 controls (`U+0080..=U+009F`, including 8-bit CSI/OSC) with `\u{XXXX}`;
/// - bidirectional controls (`U+061C`, `U+200E`, `U+200F`, `U+202A..=U+202E`,
///   `U+2066..=U+2069`) with `\u{XXXX}`.
///
/// ZWJ (`U+200D`) and variation selectors are preserved so emoji sequences
/// render intact.
pub fn sanitize_terminal(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        match ch {
            '\n' | '\r' | '\t' | '\u{2028}' | '\u{2029}' => out.push(' '),
            '\u{0000}'..='\u{001F}' | '\u{007F}' => {
                out.push_str(&format!("\\x{code:02x}"));
            }
            '\u{0080}'..='\u{009F}'
            | '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("\\u{{{code:04x}}}"));
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Sanitize an [`OsStr`] for terminal display using lossy UTF-8 conversion.
///
/// Non-UTF-8 bytes become the Unicode replacement character (`U+FFFD`).
pub fn sanitize_os_str(input: &OsStr) -> String {
    sanitize_terminal(&input.to_string_lossy())
}

/// Compute the terminal cell width of `input` using Unicode width rules.
///
/// Combining marks contribute zero width while CJK and wide emoji occupy two
/// cells. Callers with trusted ANSI-styled text should use
/// [`crate::format::strip_ansi`] first.
pub fn display_width(input: &str) -> usize {
    UnicodeWidthStr::width(input)
}

/// Truncate `input` to fit within `max_width` terminal cells on grapheme
/// boundaries, appending `…` only when it fits.
///
/// Never splits a wide character or combining sequence.
pub fn truncate_to_width(input: &str, max_width: usize) -> String {
    if display_width(input) <= max_width {
        return input.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }

    let ellipsis_width = display_width(ELLIPSIS);
    if max_width < ellipsis_width {
        return String::new();
    }

    let budget = max_width - ellipsis_width;
    let mut out = String::new();
    let mut used = 0;

    for grapheme in input.graphemes(true) {
        let gw = display_width(grapheme);
        if used + gw > budget {
            break;
        }
        out.push_str(grapheme);
        used += gw;
    }

    out.push_str(ELLIPSIS);
    out
}

/// Pad `input` on the right with ASCII spaces until its display width is at
/// least `width`.
pub fn pad_to_width(input: &str, width: usize) -> String {
    let current = display_width(input);
    if current >= width {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len() + (width - current));
    out.push_str(input);
    for _ in 0..(width - current) {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests;
