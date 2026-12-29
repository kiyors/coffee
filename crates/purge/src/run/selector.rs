//! The picker can only narrow discovery. Display strings never identify a deletion target.
use super::*;
use clean::plan::Guard;
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use ui::text::{
    display_width, pad_to_width, sanitize_os_str, sanitize_terminal, truncate_to_width,
};
use ui::{human_bytes, Palette};

struct Row {
    index: usize,
    project: PathBuf,
    label: String,
    artifact: String,
    path: String,
    age: String,
    bytes: u64,
    selected: bool,
}

impl Row {
    fn new(index: usize, action: &Action, home: &Path) -> Self {
        let path = action.target.full_path();
        let parent = path.parent().expect("artifact below scan root");
        // The Git guard already recorded repository boundaries, including nested repos.
        let project = action
            .guards
            .iter()
            .find_map(|guard| match guard {
                Guard::NoTrackedContent { repo_root }
                    if repo_root.starts_with(&action.target.root)
                        && parent.starts_with(repo_root) =>
                {
                    Some(repo_root.as_path())
                }
                _ => None,
            })
            .unwrap_or_else(|| {
                parent
                    .ancestors()
                    .take_while(|dir| dir.starts_with(&action.target.root))
                    .find(|dir| {
                        ["pnpm-workspace.yaml", "turbo.json", "nx.json"]
                            .iter()
                            .any(|name| dir.join(name).is_file())
                    })
                    .unwrap_or(parent)
            });
        let age = action
            .guards
            .iter()
            .find_map(|guard| match guard {
                Guard::Age {
                    observed_age_secs: s,
                    ..
                } if *s >= 86400 => Some(format!("{}d", s / 86400)),
                Guard::Age {
                    observed_age_secs: s,
                    ..
                } => Some(format!("{}h", s / 3600)),
                _ => None,
            })
            .unwrap_or_else(|| "?".into());
        let shorten = |p: &Path| match p.strip_prefix(home) {
            Ok(rel) => format!("~/{}", sanitize_os_str(rel.as_os_str())),
            Err(_) => sanitize_os_str(p.as_os_str()),
        };
        Self {
            index,
            project: project.to_owned(),
            label: shorten(project),
            artifact: sanitize_os_str(path.strip_prefix(project).unwrap_or(&path).as_os_str()),
            path: shorten(&path),
            age,
            bytes: action.estimate.allocated,
            selected: false,
        }
    }
}

#[derive(Default)]
struct Picker {
    rows: Vec<Row>,
    cursor: usize,
    query: String,
    finding: bool,
    confirming: bool,
    message: &'static str,
}

enum Decision {
    Stay,
    Accept,
    Cancel,
}

impl Picker {
    fn group(&self) -> std::ops::Range<usize> {
        let project = &self.rows[self.cursor].project;
        self.rows.partition_point(|r| r.project < *project)
            ..self.rows.partition_point(|r| r.project <= *project)
    }

    fn find(&mut self, start: usize) {
        let term = self.query.to_lowercase();
        if let Some(i) = (start..self.rows.len())
            .chain(0..start)
            .find(|&i| self.rows[i].path.to_lowercase().contains(&term))
        {
            self.cursor = i;
        } else {
            self.message = "No match";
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
        if self.finding {
            match key.code {
                Esc => self.finding = false,
                Enter => {
                    self.finding = false;
                    self.find(0);
                }
                Backspace => {
                    self.query.pop();
                }
                Char(c) if !c.is_control() => self.query.push(c),
                _ => {}
            }
            return Decision::Stay;
        }
        if matches!(key.code, Char('q' | 'Q')) {
            return Decision::Cancel;
        }
        if self.confirming {
            match key.code {
                Char('y' | 'Y') => return Decision::Accept,
                Esc | Enter | Char('n' | 'N') => self.confirming = false,
                _ => {}
            }
            return Decision::Stay;
        }
        let last = self.rows.len() - 1;
        match key.code {
            Esc => return Decision::Cancel,
            Up | Char('k') => self.cursor = self.cursor.saturating_sub(1),
            Down | Char('j') => self.cursor = (self.cursor + 1).min(last),
            Home => self.cursor = 0,
            End => self.cursor = last,
            PageUp | Left => self.cursor = self.cursor.saturating_sub(page),
            PageDown | Right => self.cursor = (self.cursor + page).min(last),
            Char('[') => {
                self.cursor = self.group().start.saturating_sub(1);
                self.cursor = self.group().start;
            }
            Char(']' | 'x' | 'X') => {
                let group = self.group();
                if key.code != Char(']') {
                    for row in &mut self.rows[group.clone()] {
                        row.selected = false;
                    }
                }
                if group.end <= last {
                    self.cursor = group.end;
                }
            }
            Char('/') => {
                self.query.clear();
                self.finding = true;
            }
            Char('n' | 'N') if !self.query.is_empty() => self.find(self.cursor + 1),
            Char(' ') => self.rows[self.cursor].selected ^= true,
            Char('a' | 'A') => self.rows.iter_mut().for_each(|r| r.selected = true),
            Char('i' | 'I') => self.rows.iter_mut().for_each(|r| r.selected ^= true),
            Enter if self.rows.iter().any(|r| r.selected) => self.confirming = true,
            Enter => self.message = "Select an artifact with Space first",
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

    fn frame(&self, width: usize, page: usize, pal: Palette) -> String {
        let fit = |s: &str| truncate_to_width(s, width);
        let selected = self.rows.iter().filter(|r| r.selected);
        let count = selected.clone().count();
        let bytes = selected.fold(0u64, |n, r| n.saturating_add(r.bytes));
        let mut lines = vec![
            pal.bold(&fit("Select Artifacts to Purge")),
            if self.message.is_empty() {
                pal.green(&fit(&format!(
                    "{} selected · {} estimated",
                    count,
                    human_bytes(bytes)
                )))
            } else {
                pal.yellow(&fit(self.message))
            },
        ];
        let start = self
            .cursor
            .saturating_sub(page / 2)
            .min(self.rows.len().saturating_sub(page));
        for (i, row) in self.rows.iter().enumerate().skip(start).take(page) {
            let prev = i > 0 && self.rows[i - 1].project == row.project;
            let next = self
                .rows
                .get(i + 1)
                .is_some_and(|r| r.project == row.project);
            let branch = match (prev, next) {
                (false, true) => "┌",
                (true, true) => "├",
                (true, false) => "└",
                _ => "─",
            };
            let focus = i == self.cursor;
            let mark = if row.selected {
                pal.green("●")
            } else {
                "○".into()
            };
            let arrow = if focus { "➤" } else { " " };
            let size = human_bytes(row.bytes);
            let available =
                width.saturating_sub(13 + display_width(&size) + display_width(&row.age));
            let artifact = truncate_to_width(&row.artifact, available * 2 / 3);
            let left = available - display_width(&artifact);
            let label = pad_to_width(&truncate_to_width(&row.label, left), left);
            let text = format!("{branch} {label} {size} | {artifact} | {}", row.age);
            lines.push(format!(
                "{arrow} {mark} {}",
                if focus { pal.bold_cyan(&text) } else { text }
            ));
        }
        let row = &self.rows[self.cursor];
        let project = &self.rows[self.group()];
        let total = project.iter().fold(0u64, |n, r| n.saturating_add(r.bytes));
        let chosen = project.iter().filter(|r| r.selected).count();
        let stats = format!(
            " · {} · {chosen}/{} selected",
            human_bytes(total),
            project.len()
        );
        let label = truncate_to_width(&row.label, width.saturating_sub(9 + display_width(&stats)));
        lines.push(String::new());
        lines.push(fit(&format!("Project: {label}{stats}")));
        lines.push(fit(&format!("Path: {}", row.path)));
        lines.push(String::new());
        if self.finding {
            lines.push(pal.cyan(&fit(&format!("Find: {}▏", sanitize_terminal(&self.query)))));
        } else if self.confirming {
            lines.push(pal.bold_yellow(&fit(&format!("Delete {count} permanently? [y/N]"))));
        } else {
            let help = "↑↓ Move  [] Projects  / Find  N Next  Space Select  Enter Confirm  A All  I Invert  X Skip Project  Q Quit";
            if display_width(help) <= width {
                lines.push(pal.dim(help));
            } else {
                lines.push(pal.dim(&fit("↑↓ Move  Space Select  Enter Confirm  Q Quit")));
                lines.push(pal.dim(&fit("[] Project  / Find  A All  I Invert  X Skip")));
            }
        }
        lines.join("\r\n")
    }
}

// Restore both terminal modes on errors, interrupts and unwinding.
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

pub(super) fn choose(
    mut actions: Vec<Action>,
    home: &Path,
    color: bool,
) -> io::Result<Option<Vec<Action>>> {
    let mut picker = Picker {
        rows: actions
            .iter()
            .enumerate()
            .map(|(i, a)| Row::new(i, a, home))
            .collect(),
        ..Picker::default()
    };
    picker
        .rows
        .sort_by(|a, b| a.project.cmp(&b.project).then(b.bytes.cmp(&a.bytes)));
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    let mut out = io::stderr();
    execute!(out, EnterAlternateScreen, Hide, EnableBracketedPaste)?;
    loop {
        let dims = terminal::size()?;
        let (cols, rows) = dims;
        let ready = cols >= 46 && rows >= 10;
        let page = usize::from(rows.saturating_sub(9));
        let frame = if ready {
            picker.frame(usize::from(cols) - 1, page, Palette::new(color))
        } else {
            "Enlarge terminal to 46×10 or Q to quit".into()
        };
        execute!(
            out,
            MoveTo(0, 0),
            Clear(ClearType::All),
            crossterm::style::Print(frame)
        )?;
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
                // Sorting and searching only change the view, never the discovered identities.
                let mut flags = picker.selected_indices().into_iter();
                actions.retain(|_| flags.next().unwrap_or(false));
                return Ok(Some(actions));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    fn picker() -> Picker {
        let rows = [
            (2, "one", "web/dist"),
            (0, "one", "target"),
            (1, "two", ".astro"),
        ]
        .into_iter()
        .map(|(index, project, artifact)| Row {
            index,
            project: project.into(),
            label: format!("~/dev/{project}"),
            artifact: artifact.into(),
            path: format!("~/dev/{project}/{artifact}"),
            bytes: 4096,
            age: "2d".into(),
            selected: false,
        })
        .collect();
        Picker {
            rows,
            ..Picker::default()
        }
    }

    fn press(picker: &mut Picker, code: KeyCode) -> Decision {
        picker.key(KeyEvent::new(code, KeyModifiers::NONE), 2)
    }

    #[test]
    fn sorted_rows_narrow_the_original_discovery_and_require_confirmation() {
        let mut p = picker();
        assert_eq!(p.selected_indices(), [false; 3]);
        press(&mut p, Enter);
        assert!(!p.confirming);
        press(&mut p, Char(' '));
        assert_eq!(p.selected_indices(), [false, false, true]);
        let frame = p.frame(100, 3, Palette::new(false));
        assert!(frame.contains("1 selected · 4.0 KiB"));
        assert!(frame.contains("1/2 selected"));
        press(&mut p, Enter);
        assert!(p.confirming);
        press(&mut p, Enter);
        assert!(!p.confirming);
        assert!(matches!(press(&mut p, Char('y')), Decision::Stay));
        press(&mut p, Enter);
        assert!(matches!(press(&mut p, Char('Y')), Decision::Accept));
        assert!(matches!(press(&mut p, Char('q')), Decision::Cancel));
    }

    #[test]
    fn project_navigation_skip_and_invert_preserve_other_projects() {
        let mut p = picker();
        press(&mut p, Char('A'));
        press(&mut p, Down);
        press(&mut p, Char('X'));
        assert_eq!(p.cursor, 2);
        assert_eq!(p.selected_indices(), [false, true, false]);
        press(&mut p, Char('['));
        assert_eq!(p.cursor, 0);
        press(&mut p, Char('i'));
        assert_eq!(p.selected_indices(), [true, false, true]);
        press(&mut p, Char(']'));
        assert_eq!(p.cursor, 2);
        press(&mut p, Up);
        assert_eq!(p.cursor, 1);
    }

    #[test]
    fn search_does_not_treat_query_characters_as_commands() {
        let mut p = picker();
        for c in "/ASTRO".chars() {
            press(&mut p, Char(c));
        }
        press(&mut p, Enter);
        assert_eq!(p.cursor, 2);
        assert_eq!(p.selected_indices(), [false; 3]);
        for c in "/one".chars() {
            press(&mut p, Char(c));
        }
        press(&mut p, Enter);
        press(&mut p, Char('n'));
        assert_eq!(p.cursor, 1);
        let frame = p.frame(45, 1, Palette::new(false));
        assert!(frame.contains("target") && !frame.contains("web/dist"));
        assert!(frame
            .lines()
            .all(|line| display_width(line.trim_end()) <= 45));
        assert!(matches!(
            p.key(KeyEvent::new(Char('c'), KeyModifiers::CONTROL), 1),
            Decision::Cancel
        ));
    }
}
