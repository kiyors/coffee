use super::render::compose_frame_lines_styled;
use super::*;
use crate::progress::{ProgressEvent, RunId, TaskId, TaskOutcome};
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

    // Throttled progress update at +50ms is skipped.
    let skipped = driver.render(&model, at_ms(50), false, true);
    assert!(matches!(skipped, RenderOutcome::Skipped));

    // At +100ms, the next frame renders.
    let next = driver.render(&model, at_ms(100), false, true);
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
    assert!(raw.contains("item\\x1b[31m-1"));
    assert!(!raw.contains("\x1b[31m")); // untrusted escape was sanitized
    assert!(!raw.contains("\x1b[?1049h")); // no alternate screen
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

    let focused = super::render::current_task_lines(&model, at_ms(2000), 80, false);
    assert_eq!(focused.len(), 1);
    assert!(focused[0].contains("cargo cache"));
    assert!(focused[0].contains("1/2"));
    assert!(focused[0].contains("━━━"));
    let mut concurrent = model.clone();
    concurrent.apply(ProgressEvent::TaskStarted {
        id: TaskId(102),
        parent: None,
        label: "Scanning a later scope".into(),
        progress: None,
        detail: None,
        at: at_ms(1900),
    });
    assert_eq!(
        focused,
        super::render::current_task_lines(&concurrent, at_ms(2000), 80, false)
    );
    for hidden in ["tmp", "Waiting", "npm cache", "Tasks"] {
        assert!(!focused[0].contains(hidden));
    }
    assert_ne!(
        focused,
        super::render::current_task_lines(&model, at_ms(2100), 80, false)
    );

    let plain = compose_frame_lines_styled(&model, at_ms(2000), LiveMode::Tree, 80, 20, false);
    let plain_joined = plain.join("\n");
    assert!(plain_joined.contains("└─ ") || plain_joined.contains("├─ "));
    assert!(plain_joined.contains("━"));
    assert!(plain_joined.contains("┌ Status"));
    assert!(plain_joined.contains("│ Tasks"));
    assert!(plain_joined.contains("└ Elapsed"));
    assert!(plain_joined.contains("▸ coffee clean"));
    assert!(plain_joined.contains("⏸ tmp"));
    assert!(plain_joined.contains("▸ 1"));
    assert!(plain_joined.contains("✓ 1"));
    assert!(plain_joined.contains("⏸ 3"));
    assert!(plain_joined.contains("Σ 5"));
    assert!(!plain_joined.contains('\x1b'));

    // Progress bars for scope and child rows align on the same display column on wide terminals.
    let bar_cols: Vec<usize> = plain
        .iter()
        .filter(|line| line.contains('%'))
        .filter_map(|line| {
            let idx = line
                .find('━')
                .or_else(|| line.rfind("  ─").map(|i| i + 2))?;
            Some(crate::format::display_width(&line[..idx]))
        })
        .collect();
    assert_eq!(bar_cols.len(), 4, "expected 4 bar rows:\n{plain_joined}");
    assert!(
        bar_cols.windows(2).all(|w| w[0] == w[1]),
        "bars misaligned: {bar_cols:?}\n{plain_joined}"
    );

    let styled = compose_frame_lines_styled(&model, at_ms(2000), LiveMode::Tree, 80, 20, true);
    let styled_joined = styled.join("\n");
    assert!(styled_joined.contains("\x1b[33m")); // running yellow
    assert!(styled_joined.contains("\x1b[32m")); // completed green
    assert!(styled_joined.contains("\x1b[34m")); // waiting blue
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
