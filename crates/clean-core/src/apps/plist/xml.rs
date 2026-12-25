use super::*;

// ---------------------------------------------------------------------------
// XML plist parser
// ---------------------------------------------------------------------------

struct XmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> XmlCursor<'a> {
    fn new(src: &'a str) -> Self {
        let trimmed = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self {
            src: trimmed,
            pos: 0,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_trivia(&mut self) {
        loop {
            let trimmed = self.rest().trim_start();
            let diff = self.rest().len() - trimmed.len();
            self.pos += diff;
            if self.rest().starts_with("<!--") {
                if let Some(end) = self.rest().find("-->") {
                    self.pos += end + 3;
                    continue;
                }
            }
            if self.rest().starts_with("<?") {
                if let Some(end) = self.rest().find("?>") {
                    self.pos += end + 2;
                    continue;
                }
            }
            if self.rest().starts_with("<!DOCTYPE") || self.rest().starts_with("<!doctype") {
                if let Some(end) = find_doctype_end(self.rest()) {
                    self.pos += end + 1;
                    continue;
                }
            }
            break;
        }
    }

    fn read_tag(&mut self) -> Result<XmlTag<'a>, String> {
        self.skip_trivia();
        if !self.rest().starts_with('<') {
            return Err("expected XML tag".to_string());
        }
        let after_lt = &self.rest()[1..];
        let gt = find_tag_end(after_lt).ok_or_else(|| "unterminated XML tag".to_string())?;
        let raw = after_lt[..gt].trim();
        self.pos += 1 + gt + 1;

        if let Some(name) = raw.strip_prefix('/') {
            return Ok(XmlTag::Close(name.trim()));
        }
        if let Some(inner) = raw.strip_suffix('/') {
            let name = inner.split_whitespace().next().unwrap_or("");
            return Ok(XmlTag::Empty(name));
        }
        let name = raw.split_whitespace().next().unwrap_or("");
        Ok(XmlTag::Open(name))
    }

    fn peek_close_tag(&self, expected: &str) -> Option<usize> {
        let rest = self.rest();
        let after_lt = rest.strip_prefix("</")?;
        let gt = find_tag_end(after_lt)?;
        let name = after_lt[..gt].trim();
        (name == expected).then_some(2 + gt + 1)
    }

    fn read_text_until_close(&mut self, close_tag: &str) -> Result<String, String> {
        let rest = self.rest();
        let mut scan = 0usize;
        while scan < rest.len() {
            let slice = &rest[scan..];
            if let Some(after) = slice.strip_prefix("<![CDATA[") {
                let end = after
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA section".to_string())?;
                scan += "<![CDATA[".len() + end + 3;
                continue;
            }
            if let Some(after) = slice.strip_prefix("<!--") {
                let end = after
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_string())?;
                scan += "<!--".len() + end + 3;
                continue;
            }
            if let Some(after_close) = slice.strip_prefix("</") {
                let after_ws = after_close.trim_start();
                if let Some(after_name) = after_ws.strip_prefix(close_tag) {
                    let after_name_ws = after_name.trim_start();
                    if after_name_ws.starts_with('>') {
                        let consumed_close = (rest.len() - after_name_ws.len()) + 1 - scan;
                        let raw = &rest[..scan];
                        self.pos += scan + consumed_close;
                        return decode_xml_text(raw);
                    }
                }
            }
            let step = slice.chars().next().map_or(1, char::len_utf8);
            let Some(next_lt) = slice[step..].find('<') else {
                break;
            };
            scan += step + next_lt;
        }
        Err(format!("missing closing </{close_tag}> tag"))
    }

    fn parse_value(&mut self, depth: usize) -> Result<PlistValue, String> {
        if depth > MAX_NESTING_DEPTH {
            return Err("XML plist exceeds maximum nesting depth".to_string());
        }
        let tag = self.read_tag()?;
        match tag {
            XmlTag::Empty("true") => Ok(PlistValue::Bool(true)),
            XmlTag::Empty("false") => Ok(PlistValue::Bool(false)),
            XmlTag::Empty("string") => Ok(PlistValue::String(String::new())),
            XmlTag::Empty("dict") => Ok(PlistValue::Dict(BTreeMap::new())),
            XmlTag::Empty("array") => Ok(PlistValue::Array(Vec::new())),
            XmlTag::Empty("data") => Ok(PlistValue::Data(Vec::new())),
            XmlTag::Empty("date") => Ok(PlistValue::Null),
            XmlTag::Open("string") => {
                let text = self.read_text_until_close("string")?;
                Ok(PlistValue::String(text))
            }
            XmlTag::Open("integer") => {
                let text = self.read_text_until_close("integer")?;
                let val = text
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| format!("invalid integer `{text}`"))?;
                Ok(PlistValue::Integer(val))
            }
            XmlTag::Open("real") => {
                let text = self.read_text_until_close("real")?;
                let val = text
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("invalid real `{text}`"))?;
                Ok(PlistValue::Real(val))
            }
            XmlTag::Open("data") => {
                let text = self.read_text_until_close("data")?;
                let bytes = decode_base64(&text)?;
                Ok(PlistValue::Data(bytes))
            }
            XmlTag::Open("date") => {
                let _ = self.read_text_until_close("date")?;
                Ok(PlistValue::Null)
            }
            XmlTag::Open("array") => {
                let mut items = Vec::new();
                loop {
                    self.skip_trivia();
                    if let Some(len) = self.peek_close_tag("array") {
                        self.pos += len;
                        break;
                    }
                    items.push(self.parse_value(depth + 1)?);
                }
                Ok(PlistValue::Array(items))
            }
            XmlTag::Open("dict") => {
                let mut map = BTreeMap::new();
                loop {
                    self.skip_trivia();
                    if let Some(len) = self.peek_close_tag("dict") {
                        self.pos += len;
                        break;
                    }
                    let key = match self.read_tag()? {
                        XmlTag::Open("key") => self.read_text_until_close("key")?,
                        XmlTag::Empty("key") => String::new(),
                        other => {
                            return Err(format!("expected <key> inside <dict>, got {other:?}"))
                        }
                    };
                    let val = self.parse_value(depth + 1)?;
                    map.insert(key, val);
                }
                Ok(PlistValue::Dict(map))
            }
            other => Err(format!("unexpected XML plist tag {other:?}")),
        }
    }
}

fn find_tag_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn find_doctype_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut bracket_depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'[' => bracket_depth += 1,
            None if b == b']' && bracket_depth > 0 => bracket_depth -= 1,
            None if b == b'>' && bracket_depth == 0 => return Some(i),
            None => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
enum XmlTag<'a> {
    Open(&'a str),
    Close(&'a str),
    Empty(&'a str),
}

pub(super) fn parse_xml_plist(text: &str) -> Result<PlistValue, String> {
    let mut cur = XmlCursor::new(text);
    let val = match cur.read_tag()? {
        XmlTag::Open("plist") => {
            let v = cur.parse_value(0)?;
            match cur.read_tag()? {
                XmlTag::Close("plist") => v,
                other => return Err(format!("expected closing </plist>, got {other:?}")),
            }
        }
        XmlTag::Empty("plist") => PlistValue::Null,
        other => return Err(format!("expected root <plist> element, got {other:?}")),
    };
    cur.skip_trivia();
    if !cur.rest().is_empty() {
        return Err("unexpected trailing content after </plist>".to_string());
    }
    Ok(val)
}

pub(super) fn decode_xml_text(raw: &str) -> Result<String, String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        let next_cdata = rest.find("<![CDATA[");
        let next_amp = rest.find('&');
        match (next_cdata, next_amp) {
            (Some(ci), ai) if ai.is_none_or(|a| ci < a) => {
                out.push_str(&rest[..ci]);
                let after_cdata = &rest[ci + "<![CDATA[".len()..];
                let end = after_cdata
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA section".to_string())?;
                out.push_str(&after_cdata[..end]);
                rest = &after_cdata[end + 3..];
            }
            (_, Some(amp)) => {
                out.push_str(&rest[..amp]);
                let after = &rest[amp + 1..];
                let semi = after
                    .find(';')
                    .ok_or_else(|| "unterminated XML entity reference".to_string())?;
                let entity = &after[..semi];
                match entity {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" => out.push('\''),
                    num if num.starts_with("#x") || num.starts_with("#X") => {
                        let code = u32::from_str_radix(&num[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| format!("invalid XML hex entity `&{entity};`"))?;
                        out.push(code);
                    }
                    num if num.starts_with('#') => {
                        let code = num[1..]
                            .parse::<u32>()
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| format!("invalid XML numeric entity `&{entity};`"))?;
                        out.push(code);
                    }
                    _ => return Err(format!("unknown XML entity `&{entity};`")),
                }
                rest = &after[semi + 1..];
            }
            (None, None) => {
                out.push_str(rest);
                break;
            }
            _ => unreachable!(),
        }
    }
    Ok(out)
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut seen_pad = false;

    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            seen_pad = true;
            buf[len] = 0xFF;
            len += 1;
        } else {
            if seen_pad {
                return Err(
                    "invalid base64 data inside <data>: unexpected character after padding"
                        .to_string(),
                );
            }
            let val = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => {
                    return Err(format!(
                        "invalid base64 character `{}` inside <data>",
                        b as char
                    ))
                }
            };
            buf[len] = val;
            len += 1;
        }
        if len == 4 {
            if buf[0] == 0xFF || buf[1] == 0xFF {
                return Err("invalid base64 padding inside <data>".to_string());
            }
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if buf[2] != 0xFF {
                out.push((buf[1] << 4) | (buf[2] >> 2));
                if buf[3] != 0xFF {
                    out.push((buf[2] << 6) | buf[3]);
                }
            } else if buf[3] != 0xFF {
                return Err("invalid base64 padding inside <data>".to_string());
            }
            len = 0;
        }
    }
    if len != 0 {
        return Err("truncated base64 data inside <data>".to_string());
    }
    Ok(out)
}
