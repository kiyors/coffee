//! Extract tokens and byte spans for edits without evaluating the package.

use super::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Token<'a> {
    Ident(&'a str),
    Str { value: String, span: Span },
    Equals,
    Semi,
    Dot,
    LBrace,
    RBrace,
    Other,
}

pub(super) fn tokenize_nix(input: &str) -> Vec<Token<'_>> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }

        if b == b'"' {
            let content_start = i + 1;
            i += 1;
            let mut value = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if let Some(escaped) = input[i..].chars().next() {
                        value.push(match escaped {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        });
                        i += escaped.len_utf8();
                    }
                    continue;
                }
                if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
                    let interp_start = i;
                    i += 2;
                    let mut depth = 1usize;
                    while i < bytes.len() && depth > 0 {
                        match bytes[i] {
                            b'{' => depth += 1,
                            b'}' => depth -= 1,
                            b'"' => {
                                i += 1;
                                while i < bytes.len() && bytes[i] != b'"' {
                                    if bytes[i] == b'\\' {
                                        i += 1;
                                    }
                                    i += 1;
                                }
                                if i >= bytes.len() {
                                    // An unfinished interpolation has no safe edit span.
                                    return tokens;
                                }
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    value.push_str(&input[interp_start..i]);
                    continue;
                }
                if bytes[i] == b'"' {
                    let content_end = i;
                    i += 1;
                    tokens.push(Token::Str {
                        value,
                        span: Span {
                            start: content_start,
                            end: content_end,
                        },
                    });
                    break;
                }
                // A dollar outside interpolation (e.g. "$HOME") is literal.
                // Consume it here so the chunk scan always advances.
                if bytes[i] == b'$' {
                    value.push('$');
                    i += 1;
                    continue;
                }
                let ch_start = i;
                while i < bytes.len() && !matches!(bytes[i], b'\\' | b'$' | b'"') {
                    i += 1;
                }
                value.push_str(&input[ch_start..i]);
            }
            continue;
        }

        if b == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    if matches!(bytes.get(i + 2), Some(b'\'' | b'$' | b'\\')) {
                        i += 3;
                        continue;
                    }
                    i += 2;
                    break;
                }
                i += 1;
            }
            tokens.push(Token::Other);
            continue;
        }

        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            tokens.push(Token::Ident(&input[start..i]));
            continue;
        }
        tokens.push(match b {
            b'=' => Token::Equals,
            b';' => Token::Semi,
            b'.' => Token::Dot,
            b'{' => Token::LBrace,
            b'}' => Token::RBrace,
            _ => Token::Other,
        });
        i += 1;
    }

    tokens
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'\'')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_dollars_and_escaped_unicode_preserve_edit_spans() {
        let input = r#""$HOME/\☕/\${name}/$""#;
        let tokens = tokenize_nix(input);
        let [Token::Str { value, span }] = tokens.as_slice() else {
            panic!("missing string")
        };
        assert_eq!(value, "$HOME/☕/${name}/$");
        assert_eq!(&input[span.start..span.end], &input[1..input.len() - 1]);
    }

    #[test]
    fn truncated_interpolated_quotes_have_no_edit_span() {
        for input in [r#""${"open"#, r#""${"open\"#] {
            assert!(tokenize_nix(input).is_empty());
        }
    }
}
