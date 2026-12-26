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

/// A fixed prefix has just one possible alignment. Only a `**` can
/// introduce alternatives, and each step needs just the previous row.
pub(super) fn classify_segments(
    mut pat: &[PatternSegment],
    mut segs: &[String],
    case_insensitive: bool,
) -> Option<WhitelistHitKind> {
    use WhitelistHitKind::*;
    while let Some(PatternSegment::Segment(tokens)) = pat.first() {
        let Some((name, rest)) = segs.split_first() else {
            return Some(AncestorOfProtected);
        };
        if !match_segment(tokens, name, case_insensitive) {
            return None;
        }
        pat = &pat[1..];
        segs = rest;
    }
    if pat.is_empty() {
        return Some(if segs.is_empty() {
            Exact
        } else {
            DescendantOfProtected
        });
    }

    // row[j] means that this pattern prefix matches the first j components.
    // A leading ** can absorb the entire remaining path, so a non-exact
    // candidate is at least an ancestor unless a shorter full match wins.
    let n = segs.len();
    let mut row = vec![false; n + 1];
    row[0] = true;
    for segment in pat {
        match segment {
            PatternSegment::DoubleStar => {
                for j in 1..=n {
                    row[j] |= row[j - 1];
                }
            }
            PatternSegment::Segment(tokens) => {
                for j in (1..=n).rev() {
                    row[j] = row[j - 1] && match_segment(tokens, &segs[j - 1], case_insensitive);
                }
                row[0] = false;
            }
        }
    }
    Some(if row[n] {
        Exact
    } else if row[..n].contains(&true) {
        DescendantOfProtected
    } else {
        AncestorOfProtected
    })
}
