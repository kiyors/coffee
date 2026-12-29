use super::render::{compose_frame_lines_styled, write_clear_region};
use super::*;

/// RAII live-region driver that writes synchronized frames to a [`LiveTerminal`].
///
/// The cursor is hidden when active and restored on [`LiveDriver::finish`] and
/// on [`Drop`] (including unwinds). Any write error retires live output so the
/// caller's work continues unaffected.
pub struct LiveDriver<T: LiveTerminal> {
    terminal: T,
    mode: LiveMode,
    no_color: bool,
    scheduler: FrameScheduler,
    focus_current: bool,
    cursor_hidden: bool,
    pub(super) rendered_lines: u16,
    retired: bool,
    finished: bool,
}

impl<T: LiveTerminal> LiveDriver<T> {
    /// Initialize a driver from activation inputs.
    ///
    /// When `mode` is not [`LiveMode::Disabled`], hides the cursor immediately
    /// inside a synchronized update. If hiding fails, the driver retires cleanly.
    pub fn new(mut terminal: T, input: ActivationInput) -> Self {
        let mode = decide_mode(input);
        let mut cursor_hidden = false;
        let mut retired = false;

        if mode != LiveMode::Disabled {
            let mut buf = Vec::new();
            let _ = buf.write_all(SYNC_START.as_bytes());
            let _ = buf.queue(Hide);
            let _ = buf.write_all(SYNC_END.as_bytes());
            if terminal.write_all(&buf).is_ok() && terminal.flush().is_ok() {
                cursor_hidden = true;
            } else {
                retired = true;
            }
        }

        Self {
            terminal,
            mode: if retired { LiveMode::Disabled } else { mode },
            no_color: input.no_color,
            scheduler: FrameScheduler::default(),
            focus_current: false,
            cursor_hidden,
            rendered_lines: 0,
            retired,
            finished: false,
        }
    }

    /// Show only the active operation, without queue counts or completed rows.
    pub fn focus_current_task(&mut self) {
        self.focus_current = true;
    }

    /// Current effective mode (`Disabled` after write-failure retirement).
    pub fn mode(&self) -> LiveMode {
        self.mode
    }

    /// Whether live rendering has retired due to a terminal write failure.
    pub fn is_retired(&self) -> bool {
        self.retired
    }

    /// Whether color styling is disabled for this driver.
    pub fn no_color(&self) -> bool {
        self.no_color
    }

    /// Access the underlying terminal (useful for inspection in tests).
    pub fn terminal(&self) -> &T {
        &self.terminal
    }

    /// Render a frame if live mode is active and the scheduler permits it.
    pub fn render(
        &mut self,
        model: &ProgressModel,
        now: SystemTime,
        state_changed: bool,
        progress_dirty: bool,
    ) -> RenderOutcome {
        if self.retired || self.finished || self.mode == LiveMode::Disabled {
            return RenderOutcome::Skipped;
        }

        let (cols, rows) = match self.terminal.size() {
            Ok(dims) => dims,
            Err(err) => {
                self.retire();
                return RenderOutcome::Retired(err);
            }
        };

        if cols < MIN_COLS || rows < MIN_ROWS {
            // Terminal shrunk below minimum: clear any prior live region and skip.
            if self.rendered_lines > 0 {
                if let Err(err) = self.clear_region() {
                    self.retire();
                    return RenderOutcome::Retired(err);
                }
            }
            return RenderOutcome::Skipped;
        }

        let effective_mode = if cols < COMPACT_COLS || rows < COMPACT_ROWS {
            LiveMode::SingleLine
        } else {
            self.mode
        };

        let animating = model.is_animating();
        if !self
            .scheduler
            .should_draw(now, state_changed, progress_dirty || animating)
        {
            return RenderOutcome::Skipped;
        }

        let frame_lines = if self.focus_current {
            super::render::current_task_lines(model, now, cols, !self.no_color)
        } else {
            compose_frame_lines_styled(model, now, effective_mode, cols, rows, !self.no_color)
        };
        if let Err(err) = self.write_frame(&frame_lines) {
            self.retire();
            return RenderOutcome::Retired(err);
        }

        self.scheduler.mark_drawn(now);
        RenderOutcome::Rendered
    }

    /// Clear the live region and restore cursor visibility so a static final
    /// report can be printed cleanly on normal scrollback.
    pub fn finish(&mut self) -> RenderOutcome {
        if self.finished {
            return RenderOutcome::Skipped;
        }
        self.finished = true;

        if self.retired {
            return RenderOutcome::Skipped;
        }
        if self.rendered_lines == 0 && !self.cursor_hidden {
            return RenderOutcome::Skipped;
        }

        let mut buf = Vec::new();
        let _ = buf.write_all(SYNC_START.as_bytes());
        write_clear_region(&mut buf, self.rendered_lines);
        if self.cursor_hidden {
            let _ = buf.queue(Show);
        }
        let _ = buf.write_all(SYNC_END.as_bytes());

        match self
            .terminal
            .write_all(&buf)
            .and_then(|()| self.terminal.flush())
        {
            Ok(()) => {
                self.rendered_lines = 0;
                self.cursor_hidden = false;
                RenderOutcome::Rendered
            }
            Err(err) => {
                self.retire();
                RenderOutcome::Retired(err)
            }
        }
    }

    fn write_frame(&mut self, lines: &[String]) -> io::Result<()> {
        let mut buf = Vec::new();
        buf.write_all(SYNC_START.as_bytes())?;
        write_clear_region(&mut buf, self.rendered_lines);

        for line in lines {
            buf.write_all(line.as_bytes())?;
            buf.write_all(b"\r\n")?;
        }

        buf.write_all(SYNC_END.as_bytes())?;
        self.terminal.write_all(&buf)?;
        self.terminal.flush()?;
        self.rendered_lines = lines.len().min(u16::MAX as usize) as u16;
        Ok(())
    }

    fn clear_region(&mut self) -> io::Result<()> {
        if self.rendered_lines == 0 {
            return Ok(());
        }
        let mut buf = Vec::new();
        buf.write_all(SYNC_START.as_bytes())?;
        write_clear_region(&mut buf, self.rendered_lines);
        buf.write_all(SYNC_END.as_bytes())?;
        self.terminal.write_all(&buf)?;
        self.terminal.flush()?;
        self.rendered_lines = 0;
        Ok(())
    }

    fn retire(&mut self) {
        self.retired = true;
        self.mode = LiveMode::Disabled;
        self.rendered_lines = 0;
        self.cursor_hidden = false;
    }
}

impl<T: LiveTerminal> Drop for LiveDriver<T> {
    fn drop(&mut self) {
        if self.finished || self.retired {
            return;
        }
        if self.rendered_lines == 0 && !self.cursor_hidden {
            return;
        }
        let mut buf = Vec::new();
        let _ = buf.write_all(SYNC_START.as_bytes());
        write_clear_region(&mut buf, self.rendered_lines);
        if self.cursor_hidden {
            let _ = buf.queue(Show);
        }
        let _ = buf.write_all(SYNC_END.as_bytes());
        let _ = self.terminal.write_all(&buf);
        let _ = self.terminal.flush();
        self.rendered_lines = 0;
        self.cursor_hidden = false;
    }
}
