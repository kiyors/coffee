use super::*;

pub(super) fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("odd byte count in UTF-16 .strings".to_string());
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16(&units).map_err(|_| "invalid UTF-16 sequence in .strings".to_string())
}

/// Parse OpenStep `"key" = "value";` style `.strings` files, stripping `/* */` and `//` comments.
pub(super) fn parse_old_style_strings(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut pos = 0usize;

    while pos < input.len() {
        skip_strings_ws_and_comments(input, &mut pos);
        if pos >= input.len() {
            break;
        }
        let Some(key) = read_strings_token(input, &mut pos) else {
            break;
        };
        skip_strings_ws_and_comments(input, &mut pos);
        if !input[pos..].starts_with('=') {
            continue;
        }
        pos += 1;
        skip_strings_ws_and_comments(input, &mut pos);
        let Some(val) = read_strings_token(input, &mut pos) else {
            break;
        };
        skip_strings_ws_and_comments(input, &mut pos);
        if input[pos..].starts_with(';') {
            pos += 1;
        }
        map.insert(key, val);
    }

    map
}

fn skip_strings_ws_and_comments(input: &str, pos: &mut usize) {
    while *pos < input.len() {
        let rest = &input[*pos..];
        let trimmed = rest.trim_start();
        if trimmed.len() != rest.len() {
            *pos += rest.len() - trimmed.len();
            continue;
        }
        if let Some(after) = rest.strip_prefix("//") {
            let len = after.find('\n').map_or(after.len(), |n| n + 1);
            *pos += 2 + len;
        } else if let Some(after) = rest.strip_prefix("/*") {
            let len = after.find("*/").map_or(after.len(), |n| n + 2);
            *pos += 2 + len;
        } else {
            break;
        }
    }
}

fn read_hex4(s: &str) -> Option<u16> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 || !bytes[..4].iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u16::from_str_radix(&s[..4], 16).ok()
}

fn read_strings_token(input: &str, pos: &mut usize) -> Option<String> {
    let rest = input.get(*pos..)?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if first == '"' {
        *pos += 1;
        let mut out = String::new();
        while *pos < input.len() {
            let ch = input[*pos..].chars().next()?;
            *pos += ch.len_utf8();
            if ch == '"' {
                return Some(out);
            }
            if ch == '\\' && *pos < input.len() {
                let esc = input[*pos..].chars().next()?;
                *pos += esc.len_utf8();
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'u' | 'U' => {
                        if let Some(hi) = read_hex4(&input[*pos..]) {
                            if let Some(decoded) = char::from_u32(u32::from(hi)) {
                                out.push(decoded);
                                *pos += 4;
                                continue;
                            }
                            // UTF-16 surrogate pair (`\UD83D\UDE00`).
                            if (0xD800..=0xDBFF).contains(&hi) {
                                let after_hi = &input[*pos + 4..];
                                if after_hi.starts_with("\\u") || after_hi.starts_with("\\U") {
                                    if let Some(lo) = read_hex4(&after_hi[2..]) {
                                        if (0xDC00..=0xDFFF).contains(&lo) {
                                            let cp = 0x10000
                                                + ((u32::from(hi) - 0xD800) << 10)
                                                + (u32::from(lo) - 0xDC00);
                                            if let Some(decoded) = char::from_u32(cp) {
                                                out.push(decoded);
                                                *pos += 10;
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        out.push(esc);
                    }
                    '0'..='7' => {
                        let mut val = (esc as u8 - b'0') as u32;
                        let mut count = 1;
                        while count < 3 && *pos < input.len() {
                            let b = input.as_bytes()[*pos];
                            if (b'0'..=b'7').contains(&b) {
                                val = val * 8 + u32::from(b - b'0');
                                *pos += 1;
                                count += 1;
                            } else {
                                break;
                            }
                        }
                        if let Some(decoded) = char::from_u32(val) {
                            out.push(decoded);
                        }
                    }
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        None
    } else {
        let start = *pos;
        while *pos < input.len() {
            let tail = &input[*pos..];
            if tail.starts_with("/*") || tail.starts_with("//") {
                break;
            }
            let ch = tail.chars().next()?;
            if ch.is_whitespace() || ch == '=' || ch == ';' {
                break;
            }
            *pos += ch.len_utf8();
        }
        let tok = &input[start..*pos];
        (!tok.is_empty()).then(|| tok.to_owned())
    }
}
