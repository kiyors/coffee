use super::render::{compose_frame_lines_styled, compose_frame_lines_with_min_height};
use super::*;
use crate::progress::{Progress, ProgressEvent, ProgressUnit, RunId, TaskId, TaskOutcome};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
struct MockTerminal {
    buf: Rc<RefCell<Vec<u8>>>,
    size: Rc<RefCell<(u16, u16)>>,
    tty: bool,
    fail_after: Rc<RefCell<Option<usize>>>,
    writes: Rc<RefCell<usize>>,
}

impl MockTerminal {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            buf: Rc::new(RefCell::new(Vec::new())),
            size: Rc::new(RefCell::new((cols, rows))),
            tty: true,
            fail_after: Rc::new(RefCell::new(None)),
            writes: Rc::new(RefCell::new(0)),
        }
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.buf.borrow()).into_owned()
    }

    fn set_size(&self, cols: u16, rows: u16) {
        *self.size.borrow_mut() = (cols, rows);
    }

    fn fail_next_write(&self) {
        *self.fail_after.borrow_mut() = Some(*self.writes.borrow());
    }
}

impl Write for MockTerminal {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut count = self.writes.borrow_mut();
        if let Some(limit) = *self.fail_after.borrow() {
            if *count >= limit {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
            }
        }
        *count += 1;
        self.buf.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl LiveTerminal for MockTerminal {
    fn size(&self) -> io::Result<(u16, u16)> {
        Ok(*self.size.borrow())
    }

    fn is_tty(&self) -> bool {
        self.tty
    }
}

fn at_ms(ms: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
}

fn base_input(cols: u16, rows: u16) -> ActivationInput {
    ActivationInput {
        stderr_is_tty: true,
        term_is_dumb: false,
        no_progress: false,
        quiet: false,
        json: false,
        no_color: false,
        cols,
        rows,
    }
}

#[test]
fn activation_rules_match_terminal_and_flag_constraints() {
    assert_eq!(decide_mode(base_input(80, 24)), LiveMode::Tree);
    assert_eq!(decide_mode(base_input(40, 10)), LiveMode::Tree);
    assert_eq!(decide_mode(base_input(39, 10)), LiveMode::SingleLine);
    assert_eq!(decide_mode(base_input(40, 9)), LiveMode::SingleLine);
    assert_eq!(decide_mode(base_input(20, 8)), LiveMode::SingleLine);
    assert_eq!(decide_mode(base_input(19, 8)), LiveMode::Disabled);
    assert_eq!(decide_mode(base_input(20, 7)), LiveMode::Disabled);

    let mut no_color = base_input(80, 24);
    no_color.no_color = true;
    assert_eq!(decide_mode(no_color), LiveMode::Tree);

    let mut non_tty = base_input(80, 24);
    non_tty.stderr_is_tty = false;
    assert_eq!(decide_mode(non_tty), LiveMode::Disabled);

    let mut dumb = base_input(80, 24);
    dumb.term_is_dumb = true;
    assert_eq!(decide_mode(dumb), LiveMode::Disabled);

    let mut quiet = base_input(80, 24);
    quiet.quiet = true;
    assert_eq!(decide_mode(quiet), LiveMode::Disabled);

    let mut json = base_input(80, 24);
    json.json = true;
    assert_eq!(decide_mode(json), LiveMode::Disabled);

    let mut no_progress = base_input(80, 24);
    no_progress.no_progress = true;
    assert_eq!(decide_mode(no_progress), LiveMode::Disabled);
}

#[test]
fn frames_use_sync_markers_hide_restore_cursor_and_clear_on_exit() {
    let term = MockTerminal::new(60, 15);
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: Some(Progress::determinate(2, 4, ProgressUnit::Items)),
        detail: Some("item\x1b[31m-1".into()),
        at: at_ms(0),
    });

    let mut driver = LiveDriver::new(term.clone(), base_input(60, 15));
    assert_eq!(driver.mode(), LiveMode::Tree);
    assert!(term.output().contains("\x1b[?25l")); // cursor hide

    let out = driver.render(&model, at_ms(0), true, true);
    assert!(matches!(out, RenderOutcome::Rendered));

    // Throttled progress update at +20ms is skipped (33ms frame target).
    let skipped = driver.render(&model, at_ms(20), false, true);
    assert!(matches!(skipped, RenderOutcome::Skipped));

    // At +40ms, the next frame renders.
    let next = driver.render(&model, at_ms(40), false, true);
    assert!(matches!(next, RenderOutcome::Rendered));

    let finished = driver.finish();
    assert!(matches!(finished, RenderOutcome::Rendered));

    let raw = term.output();
    assert!(raw.contains(SYNC_START));
    assert!(raw.contains(SYNC_END));
    assert!(raw.contains("\x1b[?25h")); // cursor show
    assert!(raw.contains("\x1b[J")); // clear from cursor down
    assert!(raw.contains("coffee clean"));
    assert!(raw.contains("2/4 items (50%)"));
    assert!(!raw.contains("\x1b[31m")); // untrusted escape was sanitized
    assert!(!raw.contains("\x1b[?1049h")); // no alternate screen
}

#[test]
fn wide_frame_sanitizes_untrusted_detail() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: Some(Progress::determinate(2, 4, ProgressUnit::Items)),
        detail: Some("item\x1b[31m-1".into()),
        at: at_ms(0),
    });
    let lines = compose_frame_lines_styled(&model, at_ms(0), LiveMode::Tree, 140, 20, false);
    let joined = lines.join("\n");
    assert!(joined.contains("item\\x1b[31m-1"));
    assert!(!joined.contains("\x1b[31m"));
}

#[test]
fn drop_restores_cursor_and_clears_without_finish() {
    let term = MockTerminal::new(60, 15);
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at_ms(0),
    });

    {
        let mut driver = LiveDriver::new(term.clone(), base_input(60, 15));
        let _ = driver.render(&model, at_ms(0), true, false);
    }

    let raw = term.output();
    assert!(raw.contains("\x1b[?25l"));
    assert!(raw.contains("\x1b[?25h"));
    assert!(raw.contains("\x1b[J"));
}

#[test]
fn small_terminal_uses_single_line_and_shrink_disables() {
    let term = MockTerminal::new(30, 9);
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });

    let mut driver = LiveDriver::new(term.clone(), base_input(30, 9));
    assert_eq!(driver.mode(), LiveMode::SingleLine);
    assert!(matches!(
        driver.render(&model, at_ms(0), true, true),
        RenderOutcome::Rendered
    ));
    assert_eq!(driver.rendered_lines, 1);

    // Shrinking below 20x8 skips rendering and clears prior live line.
    term.set_size(10, 5);
    assert!(matches!(
        driver.render(&model, at_ms(200), true, true),
        RenderOutcome::Skipped
    ));
    assert_eq!(driver.rendered_lines, 0);
    let _ = driver.finish();
}

#[test]
fn write_failure_retires_live_driver_without_aborting() {
    let term = MockTerminal::new(60, 15);
    let mut model = ProgressModel::new(RunId(1), "clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "clean".into(),
        at: at_ms(0),
    });

    let mut driver = LiveDriver::new(term.clone(), base_input(60, 15));
    term.fail_next_write();
    let outcome = driver.render(&model, at_ms(0), true, true);
    assert!(matches!(outcome, RenderOutcome::Retired(_)));
    assert!(driver.is_retired());
    assert_eq!(driver.mode(), LiveMode::Disabled);

    // Subsequent calls are harmless no-ops.
    assert!(matches!(
        driver.render(&model, at_ms(100), true, true),
        RenderOutcome::Skipped
    ));
    assert!(matches!(driver.finish(), RenderOutcome::Skipped));
}

#[test]
fn tree_mode_renders_connectors_bars_and_status_footer() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(100),
        parent: None,
        label: "caches".into(),
        progress: Some(Progress::determinate(1, 3, ProgressUnit::Items)),
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: Some(TaskId(100)),
        label: "npm cache".into(),
        progress: Some(Progress::determinate(2, 4, ProgressUnit::Items)),
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1),
        outcome: TaskOutcome::Done,
        detail: None,
        at: at_ms(1000),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(2),
        parent: Some(TaskId(100)),
        label: "cargo cache".into(),
        progress: Some(Progress::determinate(1, 2, ProgressUnit::Items)),
        detail: None,
        at: at_ms(1000),
    });
    // A second queued scope stays blue `⏸` until started.
    model.apply(ProgressEvent::TaskQueued {
        id: TaskId(101),
        parent: None,
        label: "tmp".into(),
        progress: Some(Progress::determinate(0, 2, ProgressUnit::Items)),
        detail: None,
    });

    let plain = compose_frame_lines_styled(&model, at_ms(2000), LiveMode::Tree, 80, 20, false);
    let plain_joined = plain.join("\n");
    assert!(plain_joined.contains("╭─ "));
    assert!(plain_joined.contains("├─ "));
    assert!(plain_joined.contains("━"));
    assert!(plain_joined.contains("┢━ Status"));
    assert!(plain_joined.contains("┃  Tasks"));
    assert!(plain_joined.contains("┗━ Elapsed"));
    assert!(!plain_joined.contains('\x1b'));

    // Progress bars for running rows align in the same column on wide terminals.
    let bar_cols: Vec<usize> = plain
        .iter()
        .filter(|line| line.contains("%"))
        .filter_map(|line| {
            line.find('━')
                .map(|i| crate::format::display_width(&line[..i]))
        })
        .collect();
    assert!(!bar_cols.is_empty(), "expected bar rows:\n{plain_joined}");
    assert!(
        bar_cols.windows(2).all(|w| w[0] == w[1]),
        "bars misaligned: {bar_cols:?}\n{plain_joined}"
    );

    let styled = compose_frame_lines_styled(&model, at_ms(2000), LiveMode::Tree, 80, 20, true);
    let styled_joined = styled.join("\n");
    assert!(styled_joined.contains("\x1b[33m")); // bar fill / status accent
    assert!(styled_joined.contains("\x1b[32m")); // completed green
    assert_eq!(crate::strip_ansi(&styled_joined), plain_joined);
}

#[test]
fn event_channel_uses_capacity_64_and_coalesces_progress() {
    let (tx, rx) = event_channel();
    assert_eq!(tx.capacity(), 64);

    assert_eq!(
        tx.send(ProgressEvent::TaskStarted {
            id: TaskId(1),
            parent: None,
            label: "caches".into(),
            progress: None,
            detail: None,
            at: at_ms(0),
        }),
        EnqueueOutcome::Enqueued
    );
    assert_eq!(
        tx.send(ProgressEvent::TaskProgress {
            id: TaskId(1),
            progress: Progress::determinate(1, 10, ProgressUnit::Items),
            detail: None,
            at: at_ms(10),
        }),
        EnqueueOutcome::Enqueued
    );
    assert_eq!(
        tx.send(ProgressEvent::TaskProgress {
            id: TaskId(1),
            progress: Progress::determinate(5, 10, ProgressUnit::Items),
            detail: None,
            at: at_ms(20),
        }),
        EnqueueOutcome::Coalesced
    );
    assert_eq!(
        tx.send(ProgressEvent::TaskFinished {
            id: TaskId(1),
            outcome: TaskOutcome::Done,
            detail: None,
            at: at_ms(30),
        }),
        EnqueueOutcome::Enqueued
    );

    let drained = rx.drain();
    assert_eq!(drained.len(), 3);
    assert!(matches!(
        &drained[1],
        ProgressEvent::TaskProgress { progress, .. } if progress.current == 5
    ));
}

#[test]
fn hidden_rows_collapse_into_summary_and_prefer_animating_rows() {
    // 10 terminal rows => max_lines 9, footer 3 => graph budget 6, so 8 live
    // rows (run + 7 roots) collapse to 5 rows plus one summary row.
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    for index in 1..=6 {
        model.apply(ProgressEvent::TaskStarted {
            id: TaskId(10 + index),
            parent: None,
            label: format!("done-{index}"),
            progress: None,
            detail: None,
            at: at_ms(0),
        });
        model.apply(ProgressEvent::TaskFinished {
            id: TaskId(10 + index),
            outcome: TaskOutcome::Done,
            detail: None,
            at: at_ms(100),
        });
    }
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(99),
        parent: None,
        label: "active".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    let lines = compose_frame_lines_styled(&model, at_ms(1000), LiveMode::Tree, 100, 10, false);
    let joined = lines.join("\n");
    assert!(lines.len() <= 9, "frame too tall:\n{joined}");
    assert!(
        joined.contains("active"),
        "animating row was hidden:\n{joined}"
    );
    assert!(
        joined.contains("… 3 more"),
        "missing hidden summary:\n{joined}"
    );
    assert!(
        !joined.contains("done-4"),
        "oldest completed rows should collapse:\n{joined}"
    );
    assert!(
        !joined.contains("done-5"),
        "oldest completed rows should collapse:\n{joined}"
    );
    assert!(
        !joined.contains("done-6"),
        "oldest completed rows should collapse:\n{joined}"
    );

    // More animating rows than the budget: hidden animating rows are counted
    // separately from hidden completed rows.
    let mut busy = ProgressModel::new(RunId(2), "coffee clean");
    busy.apply(ProgressEvent::RunStarted {
        run_id: RunId(2),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    for index in 0..6 {
        busy.apply(ProgressEvent::TaskStarted {
            id: TaskId(20 + index),
            parent: None,
            label: format!("busy-{index}"),
            progress: None,
            detail: None,
            at: at_ms(0),
        });
    }
    busy.apply(ProgressEvent::TaskStarted {
        id: TaskId(30),
        parent: None,
        label: "done-1".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    busy.apply(ProgressEvent::TaskFinished {
        id: TaskId(30),
        outcome: TaskOutcome::Done,
        detail: None,
        at: at_ms(100),
    });
    let busy_lines = compose_frame_lines_styled(&busy, at_ms(1000), LiveMode::Tree, 100, 10, false);
    let busy_joined = busy_lines.join("\n");
    assert!(busy_lines.len() <= 9, "frame too tall:\n{busy_joined}");
    assert!(
        busy_joined.contains("… 2 active, 1 more"),
        "expected active/more summary:\n{busy_joined}"
    );
    assert!(
        busy_joined.contains("busy-0") && !busy_joined.contains("busy-5"),
        "animating rows should be selected before completed ones:\n{busy_joined}"
    );
}

#[test]
fn min_height_pads_trunk_and_keeps_footer_last() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(102),
        parent: None,
        label: "App caches".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1000),
        parent: Some(TaskId(102)),
        label: "npm cache".into(),
        progress: Some(Progress::determinate(1, 2, ProgressUnit::Items)),
        detail: None,
        at: at_ms(0),
    });

    let natural =
        compose_frame_lines_with_min_height(&model, at_ms(2000), LiveMode::Tree, 100, 24, false, 0);
    let padded = compose_frame_lines_with_min_height(
        &model,
        at_ms(2000),
        LiveMode::Tree,
        100,
        24,
        false,
        10,
    );
    assert_eq!(natural.len(), 6, "3 tree rows + 3 footer rows");
    assert_eq!(padded.len(), 10);
    assert_eq!(&padded[padded.len() - 3..], &natural[natural.len() - 3..]);
    assert!(
        padded[3..7].iter().all(|line| line == "│"),
        "expected trunk padding before footer:\n{}",
        padded.join("\n")
    );
    assert!(padded[0].starts_with("╭─ "));
    assert!(padded[padded.len() - 3].starts_with("┢━ Status"));
    assert!(padded.last().unwrap().starts_with("┗━ Elapsed"));
}

#[test]
fn narrow_terminal_drops_bar_column_and_fits_width() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(102),
        parent: None,
        label: "App caches".into(),
        progress: Some(Progress::determinate(1, 3, ProgressUnit::Items)),
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1000),
        parent: Some(TaskId(102)),
        label: "npm cache".into(),
        progress: Some(Progress::determinate(2, 4, ProgressUnit::Items)),
        detail: None,
        at: at_ms(0),
    });

    let lines = compose_frame_lines_styled(&model, at_ms(1000), LiveMode::Tree, 50, 20, false);
    let joined = lines.join("\n");
    assert!(!joined.contains('╸'), "bar should be dropped:\n{joined}");
    assert!(!joined.contains("━━"), "bar should be dropped:\n{joined}");
    assert!(
        joined.contains("2/4 items (50%)"),
        "status detail missing:\n{joined}"
    );
    assert!(
        lines
            .iter()
            .all(|line| crate::text::display_width(line) <= 50),
        "line exceeded terminal width:\n{joined}"
    );
}

#[test]
fn status_footer_counts_leaves_switches_to_compact_and_shows_failed() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(102),
        parent: None,
        label: "App caches".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1000),
        parent: Some(TaskId(102)),
        label: "done".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1000),
        outcome: TaskOutcome::Done,
        detail: None,
        at: at_ms(100),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1001),
        parent: Some(TaskId(102)),
        label: "failed".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskFinished {
        id: TaskId(1001),
        outcome: TaskOutcome::Failed,
        detail: None,
        at: at_ms(100),
    });
    model.apply(ProgressEvent::TaskQueued {
        id: TaskId(1002),
        parent: Some(TaskId(102)),
        label: "pending".into(),
        progress: None,
        detail: None,
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1003),
        parent: Some(TaskId(102)),
        label: "running".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });

    let wide = compose_frame_lines_styled(&model, at_ms(1000), LiveMode::Tree, 100, 20, false);
    let wide_joined = wide.join("\n");
    for label in [
        "Status",
        "Running",
        "Completed",
        "Waiting",
        "Failed",
        "Total",
    ] {
        assert!(
            wide_joined.contains(label),
            "missing header {label}:\n{wide_joined}"
        );
    }
    let tasks_line = wide
        .iter()
        .find(|line| line.contains("Tasks"))
        .unwrap_or_else(|| panic!("missing Tasks row:\n{wide_joined}"));
    assert!(tasks_line.contains("▸ 1"), "running count:\n{tasks_line}");
    assert!(
        tasks_line.contains("✓ 1"),
        "completed excludes failed:\n{tasks_line}"
    );
    assert!(tasks_line.contains("⏸ 1"), "waiting count:\n{tasks_line}");
    assert!(tasks_line.contains("✗ 1"), "failed count:\n{tasks_line}");
    assert!(tasks_line.contains("Σ 4"), "leaf total:\n{tasks_line}");

    let narrow = compose_frame_lines_styled(&model, at_ms(1000), LiveMode::Tree, 40, 20, false);
    let narrow_joined = narrow.join("\n");
    assert!(
        !narrow_joined.contains("Status"),
        "compact grid omits header:\n{narrow_joined}"
    );
    assert!(
        narrow_joined.contains("Tasks"),
        "compact grid labels the row:\n{narrow_joined}"
    );
    assert!(narrow_joined.contains("▸ 1"));
    assert!(narrow_joined.contains("✓ 1"));
    assert!(narrow_joined.contains("⏸ 1"));
    assert!(narrow_joined.contains("✗ 1"));
    assert!(narrow_joined.contains("Σ 4"));
    assert!(narrow_joined.contains("┗━ Elapsed"));
    assert!(
        narrow
            .iter()
            .all(|line| crate::text::display_width(line) <= 40),
        "narrow footer exceeded width:\n{narrow_joined}"
    );
}

#[test]
fn single_line_fits_width_and_keeps_styled_plain_equivalent() {
    let mut model = ProgressModel::new(RunId(1), "coffee clean");
    model.apply(ProgressEvent::RunStarted {
        run_id: RunId(1),
        title: "coffee clean with a fairly long title".into(),
        at: at_ms(0),
    });
    model.apply(ProgressEvent::TaskStarted {
        id: TaskId(1),
        parent: None,
        label: "caches".into(),
        progress: None,
        detail: None,
        at: at_ms(0),
    });
    for width in [20u16, 28, 39] {
        let plain =
            compose_frame_lines_styled(&model, at_ms(5000), LiveMode::SingleLine, width, 8, false);
        let styled =
            compose_frame_lines_styled(&model, at_ms(5000), LiveMode::SingleLine, width, 8, true);
        assert_eq!(plain.len(), 1);
        assert!(
            crate::text::display_width(&plain[0]) <= usize::from(width),
            "single line exceeded width {width}: {}",
            plain[0]
        );
        assert_eq!(crate::strip_ansi(&styled[0]), plain[0]);
        assert!(
            styled[0].contains("\x1b[34m"),
            "running spinner should be blue"
        );
    }
}
