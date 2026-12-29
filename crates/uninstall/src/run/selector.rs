//! Interactive app picker modeled after `mo uninstall` and `coffee purge`'s selector.
//!
//! Only filters, sorts, and selects from already-discovered removable bundles;
//! display labels never identify a deletion target.

use super::icon::{IconCache, ImageProtocol, ICON_COLS, ICON_ROWS};
use super::{display_app_name, InstalledApp};
use clean::engine::SignalGuard;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io;
use std::time::{Duration, SystemTime};
use ui::text::{display_width, pad_to_width, sanitize_terminal, truncate_to_width};
use ui::{human_bytes, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Date,
    Size,
    Name,
}

impl SortKey {
    fn next(self) -> Self {
        match self {
            Self::Date => Self::Size,
            Self::Size => Self::Name,
            Self::Name => Self::Date,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Date => "Date",
            Self::Size => "Size",
            Self::Name => "Name",
        }
    }
}

struct Row {
    index: usize,
    name: String,
    bundle_id: String,
    path: String,
    search_blob: String,
    size_bytes: u64,
    size_known: bool,
    mtime_ns: i128,
    age: String,
    selected: bool,
}

impl Row {
    fn new(index: usize, app: &InstalledApp, now_ns: i128) -> Self {
        let name = display_app_name(&app.display_name);
        let bundle_id = app
            .bundle_id
            .as_deref()
            .map(sanitize_terminal)
            .unwrap_or_default();
        let path = sanitize_terminal(&app.path.to_string_lossy());
        let search_blob = format!(
            "{} {} {} {}",
            app.display_name.to_lowercase(),
            app.stem.to_lowercase(),
            app.bundle_id.as_deref().unwrap_or_default().to_lowercase(),
            app.path.to_string_lossy().to_lowercase()
        );
        Self {
            index,
            name,
            bundle_id,
            path,
            search_blob,
            size_bytes: app.estimate.allocated,
            size_known: !app.estimate.unknown,
            mtime_ns: app.identity.mtime_ns,
            age: format_age(app.identity.mtime_ns, now_ns),
            selected: false,
        }
    }
}

fn format_age(mtime_ns: i128, now_ns: i128) -> String {
    if mtime_ns <= 0 || now_ns <= mtime_ns {
        return "Today".into();
    }
    let days = (now_ns - mtime_ns) / (86_400 * 1_000_000_000);
    if days < 1 {
        "Today".into()
    } else if days < 7 {
        format!("{days}d ago")
    } else if days < 30 {
        format!("{}w ago", days / 7)
    } else if days < 365 {
        format!("{}m ago", days / 30)
    } else {
        format!("{}y ago", days / 365)
    }
}

struct Picker {
    rows: Vec<Row>,
    visible: Vec<usize>,
    cursor: usize,
    sort_key: SortKey,
    ascending: bool,
    query: String,
    searching: bool,
    message: &'static str,
}

enum Decision {
    Stay,
    Accept,
    Cancel,
}

impl Picker {
    fn new(rows: Vec<Row>) -> Self {
        let mut picker = Self {
            rows,
            visible: Vec::new(),
            cursor: 0,
            // Match `mo uninstall`: oldest apps first so stale apps surface at the top.
            sort_key: SortKey::Date,
            ascending: true,
            query: String::new(),
            searching: false,
            message: "",
        };
        picker.rebuild_view(None);
        picker
    }

    fn current_row_index(&self) -> Option<usize> {
        self.visible.get(self.cursor).copied()
    }

    fn rebuild_view(&mut self, keep_row_idx: Option<usize>) {
        let term = self.query.trim().to_lowercase();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| term.is_empty() || row.search_blob.contains(&term))
            .map(|(idx, _)| idx)
            .collect();

        let sort_key = self.sort_key;
        let ascending = self.ascending;
        let rows = &self.rows;
        self.visible.sort_by(|&a, &b| {
            let ra = &rows[a];
            let rb = &rows[b];
            let ord = match sort_key {
                SortKey::Date => ra
                    .mtime_ns
                    .cmp(&rb.mtime_ns)
                    .then_with(|| ra.name.to_lowercase().cmp(&rb.name.to_lowercase())),
                SortKey::Size => ra
                    .size_bytes
                    .cmp(&rb.size_bytes)
                    .then_with(|| ra.name.to_lowercase().cmp(&rb.name.to_lowercase())),
                SortKey::Name => ra.name.to_lowercase().cmp(&rb.name.to_lowercase()),
            };
            if ascending {
                ord
            } else {
                ord.reverse()
            }
        });

        if let Some(target) = keep_row_idx {
            if let Some(pos) = self.visible.iter().position(|&idx| idx == target) {
                self.cursor = pos;
                return;
            }
        }
        if self.visible.is_empty() {
            self.cursor = 0;
        } else {
            self.cursor = self.cursor.min(self.visible.len() - 1);
        }
    }

    fn key(&mut self, key: KeyEvent, page: usize) -> Decision {
        use KeyCode::*;
        self.message = "";
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return if matches!(key.code, Char('c' | 'd')) {
                Decision::Cancel
            } else {
                Decision::Stay
            };
        }

        if self.searching {
            match key.code {
                Esc => {
                    self.searching = false;
                    self.query.clear();
                    self.rebuild_view(None);
                }
                Enter => {
                    self.searching = false;
                }
                Backspace => {
                    self.query.pop();
                    self.rebuild_view(None);
                }
                Char(c) if !c.is_control() && !key.modifiers.contains(KeyModifiers::ALT) => {
                    self.query.push(c);
                    self.rebuild_view(None);
                }
                Up => self.cursor = self.cursor.saturating_sub(1),
                Down if !self.visible.is_empty() => {
                    self.cursor = (self.cursor + 1).min(self.visible.len() - 1);
                }
                _ => {}
            }
            return Decision::Stay;
        }

        match key.code {
            Char('q' | 'Q') => return Decision::Cancel,
            Esc => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.rebuild_view(None);
                    return Decision::Stay;
                }
                return Decision::Cancel;
            }
            Char('/') => {
                self.query.clear();
                self.searching = true;
                self.rebuild_view(None);
            }
            Char('s' | 'S') => {
                let current = self.current_row_index();
                self.sort_key = self.sort_key.next();
                self.rebuild_view(current);
            }
            Char('o' | 'O') => {
                let current = self.current_row_index();
                self.ascending = !self.ascending;
                self.rebuild_view(current);
            }
            Up | Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Down | Char('j') if !self.visible.is_empty() => {
                self.cursor = (self.cursor + 1).min(self.visible.len() - 1);
            }
            Home => self.cursor = 0,
            End if !self.visible.is_empty() => self.cursor = self.visible.len() - 1,
            PageUp | Left | Char('h' | 'H') => self.cursor = self.cursor.saturating_sub(page),
            PageDown | Right | Char('l' | 'L') if !self.visible.is_empty() => {
                self.cursor = (self.cursor + page).min(self.visible.len() - 1);
            }
            Char(' ') => {
                if let Some(row_idx) = self.current_row_index() {
                    self.rows[row_idx].selected ^= true;
                }
            }
            Char('a' | 'A') => {
                let all_selected = !self.visible.is_empty()
                    && self.visible.iter().all(|&idx| self.rows[idx].selected);
                for &idx in &self.visible {
                    self.rows[idx].selected = !all_selected;
                }
            }
            Enter => {
                if self.rows.iter().any(|r| r.selected) {
                    return Decision::Accept;
                }
                self.message = "Select an app with Space first";
            }
            _ => {}
        }
        Decision::Stay
    }

    fn selected_indices(&self) -> Vec<bool> {
        let mut keep = vec![false; self.rows.len()];
        for row in &self.rows {
            keep[row.index] = row.selected;
        }
        keep
    }

    fn frame(&self, width: usize, page: usize, show_icon_preview: bool, pal: Palette) -> String {
        let fit = |s: &str| truncate_to_width(s, width);
        let selected_count = self.rows.iter().filter(|r| r.selected).count();
        let selected_bytes = self
            .rows
            .iter()
            .filter(|r| r.selected && r.size_known)
            .fold(0u64, |sum, r| sum.saturating_add(r.size_bytes));
        let header_stats = if selected_count > 0 && selected_bytes > 0 {
            format!(
                "  {}/{} selected · {}",
                selected_count,
                self.rows.len(),
                human_bytes(selected_bytes)
            )
        } else {
            format!("  {}/{} selected", selected_count, self.rows.len())
        };
        let mut lines = vec![format!(
            "{}{}",
            pal.bold("Select Apps to Remove"),
            pal.green(&fit(&header_stats))
        )];
        if !self.message.is_empty() {
            lines.push(pal.yellow(&fit(self.message)));
        } else if !self.query.is_empty() && !self.searching {
            lines.push(pal.cyan(&fit(&format!(
                "Filter: {} ({} match{}) · Esc clear",
                sanitize_terminal(&self.query),
                self.visible.len(),
                if self.visible.len() == 1 { "" } else { "es" }
            ))));
        } else {
            lines.push(String::new());
        }

        let start = if self.visible.is_empty() {
            0
        } else {
            (self.cursor / page) * page
        };
        if self.visible.is_empty() {
            lines.push(pal.dim(&fit(&format!(
                "  No apps match \"{}\". Press Esc to clear search.",
                sanitize_terminal(&self.query)
            ))));
        } else {
            for (pos, &row_idx) in self.visible.iter().enumerate().skip(start).take(page) {
                let row = &self.rows[row_idx];
                let focus = pos == self.cursor;
                let arrow = if focus { "➤" } else { " " };
                let mark = if row.selected {
                    pal.green("●")
                } else {
                    "○".into()
                };
                let size = if row.size_known {
                    human_bytes(row.size_bytes)
                } else {
                    "unmeasured".into()
                };
                let right = format!("{size:>10} | {:<6}", row.age);
                let name_room = width.saturating_sub(6 + display_width(&right));
                let name = pad_to_width(&truncate_to_width(&row.name, name_room), name_room);
                let text = format!("{name}  {right}");
                lines.push(format!(
                    "{arrow} {mark} {}",
                    if focus { pal.bold_cyan(&text) } else { text }
                ));
            }
        }

        lines.push(String::new());
        if show_icon_preview {
            let gutter = " ".repeat(usize::from(ICON_COLS) + 2);
            if let Some(row_idx) = self.current_row_index() {
                let row = &self.rows[row_idx];
                let size = if row.size_known {
                    human_bytes(row.size_bytes)
                } else {
                    "unmeasured".into()
                };
                let room = width.saturating_sub(gutter.len());
                let title =
                    truncate_to_width(&format!("{} · {size} · {}", row.name, row.age), room);
                let id_line = if row.bundle_id.is_empty() {
                    String::new()
                } else {
                    truncate_to_width(&row.bundle_id, room)
                };
                let path_line = truncate_to_width(&row.path, room);
                lines.push(format!("{gutter}{}", pal.bold(&title)));
                lines.push(format!("{gutter}{}", pal.dim(&id_line)));
                lines.push(format!("{gutter}{}", pal.dim(&path_line)));
            } else {
                lines.push(String::new());
                lines.push(String::new());
                lines.push(String::new());
            }
        } else if let Some(row_idx) = self.current_row_index() {
            let row = &self.rows[row_idx];
            let id_part = if row.bundle_id.is_empty() {
                String::new()
            } else {
                format!(" ({})", row.bundle_id)
            };
            lines.push(pal.dim(&fit(&format!("Path: {}{id_part}", row.path))));
        } else {
            lines.push(String::new());
        }

        if self.searching {
            lines.push(pal.cyan(&fit(&format!(
                "Search: {}▏  ({} match{}) · Enter keep · Esc clear",
                sanitize_terminal(&self.query),
                self.visible.len(),
                if self.visible.len() == 1 { "" } else { "es" }
            ))));
        } else {
            let arrow = if self.ascending { "↑" } else { "↓" };
            let page_info = if self.visible.len() > page {
                let total_pages = self.visible.len().div_ceil(page);
                let current_page = (self.cursor / page) + 1;
                format!(" | {current_page}/{total_pages}")
            } else {
                String::new()
            };
            let help = format!(
                "↑↓ | Space Select | Enter Continue | Q Cancel | S {} | O {arrow} | / Search | h/l Page{page_info}",
                self.sort_key.label()
            );
            if display_width(&help) <= width {
                lines.push(pal.dim(&help));
            } else {
                lines.push(pal.dim(&fit(&format!(
                    "↑↓ | Space Select | Enter Continue | Q Cancel | S {} | O {arrow} | / Search",
                    self.sort_key.label()
                ))));
            }
        }
        lines.join("\r\n")
    }
}

struct Screen {
    kitty_images: bool,
}
impl Drop for Screen {
    fn drop(&mut self) {
        let mut stderr = io::stderr();
        if self.kitty_images {
            let _ = crossterm::execute!(stderr, crossterm::style::Print("\x1b_Ga=d,d=a,q=2\x1b\\"));
        }
        let _ = execute!(stderr, DisableBracketedPaste, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

/// Interactive full-screen app selector returning the chosen apps, or `None` on cancel.
pub(super) fn choose(
    mut apps: Vec<InstalledApp>,
    now: SystemTime,
    color: bool,
) -> io::Result<Option<Vec<InstalledApp>>> {
    let now_ns = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i128;
    let rows = apps
        .iter()
        .enumerate()
        .map(|(i, app)| Row::new(i, app, now_ns))
        .collect();
    let mut picker = Picker::new(rows);
    let mut icons = IconCache::new(ImageProtocol::detect());
    terminal::enable_raw_mode()?;
    let _screen = Screen {
        kitty_images: icons.protocol() == ImageProtocol::Kitty,
    };
    let mut out = io::stderr();
    execute!(out, EnterAlternateScreen, Hide, EnableBracketedPaste)?;
    loop {
        let dims = terminal::size()?;
        let (cols, rows) = dims;
        let ready = cols >= 46 && rows >= 10;
        let show_icon = icons.protocol().is_enabled() && cols >= 60 && rows >= 14;
        let chrome = if show_icon { 8 } else { 6 };
        let page = usize::from(rows.saturating_sub(chrome)).max(1);
        let frame = if ready {
            picker.frame(usize::from(cols) - 1, page, show_icon, Palette::new(color))
        } else {
            "Enlarge terminal to 46×10 or Q to quit".into()
        };
        let frame_lines = frame.split("\r\n").count() as u16;
        execute!(
            out,
            MoveTo(0, 0),
            Clear(ClearType::All),
            crossterm::style::Print(&frame)
        )?;
        if ready && show_icon {
            let preview_row = frame_lines.saturating_sub(1 + ICON_ROWS);
            if let Some(row_idx) = picker.current_row_index() {
                let app_idx = picker.rows[row_idx].index;
                let seq = icons.render_at_cursor(app_idx, &apps[app_idx]);
                if !seq.is_empty() {
                    execute!(out, MoveTo(0, preview_row), crossterm::style::Print(seq))?;
                }
            } else {
                let clear = icons.clear_sequence();
                if !clear.is_empty() {
                    execute!(out, crossterm::style::Print(clear))?;
                }
            }
        } else {
            let clear = icons.clear_sequence();
            if !clear.is_empty() {
                execute!(out, crossterm::style::Print(clear))?;
            }
        }
        while !event::poll(Duration::from_millis(100))? {
            if SignalGuard::received().is_some() {
                return Ok(None);
            }
        }
        if SignalGuard::received().is_some() {
            return Ok(None);
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press || terminal::size()? != dims {
            continue;
        }
        if !ready {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('q' | 'Q'))
                || key.modifiers.contains(KeyModifiers::CONTROL)
            {
                return Ok(None);
            }
            continue;
        }
        match picker.key(key, page) {
            Decision::Stay => {}
            Decision::Cancel => return Ok(None),
            Decision::Accept => {
                let mut flags = picker.selected_indices().into_iter();
                apps.retain(|_| flags.next().unwrap_or(false));
                return Ok(Some(apps));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    fn row(index: usize, name: &str, bundle_id: &str, bytes: u64, days_ago: i128) -> Row {
        let now_ns = 2_000_000_000i128 * 1_000_000_000;
        let mtime_ns = now_ns - days_ago * 86_400 * 1_000_000_000;
        Row {
            index,
            name: name.into(),
            bundle_id: bundle_id.into(),
            path: format!("/Applications/{name}.app"),
            search_blob: format!(
                "{} {} /applications/{}.app",
                name.to_lowercase(),
                bundle_id.to_lowercase(),
                name.to_lowercase()
            ),
            size_bytes: bytes,
            size_known: true,
            mtime_ns,
            age: format_age(mtime_ns, now_ns),
            selected: false,
        }
    }

    fn press(picker: &mut Picker, code: KeyCode) -> Decision {
        picker.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    #[test]
    fn live_search_filters_preserves_selection_and_handles_empty_results() {
        let mut p = Picker::new(vec![
            row(0, "Discord", "com.hnc.Discord", 100, 0),
            row(
                1,
                "Android File Transfer",
                "com.google.android.mtpviewer",
                200,
                2900,
            ),
            row(2, "Zed", "dev.zed.Zed", 500, 7),
        ]);

        // Oldest first by default (matches `mo uninstall`).
        assert_eq!(p.visible, vec![1, 2, 0]);
        assert!(matches!(press(&mut p, Enter), Decision::Stay));
        assert_eq!(p.message, "Select an app with Space first");

        // Live search narrows immediately on every keystroke and ignores commands like `q`/`s`.
        for c in "/zed".chars() {
            press(&mut p, Char(c));
        }
        assert_eq!(p.visible, vec![2]);
        let frame = p.frame(90, 10, false, Palette::new(false));
        assert!(frame.contains("Search: zed▏"));
        assert!(frame.contains("Zed") && !frame.contains("Discord"));

        let icon_frame = p.frame(90, 10, true, Palette::new(false));
        assert!(icon_frame.contains("        Zed · "));
        assert!(icon_frame.contains("        dev.zed.Zed"));
        assert!(icon_frame.contains("        /Applications/Zed.app"));

        press(&mut p, Enter); // keep filter
        press(&mut p, Char(' ')); // select Zed
        assert_eq!(p.selected_indices(), vec![false, false, true]);

        // Non-matching query never panics on navigation/space/enter.
        for c in "/qqq".chars() {
            press(&mut p, Char(c));
        }
        assert!(p.visible.is_empty());
        press(&mut p, Down);
        press(&mut p, Enter);
        let empty_frame = p.frame(90, 10, false, Palette::new(false));
        assert!(empty_frame.contains("No apps match \"qqq\""));

        // Esc clears search while preserving selection.
        press(&mut p, Esc);
        assert_eq!(p.visible.len(), 3);
        assert_eq!(p.selected_indices(), vec![false, false, true]);

        // Sort cycle: Date -> Size -> Name, plus Order toggle.
        press(&mut p, Char('s'));
        assert_eq!(p.sort_key, SortKey::Size);
        assert_eq!(p.visible, vec![0, 1, 2]);
        press(&mut p, Char('o'));
        assert!(!p.ascending);
        assert_eq!(p.visible, vec![2, 1, 0]);

        press(&mut p, Char('s'));
        assert_eq!(p.sort_key, SortKey::Name);
        assert_eq!(p.visible, vec![2, 0, 1]);

        assert!(matches!(press(&mut p, Enter), Decision::Accept));
        assert!(matches!(press(&mut p, Char('q')), Decision::Cancel));
    }
}
