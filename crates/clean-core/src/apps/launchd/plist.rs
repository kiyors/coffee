use super::*;

pub(super) fn push_path_needle(needles: &mut Vec<String>, path: &Path) {
    if let Some(s) = path.to_str() {
        let trimmed = s.trim_end_matches('/');
        if !trimmed.is_empty() && !needles.iter().any(|n| n == trimmed) {
            needles.push(trimmed.to_string());
        }
    }
}

pub(super) fn contains_path_reference(haystack: &str, path_needle: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(path_needle) {
        let abs = start + pos;
        let end = abs + path_needle.len();
        let left_ok = abs == 0
            || !haystack[..abs]
                .chars()
                .next_back()
                .is_some_and(is_path_word_char);
        let right_ok = end == haystack.len()
            || haystack[end..]
                .chars()
                .next()
                .is_some_and(|ch| ch == '/' || !is_path_word_char(ch));
        if left_ok && right_ok {
            return true;
        }
        start = abs + haystack[abs..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

pub(super) fn is_path_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/')
}

pub(super) fn read_plist_entry(path: &Path) -> Result<PlistEntry, String> {
    // Follow symlinks intentionally so Nix/Home Manager managed LaunchAgents work.
    let meta = fs::metadata(path).map_err(|err| {
        format!(
            "coffee: failed to stat LaunchAgent plist `{}`: {err}",
            path.display()
        )
    })?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "coffee: LaunchAgent plist `{}` is not a regular file; keeping candidate conservatively",
            path.display()
        ));
    }

    const MAX_LAUNCHD_PLIST_BYTES: u64 = 2 * 1024 * 1024;
    let bytes =
        crate::fs_util::read_file_bounded(path, MAX_LAUNCHD_PLIST_BYTES).map_err(|err| {
            format!(
                "coffee: failed to read LaunchAgent plist `{}`: {err}",
                path.display()
            )
        })?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    let content_hash = hex_sha256(&digest);

    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(crate::safety::system_time_to_ns)
        .unwrap_or(0);

    let decoded_strings = extract_plist_strings(&bytes).ok_or_else(|| {
        format!(
            "coffee: failed to parse LaunchAgent plist `{}`; keeping candidate conservatively",
            path.display()
        )
    })?;

    Ok(PlistEntry {
        fingerprint: PlistFingerprint {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime_ns,
            content_hash,
        },
        decoded_strings,
    })
}

/// Extract searchable strings from an XML (UTF-8 or UTF-16) or binary (`bplist00`)
/// plist by reusing [`crate::apps::plist::parse_plist_bytes`]. Returns `None` on
/// unrecognized or corrupt inputs so callers fail closed.
fn extract_plist_strings(bytes: &[u8]) -> Option<Vec<String>> {
    use crate::apps::plist::{parse_plist_bytes, PlistValue};

    let value = if bytes.starts_with(b"bplist00") {
        parse_plist_bytes(bytes).ok()?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let utf8 = decode_utf16_bytes(rest, true)?;
        parse_plist_bytes(utf8.as_bytes()).ok()?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let utf8 = decode_utf16_bytes(rest, false)?;
        parse_plist_bytes(utf8.as_bytes()).ok()?
    } else {
        parse_plist_bytes(bytes).ok()?
    };

    fn collect(val: &PlistValue, out: &mut Vec<String>) {
        match val {
            PlistValue::String(s) => out.push(s.clone()),
            PlistValue::Array(items) => {
                for item in items {
                    collect(item, out);
                }
            }
            PlistValue::Dict(map) => {
                for (k, v) in map {
                    out.push(k.clone());
                    collect(v, out);
                }
            }
            _ => {}
        }
    }

    let mut strings = Vec::new();
    collect(&value, &mut strings);
    Some(strings)
}

fn decode_utf16_bytes(bytes: &[u8], little_endian: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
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
    String::from_utf16(&units).ok()
}

pub(super) fn hash_fingerprints(fps: &[&PlistFingerprint]) -> String {
    let mut sorted: Vec<&PlistFingerprint> = fps.to_vec();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    for fp in sorted {
        use std::os::unix::ffi::OsStrExt;
        hasher.update(fp.path.as_os_str().as_bytes());
        hasher.update(b"\0");
        hasher.update(fp.size.to_le_bytes());
        hasher.update(fp.mtime_ns.to_le_bytes());
        hasher.update(fp.content_hash.as_bytes());
        hasher.update(b"\n");
    }
    format!("sha256:{}", hex_sha256(&hasher.finalize()))
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
