//! Interactive terminal disk explorer (`coffee analyze`).
//!
//! Opens immediately with a 10–12 line animated scan panel showing real directory
//! paths, running item/byte counts, and elapsed time. Post-scan view offers
//! proportional bars, share %, relative access age, sort cycling, hidden-file
//! toggle, live filtering, selected-entry detail strip, Finder reveal, and
//! safety-checked Trash-only moves via [`crate::trash_action`].

use crate::scan::{
    scan_dir_with_progress, scan_overview_with_progress, AnalysisEntry, AnalysisReport, ScanStatus,
};
use crate::trash_action::{move_to_trash, preflight_targets, TrashAttempt};
use crate::volumes;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ui::text::{
    display_width, pad_to_width, sanitize_os_str, sanitize_terminal, truncate_to_width,
};
use ui::{human_bytes, Palette};

const BAR_WIDTH: usize = 12;
const SPINNER_FRAMES: [&str; 8] = ["⢹", "⢺", "⢼", "⣸", "⣇", "⡧", "⡗", "⡏"];
/// Up to 11 directory rows beneath 1 live scan header = 12 lines of live progress.
const MAX_SCAN_LINES: usize = 11;

struct Screen;

impl Drop for Screen {
    fn drop(&mut self) {
        let mut out = io::stderr();
        let _ = execute!(out, DisableBracketedPaste, Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortOrder {
    SizeDesc,
    NameAsc,
    DirsFirst,
    OldestAccess,
}

impl SortOrder {
    const fn next(self) -> Self {
        match self {
            Self::SizeDesc => Self::NameAsc,
            Self::NameAsc => Self::DirsFirst,
            Self::DirsFirst => Self::OldestAccess,
            Self::OldestAccess => Self::SizeDesc,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::SizeDesc => "size",
            Self::NameAsc => "name",
            Self::DirsFirst => "type",
            Self::OldestAccess => "age",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Info,
    Ok,
    Warn,
    Err,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Normal,
    Help,
    Filtering,
    ConfirmTrash {
        targets: Vec<PathBuf>,
        blocked: Vec<(PathBuf, String)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Stay,
    Quit,
    Enter(PathBuf),
    GoUp,
    CancelScan,
    Rescan,
    Reveal(PathBuf),
    PreflightTrash(Vec<PathBuf>),
    Trash(Vec<PathBuf>),
}

enum ScanMsg {
    Progress {
        count: u64,
        bytes: u64,
        active: String,
    },
    Done(AnalysisReport),
}

struct ActiveScan {
    label: String,
    started: Instant,
    files: u64,
    bytes: u64,
    recent: VecDeque<(String, u64, u64)>,
    push_history: bool,
    initial: bool,
    rx: Receiver<ScanMsg>,
}

fn shorten_with_home(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rel) if rel.as_os_str().is_empty() => "~".into(),
        Ok(rel) => format!("~/{}", sanitize_os_str(rel.as_os_str())),
        Err(_) => sanitize_os_str(path.as_os_str()),
    }
}

impl ActiveScan {
    fn spawn(
        label: String,
        target: Option<PathBuf>,
        home: PathBuf,
        push_history: bool,
        initial: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let home_for_thread = home.clone();
        std::thread::spawn(move || {
            let mut emit = |count: u64, bytes: u64, p: &Path| {
                let short = shorten_with_home(p, &home_for_thread);
                let _ = tx.send(ScanMsg::Progress {
                    count,
                    bytes,
                    active: short,
                });
            };
            let report = match target {
                Some(path) => scan_dir_with_progress(&path, &mut emit),
                None => scan_overview_with_progress(&home_for_thread, &mut emit),
            };
            let _ = tx.send(ScanMsg::Done(report));
        });
        Self {
            label,
            started: Instant::now(),
            files: 0,
            bytes: 0,
            recent: VecDeque::with_capacity(MAX_SCAN_LINES),
            push_history,
            initial,
            rx,
        }
    }

    fn poll(&mut self) -> Option<AnalysisReport> {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                ScanMsg::Progress {
                    count,
                    bytes,
                    active,
                } => {
                    self.files = count;
                    self.bytes = bytes;
                    if let Some(last) = self.recent.back_mut() {
                        if last.0 == active {
                            last.1 = count;
                            last.2 = bytes;
                            continue;
                        }
                    }
                    if self.recent.len() >= MAX_SCAN_LINES {
                        self.recent.pop_front();
                    }
                    self.recent.push_back((active, count, bytes));
                }
                ScanMsg::Done(report) => return Some(report),
            }
        }
        None
    }
}

struct Explorer {
    home: PathBuf,
    report: AnalysisReport,
    history: Vec<AnalysisReport>,
    cache: HashMap<PathBuf, AnalysisReport>,
    cursor: usize,
    scroll: usize,
    filter: String,
    sort: SortOrder,
    show_hidden: bool,
    marked: BTreeSet<PathBuf>,
    files_approx: bool,
    mode: Mode,
    status_line: String,
    status_tone: StatusTone,
    free_summary: (String, StatusTone),
    scanning: Option<ActiveScan>,
}

impl Explorer {
    fn new(home: PathBuf, initial: AnalysisReport, free_summary: (String, StatusTone)) -> Self {
        Self {
            home,
            report: initial,
            history: Vec::new(),
            cache: HashMap::new(),
            cursor: 0,
            scroll: 0,
            filter: String::new(),
            sort: SortOrder::SizeDesc,
            show_hidden: true,
            marked: BTreeSet::new(),
            files_approx: false,
            mode: Mode::Normal,
            status_line: String::new(),
            status_tone: StatusTone::Info,
            free_summary,
            scanning: None,
        }
    }

    fn set_status(&mut self, tone: StatusTone, msg: impl Into<String>) {
        self.status_tone = tone;
        self.status_line = msg.into();
    }

    fn clear_status(&mut self) {
        self.status_line.clear();
        self.status_tone = StatusTone::Info;
    }

    fn visible_entries(&self) -> Vec<&AnalysisEntry> {
        let needle = if self.filter.is_empty() {
            None
        } else {
            Some(self.filter.to_ascii_lowercase())
        };
        let mut out: Vec<&AnalysisEntry> = self
            .report
            .entries
            .iter()
            .filter(|e| {
                if !self.show_hidden && e.name.starts_with('.') {
                    return false;
                }
                match &needle {
                    None => true,
                    Some(n) => {
                        e.name.to_ascii_lowercase().contains(n)
                            || e.path.to_string_lossy().to_ascii_lowercase().contains(n)
                    }
                }
            })
            .collect();
        match self.sort {
            SortOrder::SizeDesc => {
                out.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
            }
            SortOrder::NameAsc => {
                out.sort_by(|a, b| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                        .then_with(|| a.name.cmp(&b.name))
                });
            }
            SortOrder::DirsFirst => {
                out.sort_by(|a, b| {
                    b.is_dir
                        .cmp(&a.is_dir)
                        .then_with(|| b.size.cmp(&a.size))
                        .then_with(|| a.name.cmp(&b.name))
                });
            }
            SortOrder::OldestAccess => {
                out.sort_by(|a, b| match (&a.last_access, &b.last_access) {
                    (Some(la), Some(lb)) => la.cmp(lb).then_with(|| b.size.cmp(&a.size)),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)),
                });
            }
        }
        out
    }

    fn clamp_cursor(&mut self, page: usize) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.cursor = 0;
            self.scroll = 0;
            return;
        }
        if self.cursor >= len {
            self.cursor = len - 1;
        }
        let page = page.max(1);
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + page {
            self.scroll = self.cursor + 1 - page;
        }
    }

    fn selected_targets(&self) -> Vec<PathBuf> {
        let visible = self.visible_entries();
        if !self.marked.is_empty() {
            let visible_marked: Vec<PathBuf> = visible
                .iter()
                .filter(|e| self.marked.contains(&e.path))
                .map(|e| e.path.clone())
                .collect();
            if !visible_marked.is_empty() {
                return visible_marked;
            }
        }
        visible
            .get(self.cursor)
            .map(|e| vec![e.path.clone()])
            .unwrap_or_default()
    }

    fn shorten(&self, path: &Path) -> String {
        shorten_with_home(path, &self.home)
    }

    fn handle_key(&mut self, key: KeyEvent, page: usize) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            return Action::Quit;
        }
        if let Some(ref scan) = self.scanning {
            return match key.code {
                KeyCode::Char('q' | 'Q') => Action::Quit,
                KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                    if scan.initial {
                        Action::Quit
                    } else {
                        Action::CancelScan
                    }
                }
                _ => Action::Stay,
            };
        }
        match self.mode.clone() {
            Mode::Help => {
                if matches!(
                    key.code,
                    KeyCode::Char('?' | 'q' | 'Q' | ' ') | KeyCode::Esc | KeyCode::Enter
                ) {
                    self.mode = Mode::Normal;
                }
            }
            Mode::Filtering => match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.mode = Mode::Normal;
                    self.clamp_cursor(page);
                }
                KeyCode::Enter => {
                    self.mode = Mode::Normal;
                    self.clamp_cursor(page);
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.cursor = 0;
                    self.clamp_cursor(page);
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    self.filter.push(c);
                    self.cursor = 0;
                    self.clamp_cursor(page);
                }
                _ => {}
            },
            Mode::ConfirmTrash { targets, .. } => match key.code {
                KeyCode::Char('y' | 'Y') if !targets.is_empty() => {
                    self.mode = Mode::Normal;
                    return Action::Trash(targets);
                }
                KeyCode::Char('n' | 'N' | 'q' | 'Q') | KeyCode::Esc => {
                    self.mode = Mode::Normal;
                    self.set_status(StatusTone::Warn, "Cancelled");
                }
                _ => {}
            },
            Mode::Normal => {
                let visible = self.visible_entries();
                let len = visible.len();
                match key.code {
                    KeyCode::Char('q' | 'Q') => return Action::Quit,
                    KeyCode::Esc => {
                        if !self.filter.is_empty() {
                            self.filter.clear();
                            self.clamp_cursor(page);
                        } else {
                            return Action::Quit;
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if len > 0 && self.cursor + 1 < len {
                            self.cursor += 1;
                        }
                        self.clamp_cursor(page);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.cursor = self.cursor.saturating_sub(1);
                        self.clamp_cursor(page);
                    }
                    KeyCode::PageDown => {
                        if len > 0 {
                            self.cursor = (self.cursor + page.max(1)).min(len - 1);
                        }
                        self.clamp_cursor(page);
                    }
                    KeyCode::PageUp => {
                        self.cursor = self.cursor.saturating_sub(page.max(1));
                        self.clamp_cursor(page);
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        self.cursor = 0;
                        self.clamp_cursor(page);
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        if len > 0 {
                            self.cursor = len - 1;
                        }
                        self.clamp_cursor(page);
                    }
                    KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => {
                        if let Some(entry) = visible.get(self.cursor) {
                            if entry.is_dir {
                                return Action::Enter(entry.path.clone());
                            }
                        }
                    }
                    KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                        return Action::GoUp;
                    }
                    KeyCode::Char('?') => {
                        self.mode = Mode::Help;
                        self.clear_status();
                    }
                    KeyCode::Char('/') => {
                        self.mode = Mode::Filtering;
                        self.clear_status();
                    }
                    KeyCode::Char('s') => {
                        self.sort = self.sort.next();
                        self.cursor = 0;
                        self.scroll = 0;
                        self.set_status(
                            StatusTone::Info,
                            format!("Sorted by {}", self.sort.label()),
                        );
                    }
                    KeyCode::Char('.') => {
                        self.show_hidden = !self.show_hidden;
                        self.cursor = 0;
                        self.scroll = 0;
                        let msg = if self.show_hidden {
                            "Showing hidden entries"
                        } else {
                            "Hiding dotfiles"
                        };
                        self.set_status(StatusTone::Info, msg);
                    }
                    KeyCode::Char('c') => {
                        if !self.marked.is_empty() {
                            self.marked.clear();
                            self.set_status(StatusTone::Info, "Cleared marks");
                        }
                    }
                    KeyCode::Char(' ') => {
                        if let Some(path) = visible.get(self.cursor).map(|e| e.path.clone()) {
                            if !self.marked.remove(&path) {
                                self.marked.insert(path);
                            }
                        }
                    }
                    KeyCode::Char('a') => {
                        let paths: Vec<PathBuf> = visible.iter().map(|e| e.path.clone()).collect();
                        let all_marked =
                            !paths.is_empty() && paths.iter().all(|p| self.marked.contains(p));
                        if all_marked {
                            for p in paths {
                                self.marked.remove(&p);
                            }
                        } else {
                            for p in paths {
                                self.marked.insert(p);
                            }
                        }
                    }
                    KeyCode::Char('r') => return Action::Rescan,
                    KeyCode::Char('o') => {
                        if let Some(entry) = visible.get(self.cursor) {
                            return Action::Reveal(entry.path.clone());
                        }
                    }
                    KeyCode::Char('d') | KeyCode::Delete => {
                        let targets = self.selected_targets();
                        if !targets.is_empty() {
                            self.status_line.clear();
                            return Action::PreflightTrash(targets);
                        }
                    }
                    _ => {}
                }
            }
        }
        Action::Stay
    }

    fn push_report(&mut self, next: AnalysisReport) {
        let prev = std::mem::replace(&mut self.report, next);
        if !prev.entries.is_empty() || prev.scan_status != ScanStatus::Unavailable {
            self.cache.insert(prev.path.clone(), prev.clone());
            self.history.push(prev);
        }
        self.cursor = 0;
        self.scroll = 0;
        self.filter.clear();
        self.marked.clear();
        self.files_approx = false;
        self.clear_status();
    }

    fn frame(&self, width: usize, page: usize, pal: Palette) -> String {
        let rule_w = width.min(120);
        let mut lines = Vec::new();
        let location = if let Some(ref scan) = self.scanning {
            sanitize_terminal(&scan.label)
        } else if self.report.overview {
            "Overview".to_string()
        } else {
            self.shorten(&self.report.path)
        };
        let badge = if self.scanning.is_some() {
            String::new()
        } else {
            match self.report.scan_status {
                ScanStatus::Complete => String::new(),
                ScanStatus::Partial => format!("  {}", pal.yellow("[partial]")),
                ScanStatus::Unavailable => format!("  {}", pal.red("[unavailable]")),
            }
        };
        let (free_text, free_tone) = &self.free_summary;
        let free = if free_text.is_empty() {
            String::new()
        } else {
            let styled = match free_tone {
                StatusTone::Err => pal.red(free_text),
                StatusTone::Warn => pal.yellow(free_text),
                StatusTone::Ok => pal.green(free_text),
                StatusTone::Info => pal.dim(free_text),
            };
            format!("  ·  {styled}")
        };
        let title_w = display_width("coffee analyze") + 2;
        let badge_plain = if self.scanning.is_some() {
            ""
        } else {
            match self.report.scan_status {
                ScanStatus::Complete => "",
                ScanStatus::Partial => "  [partial]",
                ScanStatus::Unavailable => "  [unavailable]",
            }
        };
        let free_plain = if free_text.is_empty() {
            String::new()
        } else {
            format!("  ·  {free_text}")
        };
        let title_budget = width
            .saturating_sub(title_w + display_width(&free_plain) + display_width(badge_plain))
            .max(12);
        let loc_trimmed = truncate_to_width(&location, title_budget);
        lines.push(format!(
            "{}  {}{free}{badge}",
            pal.bold_cyan("coffee analyze"),
            pal.bold(&loc_trimmed)
        ));

        let visible = self.visible_entries();
        let sub = if let Some(ref scan) = self.scanning {
            let secs = scan.started.elapsed().as_secs_f64();
            format!(
                "  {} measured  ·  {} items  ·  {secs:.1}s",
                human_bytes(scan.bytes),
                scan.files
            )
        } else {
            let marked_bytes: u64 = self
                .report
                .entries
                .iter()
                .filter(|e| self.marked.contains(&e.path))
                .map(|e| e.size)
                .sum();
            let marked_str = if self.marked.is_empty() {
                String::new()
            } else {
                format!(
                    "  ·  {} marked ({})",
                    self.marked.len(),
                    human_bytes(marked_bytes)
                )
            };
            let hidden_tag = if self.show_hidden {
                ""
            } else {
                "  ·  no dotfiles"
            };
            let shown_str = if visible.len() != self.report.entries.len() {
                format!("{}/{} shown", visible.len(), self.report.entries.len())
            } else {
                format!("{} items", self.report.entries.len())
            };
            let files_prefix = if self.files_approx { "~" } else { "" };
            format!(
                "  {} allocated  ·  {shown_str}  ·  {files_prefix}{} files  ·  {} ms  ·  sort:{}{hidden_tag}{marked_str}",
                human_bytes(self.report.total_size),
                self.report.total_files,
                self.report.duration_ms,
                self.sort.label(),
            )
        };
        lines.push(pal.dim(&truncate_to_width(&sub, width)));
        lines.push(pal.dim(&"─".repeat(rule_w)));

        if let Some(ref scan) = self.scanning {
            let frame_idx =
                (scan.started.elapsed().as_millis() / 80) as usize % SPINNER_FRAMES.len();
            let spin = pal.cyan(SPINNER_FRAMES[frame_idx]);
            lines.push(format!(
                "  {spin} {}  {}",
                pal.bold("Scanning"),
                pal.cyan(&truncate_to_width(
                    &sanitize_terminal(&scan.label),
                    width.saturating_sub(14).max(10)
                )),
            ));
            let row_limit = page.min(MAX_SCAN_LINES);
            let skip = scan.recent.len().saturating_sub(row_limit);
            let slice: Vec<_> = scan.recent.iter().skip(skip).collect();
            let last_idx = slice.len().saturating_sub(1);
            for (i, (dir, seen, bytes)) in slice.iter().enumerate() {
                let branch = if i == last_idx { "└─" } else { "├─" };
                let mark = if i == last_idx {
                    pal.cyan(SPINNER_FRAMES[frame_idx])
                } else {
                    pal.green("✓")
                };
                let metrics = format!("{:>10}  {:>7}", human_bytes(*bytes), format!("{seen}"));
                let budget = width.saturating_sub(28).max(10);
                let label = truncate_to_width(&sanitize_terminal(dir), budget);
                let padded = pad_to_width(&label, budget);
                lines.push(format!(
                    "  {} {mark} {padded}  {}",
                    pal.dim(branch),
                    pal.dim(&metrics)
                ));
            }
        } else if self.mode == Mode::Help {
            lines.push(format!("  {}", pal.bold("Keyboard shortcuts")));
            let bindings = [
                ("j / k  or  ↑ / ↓", "Move cursor"),
                ("PgUp / PgDn / g / G", "Jump page, top, or bottom"),
                ("l / → / Enter", "Open selected directory"),
                ("h / ← / Backspace", "Go back / cancel nested scan"),
                ("/", "Filter visible entries"),
                ("s", "Cycle sort (size, name, type, age)"),
                (".", "Toggle dotfiles"),
                ("Space  /  a  /  c", "Mark, toggle all, or clear marks"),
                ("d / Delete", "Move selected items to Trash"),
                ("o", "Reveal in Finder (macOS)"),
                ("r", "Rescan current view"),
                ("Esc / q", "Clear filter, close help, or quit"),
            ];
            for (k, desc) in bindings {
                let text = format!("  {:<22} {desc}", k);
                lines.push(truncate_to_width(&text, width));
            }
        } else {
            let col_hdr = format!(
                "      {}  {:>5}  {:>10}  {}",
                pad_to_width("Usage", BAR_WIDTH),
                "%",
                "Size",
                "Name"
            );
            lines.push(pal.dim(&truncate_to_width(&col_hdr, width)));

            let max_size = visible.iter().map(|e| e.size).max().unwrap_or(0);
            let total_size = self.report.total_size;
            let start = self.scroll.min(visible.len());
            let end = (start + page).min(visible.len());

            if visible.is_empty() {
                let msg = match self.report.scan_status {
                    ScanStatus::Unavailable => {
                        if cfg!(target_os = "macos") {
                            "  (directory unreadable — grant Full Disk Access or check permissions)"
                        } else {
                            "  (directory unreadable — check permissions)"
                        }
                    }
                    _ if !self.filter.is_empty() => {
                        "  (no entries match filter — press Esc to clear)"
                    }
                    _ if !self.show_hidden => "  (only hidden entries — press . to show dotfiles)",
                    _ => "  (empty)",
                };
                lines.push(pal.dim(msg));
            } else {
                for (offset, entry) in visible[start..end].iter().enumerate() {
                    let idx = start + offset;
                    let active = idx == self.cursor;
                    let pointer = if active { pal.cyan("▸") } else { " ".into() };
                    let mark = if self.marked.contains(&entry.path) {
                        pal.yellow("●")
                    } else {
                        pal.dim("·")
                    };
                    let bar_frac = if max_size > 0 {
                        entry.size as f64 / max_size as f64
                    } else {
                        0.0
                    };
                    let bar_color = if bar_frac > 0.6 { "33" } else { "36" };
                    let bar = pal.bar(bar_frac, BAR_WIDTH, bar_color);
                    let pct_str = if total_size > 0 {
                        let pct = (entry.size as f64 * 100.0) / total_size as f64;
                        if pct >= 99.5 {
                            "100%".into()
                        } else if pct < 0.1 && entry.size > 0 {
                            "<0.1%".into()
                        } else {
                            format!("{pct:4.1}%")
                        }
                    } else {
                        "  0%".into()
                    };
                    let pct_padded = format!("{pct_str:>5}");
                    let size_str = if entry.scan_status == ScanStatus::Unavailable {
                        pad_to_width("unreadable", 10)
                    } else {
                        format!("{:>10}", human_bytes(entry.size))
                    };
                    let age_str = entry
                        .last_access
                        .as_deref()
                        .and_then(relative_age_label)
                        .unwrap_or_default();
                    let age_col = if age_str.is_empty() {
                        String::new()
                    } else {
                        format!("  {}", pal.dim(&format!("{age_str:>4}")))
                    };
                    let age_w = if age_str.is_empty() { 0 } else { 6 };
                    let suffix = if entry.is_dir { "/" } else { "" };
                    let status_mark = match entry.scan_status {
                        ScanStatus::Complete => "",
                        ScanStatus::Partial => " ~",
                        ScanStatus::Unavailable => " !",
                    };
                    let prefix_w = 2 + 2 + BAR_WIDTH + 2 + 5 + 2 + 10 + 2;
                    let name_budget = width
                        .saturating_sub(prefix_w + status_mark.len() + age_w)
                        .max(8);
                    let raw_name = format!("{}{suffix}", sanitize_terminal(&entry.name));
                    let trimmed = truncate_to_width(&raw_name, name_budget);
                    let padded_name = if age_w > 0 {
                        pad_to_width(&trimmed, name_budget)
                    } else {
                        trimmed
                    };
                    let name_col = if active {
                        pal.bold(&padded_name)
                    } else if entry.name.starts_with('.') {
                        pal.dim(&padded_name)
                    } else if entry.is_dir {
                        pal.cyan(&padded_name)
                    } else {
                        padded_name
                    };
                    let status_styled = match entry.scan_status {
                        ScanStatus::Partial => pal.yellow(status_mark),
                        ScanStatus::Unavailable => pal.red(status_mark),
                        ScanStatus::Complete => String::new(),
                    };
                    lines.push(format!(
                        "{pointer} {mark} {bar}  {}  {size_str}  {name_col}{status_styled}{age_col}",
                        pal.dim(&pct_padded)
                    ));
                }
            }
        }

        let target_rows = page + 4;
        while lines.len() < target_rows {
            lines.push(String::new());
        }
        lines.push(pal.dim(&"─".repeat(rule_w)));

        let detail = if self.scanning.is_some() {
            String::new()
        } else if let Some(entry) = visible.get(self.cursor) {
            let short = self.shorten(&entry.path);
            let sparse = if entry.apparent != entry.size && entry.apparent > 0 {
                format!(" (apparent {})", human_bytes(entry.apparent))
            } else {
                String::new()
            };
            let st = match entry.scan_status {
                ScanStatus::Complete => "",
                ScanStatus::Partial => " · partial",
                ScanStatus::Unavailable => " · unreadable",
            };
            let text = format!("  {short}  ·  {}{sparse}{st}", human_bytes(entry.size));
            pal.dim(&truncate_to_width(&text, width))
        } else {
            String::new()
        };
        lines.push(detail);

        let footer = match &self.mode {
            Mode::Help => pal.dim("  Press ?, Esc, Enter, Space, or q to close help"),
            Mode::Filtering => {
                let line = format!("/{}", sanitize_terminal(&self.filter));
                truncate_to_width(&line, width)
            }
            Mode::ConfirmTrash { targets, blocked } => {
                if targets.is_empty() {
                    let (item_prefix, reason) = blocked
                        .first()
                        .map(|(p, r)| {
                            let name = p
                                .file_name()
                                .map(sanitize_os_str)
                                .unwrap_or_else(|| self.shorten(p));
                            (format!(" {name}: "), r.as_str())
                        })
                        .unwrap_or_else(|| (" ".into(), "protected"));
                    let tail = format!("{item_prefix}{} · [Esc] cancel", sanitize_terminal(reason));
                    let tail_budget = width.saturating_sub(display_width("Kept safe:")).max(8);
                    format!(
                        "{}{}",
                        pal.bold_red("Kept safe:"),
                        truncate_to_width(&tail, tail_budget)
                    )
                } else {
                    let bytes: u64 = self
                        .report
                        .entries
                        .iter()
                        .filter(|e| targets.contains(&e.path))
                        .map(|e| e.size)
                        .sum();
                    let subject = if targets.len() == 1 {
                        targets[0]
                            .file_name()
                            .map(sanitize_os_str)
                            .unwrap_or_else(|| "1 item".into())
                    } else {
                        format!("{} items", targets.len())
                    };
                    let skipped_note = if let Some((bp, br)) = blocked.first() {
                        let bname = bp
                            .file_name()
                            .map(sanitize_os_str)
                            .unwrap_or_else(|| self.shorten(bp));
                        if blocked.len() == 1 {
                            format!(" · kept {bname} ({})", sanitize_terminal(br))
                        } else {
                            format!(
                                " · {} blocked ({}: {})",
                                blocked.len(),
                                bname,
                                sanitize_terminal(br)
                            )
                        }
                    } else {
                        String::new()
                    };
                    let tail = format!(
                        " {subject} ({}){skipped_note} to Trash? [y/N]",
                        human_bytes(bytes),
                    );
                    let tail_budget = width.saturating_sub(display_width("Move")).max(8);
                    format!(
                        "{}{}",
                        pal.bold_yellow("Move"),
                        truncate_to_width(&tail, tail_budget)
                    )
                }
            }
            Mode::Normal if self.scanning.is_some() => pal.dim("  Esc cancel · q / Ctrl+C quit"),
            Mode::Normal if !self.status_line.is_empty() => {
                let text = truncate_to_width(
                    &format!("  {}", sanitize_terminal(&self.status_line)),
                    width,
                );
                match self.status_tone {
                    StatusTone::Ok => pal.green(&text),
                    StatusTone::Warn => pal.yellow(&text),
                    StatusTone::Err => pal.red(&text),
                    StatusTone::Info => pal.cyan(&text),
                }
            }
            Mode::Normal => {
                let filter_hint = if self.filter.is_empty() {
                    String::new()
                } else {
                    format!("filter:{} · ", sanitize_terminal(&self.filter))
                };
                let hint = format!(
                    "  {filter_hint}j/k move · l open · h back · / filter · Space mark · d Trash · ? help · q quit"
                );
                let fit = if display_width(&hint) > width {
                    truncate_to_width(&hint, width)
                } else {
                    hint
                };
                pal.dim(&fit)
            }
        };
        lines.push(footer);
        lines.join("\r\n")
    }
}

/// Convert an ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`) into a compact age tag (`12d`, `3mo`, `2y`).
fn relative_age_label(iso: &str) -> Option<String> {
    if iso.len() < 10 {
        return None;
    }
    let y: i64 = iso.get(0..4)?.parse().ok()?;
    let m: u32 = iso.get(5..7)?.parse().ok()?;
    let d: u32 = iso.get(8..10)?.parse().ok()?;
    let days_then = days_from_civil(y, m, d);
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let days_now = (now_secs / 86_400) as i64;
    let diff = (days_now - days_then).max(0);
    Some(if diff < 1 {
        "now".into()
    } else if diff < 31 {
        format!("{diff}d")
    } else if diff < 365 {
        format!("{}mo", diff / 30)
    } else {
        format!("{}y", diff / 365)
    })
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    // Howard Hinnant's days-from-civil algorithm (public domain).
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn free_summary_for(path: &Path) -> (String, StatusTone) {
    let vols = volumes();
    let best = vols
        .iter()
        .filter(|v| path.starts_with(&v.mount_point))
        .max_by_key(|v| v.mount_point.len())
        .or_else(|| vols.first());
    let Some(v) = best else {
        return (String::new(), StatusTone::Info);
    };
    let tone = if v.is_critical() {
        StatusTone::Err
    } else if v.is_low() {
        StatusTone::Warn
    } else {
        StatusTone::Info
    };
    (format!("{} free", human_bytes(v.available)), tone)
}

fn reveal_in_finder(path: &Path) -> String {
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(path)
            .status()
        {
            Ok(s) if s.success() => format!("Revealed {}", path.display()),
            Ok(_) => "Could not reveal path in Finder".into(),
            Err(err) => format!("Finder reveal failed: {err}"),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        "Finder reveal is only available on macOS".into()
    }
}

/// Run the interactive disk explorer on the current TTY.
/// Opens immediately with a 10–12 line animated scan panel so even the initial
/// overview scan is responsive and cancellable.
pub fn run_explorer(
    start_path: Option<&Path>,
    color: bool,
    _no_progress: bool,
    initial_notice: Option<&str>,
) -> bool {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let initial_path = start_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.clone());
    let initial_report = AnalysisReport {
        scan_status: ScanStatus::Complete,
        path: initial_path.clone(),
        overview: start_path.is_none(),
        entries: Vec::new(),
        total_size: 0,
        total_files: 0,
        duration_ms: 0,
    };
    let label = match start_path {
        Some(p) => shorten_with_home(p, &home),
        None => "Overview".into(),
    };
    let free = free_summary_for(&initial_path);
    let mut app = Explorer::new(home.clone(), initial_report, free);
    if let Some(note) = initial_notice {
        app.set_status(StatusTone::Warn, note);
    }
    app.scanning = Some(ActiveScan::spawn(
        label,
        start_path.map(Path::to_path_buf),
        home,
        false,
        true,
    ));

    if terminal::enable_raw_mode().is_err() {
        eprintln!("coffee: failed to enable raw terminal mode for interactive explorer");
        return false;
    }
    let _screen = Screen;
    let mut out = io::stderr();
    if execute!(out, EnterAlternateScreen, Hide, EnableBracketedPaste).is_err() {
        return false;
    }

    loop {
        if let Some(scan) = app.scanning.as_mut() {
            if let Some(next) = scan.poll() {
                let push_history = scan.push_history;
                let was_initial = scan.initial;
                app.scanning = None;
                app.free_summary = free_summary_for(&next.path);
                if push_history {
                    app.push_report(next);
                } else {
                    app.report = next;
                    app.marked.clear();
                    app.cursor = 0;
                    app.scroll = 0;
                    if was_initial {
                        if app.status_line.is_empty() {
                            app.clear_status();
                        }
                    } else {
                        app.files_approx = false;
                        app.set_status(StatusTone::Ok, "Rescanned");
                    }
                }
            }
        }
        let Ok(dims) = terminal::size() else {
            return false;
        };
        let (cols, rows) = dims;
        let ready = cols >= 46 && rows >= 12;
        // Reserve header (2) + rule (1) + column header (1) + rule (1) + detail (1) + footer (1) = 7.
        let page = usize::from(rows.saturating_sub(7)).max(1);
        if app.scanning.is_none() {
            app.clamp_cursor(page);
        }
        let frame = if ready {
            app.frame(
                usize::from(cols).saturating_sub(1),
                page,
                Palette::new(color),
            )
        } else {
            "Enlarge terminal to 46×12 or Q to quit".into()
        };
        let mut buf = String::with_capacity(frame.len() + 64);
        for line in frame.split("\r\n") {
            buf.push_str(line);
            buf.push_str("\x1b[K\r\n");
        }
        if buf.ends_with("\r\n") {
            buf.truncate(buf.len() - 2);
        }
        if execute!(
            out,
            MoveTo(0, 0),
            crossterm::style::Print(&buf),
            Clear(ClearType::FromCursorDown)
        )
        .is_err()
            || out.flush().is_err()
        {
            return false;
        }
        let poll_ms = if app.scanning.is_some() { 80 } else { 200 };
        let Ok(true) = event::poll(Duration::from_millis(poll_ms)) else {
            continue;
        };
        let Ok(Event::Key(key)) = event::read() else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if !ready {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('q' | 'Q'))
                || key.modifiers.contains(KeyModifiers::CONTROL)
            {
                return true;
            }
            continue;
        }
        match app.handle_key(key, page) {
            Action::Stay => {}
            Action::Quit => return true,
            Action::CancelScan => {
                app.scanning = None;
                app.set_status(StatusTone::Warn, "Scan cancelled");
            }
            Action::Enter(dir) => {
                if let Some(cached) = app.cache.remove(&dir) {
                    app.scanning = None;
                    app.free_summary = free_summary_for(&cached.path);
                    app.push_report(cached);
                } else {
                    let label = app.shorten(&dir);
                    app.scanning = Some(ActiveScan::spawn(
                        label,
                        Some(dir),
                        app.home.clone(),
                        true,
                        false,
                    ));
                }
            }
            Action::GoUp => {
                app.scanning = None;
                if let Some(prev) = app.history.pop() {
                    app.cache
                        .insert(app.report.path.clone(), app.report.clone());
                    app.report = prev;
                    app.free_summary = free_summary_for(&app.report.path);
                    app.cursor = 0;
                    app.scroll = 0;
                    app.filter.clear();
                    app.marked.clear();
                    app.status_line.clear();
                } else if !app.report.overview {
                    if let Some(parent) = app.report.path.parent().map(Path::to_path_buf) {
                        if let Some(cached) = app.cache.remove(&parent) {
                            app.free_summary = free_summary_for(&cached.path);
                            app.push_report(cached);
                        } else {
                            let label = app.shorten(&parent);
                            app.scanning = Some(ActiveScan::spawn(
                                label,
                                Some(parent),
                                app.home.clone(),
                                true,
                                false,
                            ));
                        }
                    }
                }
            }
            Action::Rescan => {
                app.cache.remove(&app.report.path);
                let (label, target) = if app.report.overview {
                    ("Overview".to_string(), None)
                } else {
                    (app.shorten(&app.report.path), Some(app.report.path.clone()))
                };
                app.scanning = Some(ActiveScan::spawn(
                    label,
                    target,
                    app.home.clone(),
                    false,
                    false,
                ));
            }
            Action::Reveal(target) => {
                let msg = reveal_in_finder(&target);
                let tone = if msg.starts_with("Revealed ") {
                    StatusTone::Ok
                } else {
                    StatusTone::Warn
                };
                app.set_status(tone, msg);
            }
            Action::PreflightTrash(targets) => {
                let batch = preflight_targets(&targets, &app.home);
                if batch.allowed.is_empty() {
                    let reason = batch
                        .blocked
                        .first()
                        .map(|(_, r)| r.as_str())
                        .unwrap_or("protected");
                    app.set_status(StatusTone::Err, format!("Kept safe: {reason}"));
                } else {
                    app.mode = Mode::ConfirmTrash {
                        targets: batch.allowed,
                        blocked: batch.blocked,
                    };
                }
            }
            Action::Trash(targets) => {
                let mut moved = 0usize;
                let mut moved_bytes = 0u64;
                let mut moved_any_dir = false;
                let mut last_err = None;
                let mut moved_set = BTreeSet::new();
                for path in targets {
                    let is_dir = app
                        .report
                        .entries
                        .iter()
                        .find(|e| e.path == path)
                        .is_some_and(|e| e.is_dir);
                    match move_to_trash(&path, &app.home) {
                        TrashAttempt::Moved { allocated } => {
                            moved += 1;
                            moved_any_dir |= is_dir;
                            moved_bytes = moved_bytes.saturating_add(allocated);
                            moved_set.insert(path);
                        }
                        TrashAttempt::Refused(msg) => {
                            last_err = Some(msg);
                        }
                    }
                }
                if !moved_set.is_empty() {
                    let removed_files = app
                        .report
                        .entries
                        .iter()
                        .filter(|e| moved_set.contains(&e.path) && !e.is_dir)
                        .count() as u64;
                    app.report.entries.retain(|e| !moved_set.contains(&e.path));
                    app.report.total_size = app
                        .report
                        .entries
                        .iter()
                        .fold(0u64, |acc, e| acc.saturating_add(e.size));
                    if moved_any_dir {
                        app.files_approx = true;
                    }
                    app.report.total_files = app.report.total_files.saturating_sub(removed_files);
                    for p in &moved_set {
                        app.marked.remove(p);
                        app.cache.remove(p);
                    }
                    // Invalidate cached ancestors so stepping up shows updated totals.
                    let current = app.report.path.clone();
                    app.cache.retain(|k, _| !current.starts_with(k));
                    app.history.clear();
                    app.free_summary = free_summary_for(&app.report.path);
                }
                let (tone, msg) = match (moved, last_err) {
                    (0, Some(err)) => (StatusTone::Err, format!("Kept: {err}")),
                    (n, Some(err)) => (
                        StatusTone::Warn,
                        format!(
                            "Moved {n} to Trash ({}) · kept some: {err}",
                            human_bytes(moved_bytes)
                        ),
                    ),
                    (n, None) => {
                        let noun = if n == 1 { "item" } else { "items" };
                        (
                            StatusTone::Ok,
                            format!("Moved {n} {noun} to Trash ({})", human_bytes(moved_bytes)),
                        )
                    }
                };
                app.set_status(tone, msg);
                app.clamp_cursor(page);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    fn sample_report() -> AnalysisReport {
        AnalysisReport {
            scan_status: ScanStatus::Complete,
            path: PathBuf::from("/tmp/root"),
            overview: false,
            entries: vec![
                AnalysisEntry {
                    scan_status: ScanStatus::Complete,
                    name: ".hidden".into(),
                    path: PathBuf::from("/tmp/root/.hidden"),
                    size: 10,
                    apparent: 10,
                    is_dir: false,
                    last_access: Some("2020-01-01T00:00:00Z".into()),
                },
                AnalysisEntry {
                    scan_status: ScanStatus::Complete,
                    name: "alpha".into(),
                    path: PathBuf::from("/tmp/root/alpha"),
                    size: 100,
                    apparent: 100,
                    is_dir: true,
                    last_access: None,
                },
                AnalysisEntry {
                    scan_status: ScanStatus::Complete,
                    name: "beta.log".into(),
                    path: PathBuf::from("/tmp/root/beta.log"),
                    size: 50,
                    apparent: 100,
                    is_dir: false,
                    last_access: Some("2025-01-01T00:00:00Z".into()),
                },
            ],
            total_size: 160,
            total_files: 3,
            duration_ms: 1,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn explorer_navigation_sort_hidden_filter_mark_and_trash_confirm() {
        let mut app = Explorer::new(
            PathBuf::from("/tmp"),
            sample_report(),
            ("10 GiB free".into(), StatusTone::Info),
        );
        assert_eq!(app.visible_entries()[0].name, "alpha");
        assert_eq!(app.handle_key(key(Char('j')), 10), Action::Stay);
        assert_eq!(app.cursor, 1);
        assert_eq!(app.handle_key(key(Char('k')), 10), Action::Stay);
        assert_eq!(app.cursor, 0);
        assert_eq!(
            app.handle_key(key(Enter), 10),
            Action::Enter(PathBuf::from("/tmp/root/alpha"))
        );

        // Sort cycles size -> name -> type -> age.
        app.handle_key(key(Char('s')), 10);
        assert_eq!(app.sort, SortOrder::NameAsc);
        assert_eq!(app.visible_entries()[0].name, ".hidden");
        app.handle_key(key(Char('.')), 10);
        assert!(!app.show_hidden);
        assert_eq!(app.visible_entries().len(), 2);
        app.handle_key(key(Char('.')), 10);
        app.handle_key(key(Char('s')), 10);
        app.handle_key(key(Char('s')), 10);
        assert_eq!(app.sort, SortOrder::OldestAccess);
        assert_eq!(app.visible_entries()[0].name, ".hidden");
        app.handle_key(key(Char('s')), 10);
        assert_eq!(app.sort, SortOrder::SizeDesc);

        // Filter narrows visible rows.
        app.handle_key(key(Char('/')), 10);
        app.handle_key(key(Char('b')), 10);
        app.handle_key(key(Enter), 10);
        assert_eq!(app.visible_entries().len(), 1);
        assert_eq!(app.visible_entries()[0].name, "beta.log");

        // Space marks current entry; d requests preflight safety check before confirmation.
        app.handle_key(key(Char(' ')), 10);
        assert_eq!(app.marked.len(), 1);
        assert_eq!(
            app.handle_key(key(Char('d')), 10),
            Action::PreflightTrash(vec![PathBuf::from("/tmp/root/beta.log")])
        );

        // Once preflight clears the target, ConfirmTrash gates deletion on explicit y.
        app.mode = Mode::ConfirmTrash {
            targets: vec![PathBuf::from("/tmp/root/beta.log")],
            blocked: Vec::new(),
        };
        assert_eq!(app.handle_key(key(Char('n')), 10), Action::Stay);
        assert_eq!(app.mode, Mode::Normal);
        app.mode = Mode::ConfirmTrash {
            targets: vec![PathBuf::from("/tmp/root/beta.log")],
            blocked: Vec::new(),
        };
        assert_eq!(
            app.handle_key(key(Char('y')), 10),
            Action::Trash(vec![PathBuf::from("/tmp/root/beta.log")])
        );

        // Blocked-only confirmation refuses y.
        app.mode = Mode::ConfirmTrash {
            targets: Vec::new(),
            blocked: vec![(PathBuf::from("/tmp/root/beta.log"), "protected".into())],
        };
        assert_eq!(app.handle_key(key(Char('y')), 10), Action::Stay);
        app.mode = Mode::Normal;

        // Frame renders column headers, share %, detail strip (with apparent), status, and compact footer.
        let status_frame = app.frame(100, 14, Palette::new(false));
        assert!(status_frame.contains("Cancelled"), "{status_frame}");
        app.clear_status();
        let frame = app.frame(100, 14, Palette::new(false));
        assert!(frame.contains("beta.log"), "{frame}");
        assert!(frame.contains("Usage"), "{frame}");
        assert!(frame.contains("apparent"), "{frame}");
        assert!(frame.contains("? help"), "{frame}");

        // Help overlay toggles cleanly with ? and closes with Esc.
        app.handle_key(key(Char('?')), 10);
        assert_eq!(app.mode, Mode::Help);
        let help_frame = app.frame(100, 16, Palette::new(false));
        assert!(help_frame.contains("Keyboard shortcuts"), "{help_frame}");
        app.handle_key(key(Esc), 10);
        assert_eq!(app.mode, Mode::Normal);

        // Single-item Trash prompt names the target; blocked prompt names item and reason.
        app.mode = Mode::ConfirmTrash {
            targets: vec![PathBuf::from("/tmp/root/beta.log")],
            blocked: vec![(PathBuf::from("/tmp/root/alpha"), "protected".into())],
        };
        let prompt = app.frame(100, 14, Palette::new(false));
        assert!(prompt.contains("beta.log"), "{prompt}");
        assert!(prompt.contains("alpha (protected)"), "{prompt}");
        app.mode = Mode::Normal;

        // c clears marks; hidden marks filtered out are not targeted by d.
        assert_eq!(app.marked.len(), 1);
        app.handle_key(key(Char('c')), 10);
        assert!(app.marked.is_empty());
        app.marked.insert(PathBuf::from("/tmp/root/.hidden"));
        assert_eq!(
            app.selected_targets(),
            vec![PathBuf::from("/tmp/root/beta.log")]
        );
    }

    #[test]
    fn relative_age_label_formats_dates() {
        assert_eq!(
            relative_age_label("1970-01-01T00:00:00Z").map(|s| s.ends_with('y')),
            Some(true)
        );
        assert!(relative_age_label("bad").is_none());
    }
}
