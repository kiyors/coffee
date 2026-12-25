//! Dependency-free Apple property list (`XML` and `bplist00`) and `.strings` parser.
//!
//! Used by `coffee uninstall` to read app `Info.plist`, localized `InfoPlist.strings`,
//! container metadata plists, and user `LaunchAgents/*.plist` without adding new
//! crate dependencies. Malformed, oversized, or deeply nested inputs fail closed
//! by returning `Err`.

use std::collections::BTreeMap;
use std::path::Path;

/// Hard cap on plist file size to avoid unbounded memory allocation.
const MAX_PLIST_BYTES: usize = 8 * 1024 * 1024;
/// Hard cap on XML/binary nesting depth.
const MAX_NESTING_DEPTH: usize = 64;

/// Subset of Apple property list values needed for uninstall inspection.
#[derive(Debug, Clone, PartialEq)]
pub enum PlistValue {
    Dict(BTreeMap<String, PlistValue>),
    Array(Vec<PlistValue>),
    String(String),
    Bool(bool),
    Integer(i64),
    Real(f64),
    Data(Vec<u8>),
    Null,
}

impl PlistValue {
    pub fn as_dict(&self) -> Option<&BTreeMap<String, PlistValue>> {
        match self {
            Self::Dict(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[PlistValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.as_dict()?.get(key)?.as_str()
    }

    pub fn get_string_array(&self, key: &str) -> Option<Vec<&str>> {
        let items = self.as_dict()?.get(key)?.as_array()?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            if let Some(s) = item.as_str() {
                out.push(s);
            }
        }
        Some(out)
    }
}

/// Read and parse an XML or binary (`bplist00`) plist file without following symlinks.
pub fn parse_plist_file(path: &Path) -> Result<PlistValue, String> {
    let bytes = crate::fs_util::read_file_bounded_nofollow(path, MAX_PLIST_BYTES as u64)
        .map_err(|err| format!("coffee: failed to read plist `{}`: {err}", path.display()))?;
    parse_plist_bytes(&bytes)
        .map_err(|err| format!("coffee: failed to parse plist `{}`: {err}", path.display()))
}

/// Parse XML or binary (`bplist00`) plist bytes.
pub fn parse_plist_bytes(bytes: &[u8]) -> Result<PlistValue, String> {
    if bytes.len() > MAX_PLIST_BYTES {
        return Err("plist exceeds size limit".to_string());
    }
    if bytes.starts_with(b"bplist00") {
        return parse_bplist(bytes);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "plist is not valid UTF-8".to_string())?;
    parse_xml_plist(text)
}

/// Read and parse a localized `InfoPlist.strings` file (supports UTF-8, UTF-16LE/BE
/// with BOM, and binary plist `.strings` files) without following symlinks.
pub fn parse_strings_file(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let bytes = crate::fs_util::read_file_bounded_nofollow(path, MAX_PLIST_BYTES as u64)
        .map_err(|err| err.to_string())?;
    parse_strings_bytes(&bytes)
}

/// Parse `.strings` file contents into a key-value map.
pub fn parse_strings_bytes(bytes: &[u8]) -> Result<BTreeMap<String, String>, String> {
    if bytes.len() > MAX_PLIST_BYTES {
        return Err(".strings file exceeds size limit".to_string());
    }
    if bytes.starts_with(b"bplist00") {
        let val = parse_bplist(bytes)?;
        let dict = val
            .as_dict()
            .ok_or_else(|| "binary .strings root is not a dict".to_string())?;
        let mut map = BTreeMap::new();
        for (k, v) in dict {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
        return Ok(map);
    }

    let text = if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, true)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, false)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        std::str::from_utf8(rest)
            .map_err(|_| "invalid UTF-8 .strings".to_string())?
            .to_string()
    } else {
        std::str::from_utf8(bytes)
            .map_err(|_| "invalid UTF-8 .strings".to_string())?
            .to_string()
    };

    let trimmed = skip_leading_xml_comments(&text);
    if trimmed.starts_with("<?xml") || trimmed.starts_with("<plist") {
        let val = parse_xml_plist(&text)?;
        let dict = val
            .as_dict()
            .ok_or_else(|| "XML .strings root is not a dict".to_string())?;
        let mut map = BTreeMap::new();
        for (k, v) in dict {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
        return Ok(map);
    }

    Ok(parse_old_style_strings(&text))
}

fn skip_leading_xml_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(after) = s.strip_prefix("<!--") {
            if let Some(end) = after.find("-->") {
                s = &after[end + 3..];
                continue;
            }
        }
        break s;
    }
}

mod binary;
mod strings;
mod xml;

use binary::parse_bplist;
use strings::{decode_utf16, parse_old_style_strings};
use xml::parse_xml_plist;

#[cfg(test)]
mod tests;
