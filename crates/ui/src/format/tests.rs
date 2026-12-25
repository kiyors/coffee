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

#[test]
fn display_width_uses_unicode_cell_width_for_tables() {
    assert_eq!(display_width("\u{1b}[32m你好\u{1b}[0m"), 4);
    assert_eq!(display_width("\u{1b}[1me\u{0301}\u{1b}[0m"), 1);
    assert_eq!(display_width("🚀"), 2);
}
