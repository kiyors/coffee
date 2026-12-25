//! Size formatting and ANSI text helpers.

/// Render a byte count in binary units, e.g. `1.4 GiB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Remove CSI and OSC ANSI escape sequences from `input`.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    // CSI ends with a byte in 0x40..=0x7E.
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    // OSC ends with BEL (\x07) or ST (\x1b\\).
                    while let Some(c) = chars.next() {
                        if c == '\u{07}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    // Leave unrelated text intact after a stray ESC.
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// Printable width of a cell, ignoring any ANSI escapes it may contain.
pub(crate) fn display_width(cell: &str) -> usize {
    strip_ansi(cell).chars().count()
}

#[cfg(test)]
mod tests {
    use super::{display_width, human_bytes, strip_ansi};

    #[test]
    fn bytes_below_one_kib_are_shown_exactly() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1023), "1023 B");
    }

    #[test]
    fn larger_values_scale_to_binary_units() {
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }

    #[test]
    fn absurdly_large_values_saturate_at_the_largest_unit() {
        assert_eq!(human_bytes(u64::MAX), "16777216.0 TiB");
    }

    #[test]
    fn ansi_escapes_do_not_count_towards_width() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("\u{1b}[31mabc\u{1b}[0m"), 3);
        assert_eq!(display_width("\u{1b}[1m\u{1b}[31mab\u{1b}[27m\u{1b}[0m"), 2);
        assert_eq!(strip_ansi("\u{1b}[31mabc\u{1b}[0m"), "abc");
        assert_eq!(strip_ansi("\u{1b}]0;window title\u{07}ok"), "ok");
        assert_eq!(
            strip_ansi("\u{1b}]8;;https://x\u{1b}\\link\u{1b}]8;;\u{1b}\\"),
            "link"
        );
        assert_eq!(strip_ansi("\u{1b}plain"), "plain");
    }
}
