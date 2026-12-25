use super::{display_width, pad_to_width, sanitize_os_str, sanitize_terminal, truncate_to_width};

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;

#[test]
fn sanitize_replaces_controls_esc_csi_osc_del_newline_and_tab() {
    assert_eq!(sanitize_terminal("a\nb\rc\td"), "a b c d");
    assert_eq!(
        sanitize_terminal("\x00\x07\x1b\x7f"),
        "\\x00\\x07\\x1b\\x7f"
    );
    assert_eq!(
        sanitize_terminal("\x1b[31mred\x1b[0m"),
        "\\x1b[31mred\\x1b[0m"
    );
    assert_eq!(
        sanitize_terminal("\x1b]0;title\x07ok"),
        "\\x1b]0;title\\x07ok"
    );
    assert_eq!(
        sanitize_terminal("\u{009b}31mcsi\u{009d}osc"),
        "\\u{009b}31mcsi\\u{009d}osc"
    );
    assert_eq!(sanitize_terminal("a\u{2028}b\u{2029}c"), "a b c");
}

#[test]
fn sanitize_replaces_bidi_controls_and_preserves_emoji_zwj() {
    let bidi =
        "safe\u{202e}gnp.exe\u{202c}\u{200e}\u{200f}\u{061c}\u{2066}\u{2067}\u{2068}\u{2069}";
    let sanitized = sanitize_terminal(bidi);
    assert!(!sanitized.chars().any(|c| matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )));
    assert!(sanitized.contains("\\u{202e}"));
    assert!(sanitized.contains("\\u{2066}"));

    let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
    assert_eq!(sanitize_terminal(family), family);
}

#[test]
fn sanitize_os_str_handles_invalid_utf8_lossily() {
    #[cfg(unix)]
    {
        let raw = OsStr::from_bytes(b"ok-\xff-\x1b[31m");
        assert_eq!(sanitize_os_str(raw), "ok-\u{fffd}-\\x1b[31m");
    }
    #[cfg(not(unix))]
    {
        let _ = sanitize_os_str;
    }
}

#[test]
fn display_width_handles_cjk_emoji_and_combining_marks() {
    assert_eq!(display_width(""), 0);
    assert_eq!(display_width("abc"), 3);
    assert_eq!(display_width("你好"), 4);
    assert_eq!(display_width("e\u{0301}"), 1);
    assert_eq!(display_width("café"), 4);
    assert_eq!(display_width("cafe\u{0301}"), 4);
    assert_eq!(display_width("🚀"), 2);
    assert_eq!(display_width("a🚀b"), 4);
    assert_eq!(display_width("…"), 1);
}

#[test]
fn truncate_respects_graphemes_and_wide_chars() {
    assert_eq!(truncate_to_width("hello", 5), "hello");
    assert_eq!(truncate_to_width("hello", 10), "hello");
    assert_eq!(truncate_to_width("hello", 0), "");
    assert_eq!(truncate_to_width("hello", 1), "…");
    assert_eq!(truncate_to_width("hello", 3), "he…");

    // CJK wide characters must never be split.
    assert_eq!(truncate_to_width("你好世界", 4), "你…");
    assert_eq!(truncate_to_width("你好世界", 5), "你好…");
    assert_eq!(truncate_to_width("你好世界", 2), "…");
    assert_eq!(truncate_to_width("你好世界", 1), "…");

    // Combining sequences stay intact as a single grapheme.
    let combined = "e\u{0301}x";
    assert_eq!(truncate_to_width(combined, 2), combined);
    assert_eq!(truncate_to_width(combined, 1), "…");
    let two_combined = "a\u{0301}b\u{0301}c";
    assert_eq!(truncate_to_width(two_combined, 2), "a\u{0301}…");

    // Emoji are not split.
    assert_eq!(truncate_to_width("🚀🔥", 3), "🚀…");
    assert_eq!(truncate_to_width("🚀🔥", 2), "…");
    assert_eq!(truncate_to_width("🚀", 2), "🚀");
}

#[test]
fn pad_to_width_uses_cell_width() {
    assert_eq!(pad_to_width("hi", 5), "hi   ");
    assert_eq!(pad_to_width("你好", 6), "你好  ");
    assert_eq!(pad_to_width("你好", 4), "你好");
    assert_eq!(pad_to_width("你好", 2), "你好");
    assert_eq!(pad_to_width("e\u{0301}", 3), "e\u{0301}  ");
}
