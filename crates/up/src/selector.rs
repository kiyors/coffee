//! Full-screen interactive update picker modeled after `coffee purge` and `coffee uninstall`.

use super::UpdateCandidate;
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
use std::time::Duration;
use ui::text::{display_width, pad_to_width, sanitize_terminal, truncate_to_width};
use ui::Palette;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Section,
    Name,
}

impl SortKey {
    fn next(self) -> Self {
        match self {
            Self::Section => Self::Name,
            Self::Name => Self::Section,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Section => "Section",
            Self::Name => "Name",
        }
    }
}

struct Row {
    index: usize,
    name: String,
    section_rank: u8,
    section_label: String,
    current: String,
    latest: String,
    detail: String,
    search_blob: String,
    selected: bool,
}

impl Row {
    fn new(index: usize, cand: &UpdateCandidate) -> Self {
        let section_label = if cand.spec.active {
            cand.spec.section.label().to_string()
        } else {
            format!("{} (inactive)", cand.spec.section.label())
        };
        let detail = cand.detail();
        let search_blob = format!(
            "{} {} {} {}",
            cand.spec.stem.to_lowercase(),
            cand.spec.pname.to_lowercase(),
            section_label.to_lowercase(),
            detail.to_lowercase(),
        );
        Self {
            index,
            name: sanitize_terminal(&cand.spec.stem),
            section_rank: cand.spec.section.sort_rank(),
            section_label,
            current: sanitize_terminal(&cand.current_version),
            latest: sanitize_terminal(&cand.latest_version),
            detail: sanitize_terminal(&detail),
            search_blob,
            selected: false,
        }
    }
}

struct Picker {
    rows: Vec<Row>,
    visible: Vec<usize>,
    cursor: usize,
    sort_key: SortKey,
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
            sort_key: SortKey::Section,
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
        let rows = &self.rows;
        self.visible.sort_by(|&a, &b| {
            let ra = &rows[a];
            let rb = &rows[b];
            match sort_key {
                SortKey::Section => ra
                    .section_rank
                    .cmp(&rb.section_rank)
                    .then_with(|| ra.name.to_lowercase().cmp(&rb.name.to_lowercase())),
                SortKey::Name => ra
                    .name
                    .to_lowercase()
                    .cmp(&rb.name.to_lowercase())
                    .then_with(|| ra.section_rank.cmp(&rb.section_rank)),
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
            Char('i' | 'I') => {
                for &idx in &self.visible {
                    self.rows[idx].selected ^= true;
                }
            }
            Enter => {
                if self.rows.iter().any(|r| r.selected) {
                    return Decision::Accept;
                }
                self.message = "Select an update with Space first (A for all)";
            }
            _ => {}
        }
        Decision::Stay
    }

    fn selected_indices(&self) -> Vec<usize> {
        let mut selected: Vec<usize> = self
            .rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.index)
            .collect();
        selected.sort_unstable();
        selected
    }

    fn frame(&self, width: usize, page: usize, pal: Palette) -> String {
        let fit = |s: &str| truncate_to_width(s, width);
        let selected_count = self.rows.iter().filter(|r| r.selected).count();
        let header_stats = format!("  {selected_count}/{} selected", self.rows.len());
        let mut lines = vec![format!(
            "{}{}",
            pal.bold("Select Updates to Apply"),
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

        let section_width = self
            .rows
            .iter()
            .map(|r| display_width(&r.section_label))
            .max()
            .unwrap_or(0);
        let current_width = self
            .rows
            .iter()
            .map(|r| display_width(&r.current))
            .max()
            .unwrap_or(0);
        let latest_width = self
            .rows
            .iter()
            .map(|r| display_width(&r.latest))
            .max()
            .unwrap_or(0);

        let start = if self.visible.is_empty() {
            0
        } else {
            (self.cursor / page) * page
        };

        if self.visible.is_empty() {
            lines.push(pal.dim(&fit(&format!(
                "  No updates match \"{}\". Press Esc to clear search.",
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

                let section = pad_to_width(&row.section_label, section_width);
                let current = pad_to_width(&row.current, current_width);
                let latest = pad_to_width(&row.latest, latest_width);
                let suffix_width = section_width + 2 + current_width + 4 + latest_width;
                let name_room = width.saturating_sub(6 + suffix_width).max(4);
                let name = pad_to_width(&truncate_to_width(&row.name, name_room), name_room);

                let styled_name = if focus {
                    pal.bold_cyan(&name)
                } else {
                    pal.bold(&name)
                };
                lines.push(format!(
                    "{arrow} {mark} {styled_name}  {}  {} -> {}",
                    pal.dim(&section),
                    pal.yellow(&current),
                    pal.bold_green(&latest),
                ));
            }
        }

        lines.push(String::new());
        if let Some(row_idx) = self.current_row_index() {
            let row = &self.rows[row_idx];
            lines.push(pal.dim(&fit(&format!("Source: {}", row.detail))));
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
            let page_info = if self.visible.len() > page {
                let total_pages = self.visible.len().div_ceil(page);
                let current_page = (self.cursor / page) + 1;
                format!(" | {current_page}/{total_pages}")
            } else {
                String::new()
            };
            let help = format!(
                "↑↓ Move | Space Select | A All | I Invert | / Search | S {} | Enter Update | Q Cancel{page_info}",
                self.sort_key.label()
            );
            if display_width(&help) <= width {
                lines.push(pal.dim(&help));
            } else {
                lines.push(pal.dim(&fit(&format!(
                    "↑↓ Move | Space Select | A All | / Search | S {} | Enter Update | Q Cancel",
                    self.sort_key.label()
                ))));
            }
        }

        lines.join("\r\n")
    }
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(
            io::stderr(),
            DisableBracketedPaste,
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

/// Interactive full-screen picker returning selected candidate indices, or `None` on cancel.
pub(super) fn choose(
    candidates: &[&UpdateCandidate],
    color: bool,
) -> io::Result<Option<Vec<usize>>> {
    let rows = candidates
        .iter()
        .enumerate()
        .map(|(i, c)| Row::new(i, c))
        .collect();
    let mut picker = Picker::new(rows);
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    let mut out = io::stderr();
    execute!(out, EnterAlternateScreen, Hide, EnableBracketedPaste)?;
    loop {
        let dims = terminal::size()?;
        let (cols, rows) = dims;
        let ready = cols >= 46 && rows >= 10;
        let page = usize::from(rows.saturating_sub(6)).max(1);
        let frame = if ready {
            picker.frame(usize::from(cols) - 1, page, Palette::new(color))
        } else {
            "Enlarge terminal to 46×10 or Q to quit".into()
        };
        execute!(
            out,
            MoveTo(0, 0),
            Clear(ClearType::All),
            crossterm::style::Print(&frame)
        )?;
        if !event::poll(Duration::from_millis(100))? {
            continue;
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
            Decision::Accept => return Ok(Some(picker.selected_indices())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    fn row(index: usize, name: &str, section_rank: u8, section_label: &str) -> Row {
        Row {
            index,
            name: name.into(),
            section_rank,
            section_label: section_label.into(),
            current: "1.0.0".into(),
            latest: "1.1.0".into(),
            detail: format!("{section_label}/{name}"),
            search_blob: format!("{} {}", name.to_lowercase(), section_label.to_lowercase()),
            selected: false,
        }
    }

    fn press(picker: &mut Picker, code: KeyCode) -> Decision {
        picker.key(KeyEvent::new(code, KeyModifiers::NONE), 10)
    }

    #[test]
    fn space_selects_enter_requires_selection_and_all_inverts_cleanly() {
        let mut p = Picker::new(vec![
            row(0, "zuse", 1, "pkgs"),
            row(1, "coffee", 0, "flake"),
            row(2, "rayburst", 2, "overlay"),
        ]);

        // Sorted by section: flake, pkgs, overlay.
        assert_eq!(p.visible, vec![1, 0, 2]);
        assert!(matches!(press(&mut p, Enter), Decision::Stay));
        assert!(p.message.contains("Space"));

        press(&mut p, Char(' ')); // select coffee (index 1)
        assert_eq!(p.selected_indices(), vec![1]);

        press(&mut p, Char('i')); // invert -> zuse (0) & rayburst (2)
        assert_eq!(p.selected_indices(), vec![0, 2]);

        press(&mut p, Char('a')); // select all
        assert_eq!(p.selected_indices(), vec![0, 1, 2]);

        press(&mut p, Char('a')); // deselect all
        assert!(p.selected_indices().is_empty());

        press(&mut p, Down); // move to zuse
        press(&mut p, Char(' '));
        assert_eq!(p.selected_indices(), vec![0]);
        assert!(matches!(press(&mut p, Enter), Decision::Accept));
        assert!(matches!(press(&mut p, Char('q')), Decision::Cancel));
    }

    #[test]
    fn search_filters_sort_cycles_and_ctrl_c_cancels() {
        let mut p = Picker::new(vec![
            row(0, "zuse", 1, "pkgs"),
            row(1, "coffee", 0, "flake"),
            row(2, "alpha", 2, "overlay"),
        ]);

        for c in "/cof".chars() {
            press(&mut p, Char(c));
        }
        assert_eq!(p.visible, vec![1]);
        let frame = p.frame(80, 10, Palette::new(false));
        assert!(frame.contains("Search: cof▏"));
        assert!(frame.contains("coffee") && !frame.contains("zuse"));

        press(&mut p, Enter);
        press(&mut p, Char(' '));
        assert_eq!(p.selected_indices(), vec![1]);

        press(&mut p, Esc); // clear search, keep selection
        assert_eq!(p.visible.len(), 3);
        assert_eq!(p.selected_indices(), vec![1]);

        press(&mut p, Char('s')); // sort by Name: alpha, coffee, zuse
        assert_eq!(p.sort_key, SortKey::Name);
        assert_eq!(p.visible, vec![2, 1, 0]);

        assert!(matches!(
            p.key(KeyEvent::new(Char('c'), KeyModifiers::CONTROL), 10),
            Decision::Cancel
        ));
    }
}
