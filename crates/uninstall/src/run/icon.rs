//! Optional terminal icon preview for the interactive uninstall picker.
//!
//! Uses Kitty graphics protocol (Ghostty, Kitty, WezTerm) or iTerm2 inline
//! images when detected. Falls back silently to plain text everywhere else.

use super::InstalledApp;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use clean::apps::plist::parse_plist_file;
use clean::safety::proc_exec::{run_bounded, BoundedRunOptions};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const MAX_ICON_PNG_BYTES: usize = 512 * 1024;
const KITTY_CHUNK_SIZE: usize = 4096;
const ICON_PX: &str = "128";
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Preferred terminal grid dimensions for the highlighted-app preview icon.
pub(super) const ICON_COLS: u16 = 6;
pub(super) const ICON_ROWS: u16 = 3;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageProtocol {
    None,
    Kitty,
    ITerm2,
}

impl ImageProtocol {
    /// Detect terminal inline image support from environment variables without
    /// issuing blocking terminal queries.
    pub(super) fn detect() -> Self {
        let get = |key: &str| std::env::var(key).ok().unwrap_or_default();
        Self::detect_from(
            &get("TMUX"),
            &get("TERM"),
            &get("TERM_PROGRAM"),
            &get("KITTY_WINDOW_ID"),
            &get("GHOSTTY_RESOURCES_DIR"),
            &get("REX_BLOCK"),
            &get("ITERM_SESSION_ID"),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn detect_from(
        tmux: &str,
        term: &str,
        term_program: &str,
        kitty_window_id: &str,
        ghostty_resources: &str,
        rex_block: &str,
        iterm_session_id: &str,
    ) -> Self {
        let term_lower = term.to_ascii_lowercase();
        if !tmux.is_empty() || term_lower.starts_with("screen") {
            return Self::None;
        }
        let prog_lower = term_program.to_ascii_lowercase();
        if !kitty_window_id.is_empty()
            || !ghostty_resources.is_empty()
            || !rex_block.is_empty()
            || term_lower.contains("kitty")
            || term_lower.contains("ghostty")
            || term_lower.contains("rex")
            || matches!(prog_lower.as_str(), "ghostty" | "kitty" | "wezterm" | "rex")
        {
            return Self::Kitty;
        }
        if !iterm_session_id.is_empty() || prog_lower == "iterm.app" {
            return Self::ITerm2;
        }
        Self::None
    }

    pub(super) fn is_enabled(self) -> bool {
        self != Self::None
    }
}

/// In-memory session cache of extracted, base64-encoded PNG icons.
/// Nothing is ever written to a persistent cache on disk.
pub(super) struct IconCache {
    protocol: ImageProtocol,
    entries: HashMap<usize, Option<String>>,
    transmitted_kitty: HashMap<usize, bool>,
    last_kitty_id: Option<u32>,
}

impl IconCache {
    pub(super) fn new(protocol: ImageProtocol) -> Self {
        Self {
            protocol,
            entries: HashMap::new(),
            transmitted_kitty: HashMap::new(),
            last_kitty_id: None,
        }
    }

    pub(super) fn protocol(&self) -> ImageProtocol {
        self.protocol
    }

    /// Build the escape sequence to clear any previously drawn Kitty image.
    pub(super) fn clear_sequence(&mut self) -> &'static str {
        if self.protocol == ImageProtocol::Kitty {
            self.last_kitty_id = None;
            "\x1b_Ga=d,d=a,q=2\x1b\\"
        } else {
            ""
        }
    }

    /// Return the escape sequence to display `app`'s icon at the current cursor
    /// position, or an empty string if unavailable/unsupported.
    pub(super) fn render_at_cursor(&mut self, index: usize, app: &InstalledApp) -> String {
        if self.protocol == ImageProtocol::None {
            return String::new();
        }
        let Some(b64) = self
            .entries
            .entry(index)
            .or_insert_with(|| extract_icon_png(app).map(|bytes| BASE64.encode(bytes)))
            .as_deref()
        else {
            return self.clear_previous_kitty();
        };

        match self.protocol {
            ImageProtocol::None => String::new(),
            ImageProtocol::ITerm2 => format!(
                "\x1b]1337;File=inline=1;width={ICON_COLS};height={ICON_ROWS};preserveAspectRatio=1:{b64}\x07"
            ),
            ImageProtocol::Kitty => {
                let image_id = index as u32 + 1;
                let mut seq = String::new();
                if self.last_kitty_id.is_some_and(|prev| prev != image_id) {
                    seq.push_str("\x1b_Ga=d,d=p,q=2\x1b\\");
                }
                if self.transmitted_kitty.get(&index).copied().unwrap_or(false) {
                    seq.push_str(&format!(
                        "\x1b_Ga=p,i={image_id},p=1,c={ICON_COLS},r={ICON_ROWS},q=2\x1b\\"
                    ));
                } else {
                    seq.push_str(&encode_kitty_transmit(image_id, b64));
                    self.transmitted_kitty.insert(index, true);
                }
                self.last_kitty_id = Some(image_id);
                seq
            }
        }
    }

    fn clear_previous_kitty(&mut self) -> String {
        if self.protocol == ImageProtocol::Kitty && self.last_kitty_id.take().is_some() {
            "\x1b_Ga=d,d=p,q=2\x1b\\".to_owned()
        } else {
            String::new()
        }
    }
}

fn encode_kitty_transmit(image_id: u32, b64: &str) -> String {
    let bytes = b64.as_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(b64.len() + 128);
    let mut offset = 0;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + KITTY_CHUNK_SIZE).min(bytes.len());
        let more = u8::from(end < bytes.len());
        let chunk = std::str::from_utf8(&bytes[offset..end]).unwrap_or_default();
        if first {
            out.push_str(&format!(
                "\x1b_Ga=T,f=100,t=d,i={image_id},p=1,c={ICON_COLS},r={ICON_ROWS},q=2,m={more};{chunk}\x1b\\"
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
        offset = end;
    }
    out
}

fn safe_icon_filename(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    if trimmed.to_ascii_lowercase().ends_with(".icns") {
        Some(trimmed.to_owned())
    } else {
        Some(format!("{trimmed}.icns"))
    }
}

fn resolve_icns_path(app: &InstalledApp) -> Option<PathBuf> {
    let resources = app.path.join("Contents/Resources");
    let mut candidates = Vec::new();
    if let Ok(info) = parse_plist_file(&app.path.join("Contents/Info.plist")) {
        if let Some(icon_file) = info
            .get_str("CFBundleIconFile")
            .and_then(safe_icon_filename)
        {
            candidates.push(resources.join(icon_file));
        }
    }
    if let Some(stem_icon) = safe_icon_filename(&app.stem) {
        candidates.push(resources.join(stem_icon));
    }
    for path in candidates {
        if is_regular_non_symlink(&path) {
            return Some(path);
        }
    }
    let mut fallback = fs::read_dir(&resources)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("icns"))
                && is_regular_non_symlink(path)
        })
        .collect::<Vec<_>>();
    fallback.sort();
    fallback.into_iter().next()
}

fn is_regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn extract_icon_png(app: &InstalledApp) -> Option<Vec<u8>> {
    let icns = resolve_icns_path(app)?;
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = TempFile(
        std::env::temp_dir().join(format!("coffee-icon-{}-{seq}.png", std::process::id())),
    );
    let mut cmd = Command::new("/usr/bin/sips");
    cmd.args(["-s", "format", "png", "-Z", ICON_PX])
        .arg(&icns)
        .arg("--out")
        .arg(&tmp.0)
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    let opts = BoundedRunOptions::new(Duration::from_secs(2), 64 * 1024, "sips");
    let out = run_bounded(cmd, opts).ok()?;
    if !out.success || out.timed_out || out.cancelled {
        return None;
    }
    let meta = fs::symlink_metadata(&tmp.0).ok()?;
    if !meta.file_type().is_file() || meta.len() as usize > MAX_ICON_PNG_BYTES {
        return None;
    }
    let bytes = fs::read(&tmp.0).ok()?;
    if !bytes.starts_with(PNG_MAGIC) {
        return None;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_detection_prefers_kitty_then_iterm_and_skips_tmux() {
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-ghostty", "ghostty", "", "/res", "", ""),
            ImageProtocol::Kitty
        );
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-kitty", "", "1", "", "", ""),
            ImageProtocol::Kitty
        );
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-rex", "rex", "", "", "block:1", ""),
            ImageProtocol::Kitty
        );
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-256color", "WezTerm", "", "", "", ""),
            ImageProtocol::Kitty
        );
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-256color", "iTerm.app", "", "", "", "w0t0"),
            ImageProtocol::ITerm2
        );
        assert_eq!(
            ImageProtocol::detect_from("/tmp/tmux", "xterm-ghostty", "ghostty", "", "/res", "", ""),
            ImageProtocol::None
        );
        assert_eq!(
            ImageProtocol::detect_from("", "screen-256color", "iTerm.app", "", "", "", "w0t0"),
            ImageProtocol::None
        );
        assert_eq!(
            ImageProtocol::detect_from("", "xterm-256color", "Apple_Terminal", "", "", "", ""),
            ImageProtocol::None
        );
    }

    #[test]
    fn kitty_chunking_sets_more_flag_correctly() {
        let single = encode_kitty_transmit(7, "AAAA");
        assert!(single.starts_with("\x1b_Ga=T,f=100,t=d,i=7,p=1,c=6,r=3,q=2,m=0;AAAA\x1b\\"));

        let big = "A".repeat(KITTY_CHUNK_SIZE + 10);
        let multi = encode_kitty_transmit(3, &big);
        assert!(multi.starts_with("\x1b_Ga=T,f=100,t=d,i=3,p=1,c=6,r=3,q=2,m=1;"));
        assert!(multi.contains("\x1b\\\x1b_Gm=0;AAAAAAAAAA\x1b\\"));
    }

    #[test]
    fn safe_icon_filename_rejects_traversal_and_appends_icns() {
        assert_eq!(safe_icon_filename("AppIcon"), Some("AppIcon.icns".into()));
        assert_eq!(
            safe_icon_filename("AppIcon.icns"),
            Some("AppIcon.icns".into())
        );
        assert_eq!(safe_icon_filename("../secret"), None);
        assert_eq!(safe_icon_filename("a/b"), None);
        assert_eq!(safe_icon_filename("bad\x1bname"), None);
        assert_eq!(safe_icon_filename(""), None);
    }
}
