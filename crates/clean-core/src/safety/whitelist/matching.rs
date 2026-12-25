use super::*;

pub(super) fn expand_tilde(pattern: &str, home: &Path) -> String {
    if pattern == "~" {
        return home.to_string_lossy().into_owned();
    }
    if let Some(rest) = pattern.strip_prefix("~/") {
        let mut s = home.to_string_lossy().into_owned();
        if !s.ends_with('/') {
            s.push('/');
        }
        s.push_str(rest);
        return s;
    }
    pattern.to_string()
}

/// Compile one segment without enabling extglob or backslash escapes.
pub(super) fn compile_segment(raw: &str) -> Vec<SegmentToken> {
    raw.chars()
        .map(|ch| match ch {
            '*' => SegmentToken::Star,
            '?' => SegmentToken::Question,
            // Backslashes, brackets, braces, parens, and extglob prefixes stay literal
            // so nothing can widen a match unexpectedly.
            other => SegmentToken::Literal(other),
        })
        .collect()
}

pub(super) fn split_path_segments(path: &Path) -> (bool, Vec<String>) {
    let is_abs = path.is_absolute();
    let mut segs = Vec::new();
    for comp in path.components() {
        if let Component::Normal(part) = comp {
            segs.push(part.to_string_lossy().into_owned());
        }
    }
    (is_abs, segs)
}

fn chars_eq(a: char, b: char, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

/// Match a single segment token pattern against one concrete segment name.
/// Avoids heap allocation by indexing into `str` only on UTF-8 char boundaries.
fn match_segment(tokens: &[SegmentToken], text: &str, case_insensitive: bool) -> bool {
    let mut ti = 0usize;
    let mut byte_pos = 0usize;
    let mut star_ti: Option<usize> = None;
    let mut star_byte = 0usize;

    while byte_pos < text.len() {
        let ch = text[byte_pos..]
            .chars()
            .next()
            .expect("byte_pos is on a char boundary");
        let next_pos = byte_pos + ch.len_utf8();
        if ti < tokens.len() {
            match tokens[ti] {
                SegmentToken::Star => {
                    star_ti = Some(ti);
                    star_byte = byte_pos;
                    ti += 1;
                    continue;
                }
                SegmentToken::Question => {
                    ti += 1;
                    byte_pos = next_pos;
                    continue;
                }
                SegmentToken::Literal(expected) if chars_eq(expected, ch, case_insensitive) => {
                    ti += 1;
                    byte_pos = next_pos;
                    continue;
                }
                SegmentToken::Literal(_) => {}
            }
        }
        if let Some(st) = star_ti {
            ti = st + 1;
            let skip = text[star_byte..]
                .chars()
                .next()
                .expect("star_byte is on a char boundary");
            star_byte += skip.len_utf8();
            byte_pos = star_byte;
        } else {
            return false;
        }
    }

    while ti < tokens.len() && tokens[ti] == SegmentToken::Star {
        ti += 1;
    }
    ti == tokens.len()
}

/// Evaluate exact, ancestor-of-candidate (protected descendant), and proper-prefix
/// (ancestor of protected pattern) matching in a single flat DP table.
pub(super) fn classify_segments(
    pat: &[PatternSegment],
    segs: &[String],
    case_insensitive: bool,
) -> Option<WhitelistHitKind> {
    let m = pat.len();
    let n = segs.len();
    let cols = n + 1;
    let mut dp = vec![false; (m + 1) * cols];
    dp[0] = true;

    for i in 1..=m {
        if pat[i - 1] == PatternSegment::DoubleStar {
            dp[i * cols] = dp[(i - 1) * cols];
        }
    }

    for i in 1..=m {
        let row = i * cols;
        let prev_row = (i - 1) * cols;
        for j in 1..=n {
            dp[row + j] = match &pat[i - 1] {
                PatternSegment::DoubleStar => dp[prev_row + j] || dp[row + j - 1],
                PatternSegment::Segment(tokens) => {
                    dp[prev_row + j - 1] && match_segment(tokens, &segs[j - 1], case_insensitive)
                }
            };
        }
    }

    let last_row = m * cols;
    if dp[last_row + n] {
        return Some(WhitelistHitKind::Exact);
    }
    if (0..n).any(|j| dp[last_row + j]) {
        return Some(WhitelistHitKind::DescendantOfProtected);
    }
    if (0..m).any(|i| dp[i * cols + n]) {
        return Some(WhitelistHitKind::AncestorOfProtected);
    }
    None
}
