//! The live terminal: the daemon's PTY bytes -> vt grid ->
//! styled rich-text runs -> a scrolling line column.
//!
//! The grid is the real thing: `vt::Vt` (libghostty-vt) parses the ANSI
//! stream the daemon replays and streams, and the visible rows become
//! `TermLine`s. The palette is the Tango ansi16 set the real
//! TerminalController renders on #1e1e1e, ported from the verified
//! rune-spike `fidelity.rs`.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app_core::error::{BridgeError, Code};
use protocol::frame::PAINT_SEQ;
use protocol::message::Response;
use protocol::session::SessionId;

use rune::{Color, El, GridRow, LineCap, Link, Shape, Span, TextDecoration, TextStyle};
use vt::{CursorShape, SelectKind, Vt};

use crate::daemon::{self, Output, SubscribeReply};
use crate::theme::Ink;

// ---------------------------------------------------------------------------
// Terminal: ANSI bytes -> vt grid -> styled runs.
// ---------------------------------------------------------------------------

/// One styled run of terminal text.
#[derive(Clone, Debug, PartialEq)]
struct TermRun {
    text: String,
    color: Color,
    weight: f32,
    italic: bool,
    /// The underline's kind and colour: SGR 4 and its curly, double, dotted
    /// and dashed forms (4:3 and friends), and SGR 58's colour.
    underline: Option<(vt::Underline, Color)>,
    /// SGR 9: struck through.
    strike: bool,
}

/// Where one cell's text sits: its first byte in [`TermLine::text`], the
/// column it starts in and how many columns it takes (a wide glyph takes
/// two). A spacer cell has none: the wide glyph before it covers it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Glyph {
    byte: u32,
    col: u16,
    width: u16,
}

/// A span of cells sharing one background colour: the first cell, one past
/// the last, and the colour to paint under the text. Adjacent cells with
/// the same resolved colour merge into one span, so a solid block costs a
/// single shape fill, not a fill per cell.
#[derive(Clone, Debug, PartialEq)]
struct Back {
    start: usize,
    end: usize,
    color: Color,
}

/// The terminal cursor parked on this row: the cell it sits on, how many
/// cells it covers (a wide glyph takes two) and how it is drawn.
#[derive(Clone, Debug, PartialEq)]
struct TermCursor {
    col: usize,
    span: usize,
    shape: CursorShape,
    color: Color,
}

/// One terminal row: styled runs of text, cell backgrounds and the cursor,
/// left to right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermLine {
    runs: Vec<TermRun>,
    backs: Vec<Back>,
    cursor: Option<TermCursor>,
    /// The text runs on into the next row: the terminal wrapped it there.
    wrapped: bool,
    /// Each cell's place in the text and on the grid, left to right.
    glyphs: Vec<Glyph>,
}

impl TermLine {
    /// The row's text, runs joined.
    pub fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }
}

/// A find match painted over a row: the cells `start..end`, and whether it is
/// the match the find bar is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub current: bool,
}

/// What the find bar searches: the text of every row the grid retains, oldest
/// first. A row the terminal wrapped runs on into the next; any other ends in
/// a newline, minus its grid padding.
pub struct Haystack {
    pub text: String,
    /// Each row's grid line (negative in the history) and where its text starts.
    rows: Vec<(i32, usize)>,
}

impl Haystack {
    /// The text the grid lines `first..=last` span.
    pub fn span(&self, first: i32, last: i32) -> Range<usize> {
        let at = |line: i32| self.rows.partition_point(|&(l, _)| l < line);
        let start = self.rows.get(at(first)).map_or(self.text.len(), |r| r.1);
        let end = self.rows.get(at(last + 1)).map_or(self.text.len(), |r| r.1);
        start..end
    }
}

/// The grid the terminal renders at. The daemon's PTY is resized to match
/// it, so the columns line up with what the user sees.
pub const TERM_COLS: usize = 120;
pub const TERM_ROWS: usize = 42;

/// How a selection grows from the cell the press landed on: the dragged
/// cells, the word under it (a double click), or the whole line (a triple).
/// Named as the old engine's selection kinds were; the pane maps clicks to
/// these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionType {
    /// The cells between the press and the pointer.
    Simple,
    /// The word around the press.
    Semantic,
    /// The line under the press.
    Lines,
}

/// The half of a cell the pointer was on when it landed or moved: a Simple
/// selection starts and ends on half-cell bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// A selection gesture in progress: the cell the press landed on, on which
/// half of the cell, and how it grows. The end lives in the engine's own
/// selection.
struct Selection {
    /// The pressed cell as the engine tracks it: a screen row number shifts
    /// once the history is full and drops its oldest rows (every new line of
    /// output then renumbers them all), the tracked cell stays on its text.
    anchor: Option<vt::Tracked>,
    /// The pressed cell's (column, screen row), for an engine that could not
    /// track it.
    pressed: (u16, usize),
    side: Side,
    kind: SelectionType,
}

/// The mode flags the input encoders and gestures read, fetched live from
/// the engine's DEC private modes.
struct Modes {
    /// Any mouse reporting (?1000, ?1002 or ?1003).
    mouse: bool,
    /// Drag-motion reporting (?1002).
    drag: bool,
    /// Every-motion reporting, hover included (?1003).
    motion: bool,
    /// SGR extended coordinates (?1006, or ?1016 which has the same shape).
    sgr: bool,
    /// SGR coordinates in pixels (?1016), which count from 0, at the cell
    /// size in device pixels that programs are told (`Vt::set_cell_pixels`).
    pixels: bool,
    /// UTF-8 extended coordinates (?1005).
    utf8: bool,
    /// The wheel sends arrow keys on the alternate screen (?1007).
    alt_scroll: bool,
    /// Application cursor keys (?1).
    app_cursor: bool,
    /// Bracketed paste (?2004).
    bracketed: bool,
    /// The alternate screen is on.
    alt_screen: bool,
}

impl Modes {
    /// The pointer at the fractional cell `(row, column)` as a mouse report
    /// counts it: the cell from 1, or in the pixel mode its device pixel from
    /// 0 at `cell_px` (width, height) pixels a cell, kept on the grid of
    /// `size` (columns, rows).
    fn position(
        &self,
        (row, column): (f32, f32),
        size: (usize, usize),
        cell_px: (u32, u32),
    ) -> (usize, usize) {
        let (row, column) = (row.max(0.0), column.max(0.0));
        if self.pixels {
            let (cols, rows) = (size.0.max(1), size.1.max(1));
            let (w, h) = (cell_px.0.max(1) as usize, cell_px.1.max(1) as usize);
            let y = ((row * h as f32) as usize).min(rows * h - 1);
            let x = ((column * w as f32) as usize).min(cols * w - 1);
            return (y, x);
        }
        (row as usize + 1, column as usize + 1)
    }
}

/// Output is drawn on a clock of about 60 frames a second, so panes printing
/// out of step share frames and a stream is shown smoothly. A program that
/// wants a whole screen drawn at once says so with a synchronized update, which
/// the engine holds for it.
const FRAME: Duration = Duration::from_millis(16);
/// A program that does not use synchronized updates redraws its UI in several
/// writes (erase, then the new rows); a frame drawn between them shows the UI
/// torn. So a frame also waits for the output to go quiet this long...
const QUIET: Duration = Duration::from_millis(16);
/// ...but never longer than this after the first output not yet drawn, so a
/// stream that never stops is still shown: an agent printing its answer
/// never goes quiet, and at 100 ms it was shown ten times a second.
/// A program that ended a synchronized update said its screen is whole, and
/// waits for neither.
const MAX_HOLD: Duration = Duration::from_millis(50);
/// The most one `feed` parses of live output before it yields to input and
/// painting; the rest waits for the next turn.
const OUTPUT_TURN: Duration = Duration::from_millis(6);
/// The turn that takes a fresh attachment's first paint or replay, kept
/// together so it is drawn whole.
const FIRST_TURN: Duration = Duration::from_millis(250);
/// How long after a keystroke the echo is drawn at once, not held back for
/// the output to settle.
const TYPING: Duration = Duration::from_millis(200);
/// Parsed output is acknowledged once this much is unacknowledged: a quarter
/// of the daemon's 256 KiB flow window, so its reader never waits on the
/// round trip.
const ACK_EVERY: u64 = 64 * 1024;
/// A smaller remainder is acknowledged once the output stayed quiet this long.
const ACK_IDLE: Duration = Duration::from_millis(30);

/// The live terminal of the attached session: the grid, the ANSI parser and
/// the daemon's output stream.
pub struct Terminal {
    /// The session this terminal is attached to.
    pub session: SessionId,
    /// The daemon's output stream for this session.
    chunks: Receiver<Output>,
    /// The daemon's answer to `terminal.subscribe`. It is taken once: the
    /// reply channel closes behind the answer, and a closed channel is no
    /// reason to drop the attachment.
    ready: Option<Receiver<Result<Response, BridgeError>>>,
    /// The stream offset the parser consumed through — the flow-control
    /// watermark the daemon is acked against. A resubscribe replays the
    /// retained buffer, so chunks at or before this offset are dropped and
    /// later ones are trimmed to their unparsed tail. It only advances over
    /// bytes the parser actually consumed, so an acknowledgement never
    /// claims output that was not processed.
    pub next_seq: u64,
    /// The last byte acknowledged to the daemon.
    acked_seq: u64,
    /// The terminal emulator: PTY bytes in, frames, replies and the
    /// program's clipboard writes out.
    vt: Vt,
    /// The stream started with a first paint, so no query the program
    /// already got an answer to is replayed: only then are queries answered.
    /// A raw replay of an old daemon carries them, and answering those again
    /// would type the answers into the program.
    paint_seen: bool,
    /// The selection gesture in progress, if any. The engine keeps the
    /// selected cells; this remembers how it started so `select_clear`
    /// knows whether a gesture happened and the half-cell rule can be
    /// applied on every move.
    selection: Option<Selection>,
    /// The rendered rows of the visible grid.
    lines: Vec<TermLine>,
    /// New output arrived since the last render.
    dirty: bool,
    /// The grid was drawn at least once: only a burst of NEW output waits
    /// for the output to settle, the first draw does not.
    rendered: bool,
    /// When the last chunk arrived.
    last: Instant,
    /// When output first made the grid dirty and not yet drawn, which then
    /// waits for a quiet frame. `None` while the grid is clean or dirty for
    /// another reason (a resize, a scroll, a selection, a new theme), which is
    /// drawn at once.
    paced: Option<Instant>,
    /// When the rows were last built: a frame is `FRAME` after it.
    last_draw: Instant,
    /// What those rows were built from, so unchanged rows are moved, not rebuilt.
    drawn: Drawn,
    /// The last turn ran out of time with output possibly still waiting.
    more: bool,
    /// When the user last typed into this terminal.
    typed: Option<Instant>,
    /// Wheel points not yet worth a whole line: a trackpad sends many
    /// small deltas.
    scroll_rem: f32,
    /// Counts the changes to the grid's text — new output, a resize — so the
    /// find bar knows its matches are stale. Scrolling does not count.
    rev: u64,
}

impl Terminal {
    /// Attach to `session`: the grid starts empty and the daemon's stream
    /// feeds it. `ready` carries the daemon's answer to the subscribe.
    pub fn new(
        session: SessionId,
        chunks: Receiver<Output>,
        ready: Receiver<Result<Response, BridgeError>>,
    ) -> Terminal {
        Terminal {
            session,
            chunks,
            ready: Some(ready),
            next_seq: 0,
            acked_seq: 0,
            vt: Vt::new(
                TERM_COLS as u16,
                TERM_ROWS as u16,
                vt::Limits {
                    lines: protocol::SCROLLBACK_LINES,
                    bytes: protocol::SCROLLBACK_MAX_BYTES,
                },
            ),
            paint_seen: false,
            selection: None,
            lines: Vec::new(),
            dirty: true,
            rendered: false,
            last: Instant::now(),
            paced: None,
            last_draw: Instant::now(),
            drawn: Drawn::default(),
            more: false,
            typed: None,
            scroll_rem: 0.0,
            rev: 0,
        }
    }

    /// [`Terminal::wheel_at`] over the middle of cell `(row, column)`.
    #[cfg(test)]
    pub fn wheel(
        &mut self,
        dy: f32,
        line_h: f32,
        cell: (usize, usize),
        shift: bool,
        mods: u8,
    ) -> Option<Vec<u8>> {
        self.wheel_at(dy, line_h, centre(cell), shift, mods)
    }

    /// A wheel turn with the pointer at the fractional cell `at` (row,
    /// column), in wheel points (positive reveals older lines), `line_h`
    /// points to a line: what the program asked for decides where it goes. Without Shift, a program that requested
    /// mouse reporting gets wheel reports, and one on the alternate screen
    /// with alternate scroll gets Up/Down keys; the bytes are returned for
    /// the PTY. Otherwise (and always with Shift) the history scrolls, drawn at
    /// once, and nothing is returned; new output leaves the view where it is
    /// while it is scrolled up. `mods` is the report's modifier
    /// bits: 8 for Alt, 16 for Ctrl.
    pub fn wheel_at(
        &mut self,
        dy: f32,
        line_h: f32,
        at: (f32, f32),
        shift: bool,
        mods: u8,
    ) -> Option<Vec<u8>> {
        let lines = self.take_lines(dy, line_h);
        if lines == 0 {
            return None;
        }
        let modes = self.modes();
        let count = lines.unsigned_abs().min(MAX_WHEEL_LINES) as usize;
        // Positive lines reveal older rows: the wheel turned up.
        let up = lines > 0;
        if !shift && modes.mouse {
            let at = modes.position(at, self.size(), self.vt.cell_pixels());
            let report = wheel_report(&modes, up, at, mods)?;
            return Some(report.repeat(count));
        }
        if !shift && modes.alt_screen && modes.alt_scroll {
            let key: &[u8] = match (up, modes.app_cursor) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            return Some(key.repeat(count));
        }
        self.scroll_history(lines);
        None
    }

    /// The modes the program set, read live from the engine.
    fn modes(&self) -> Modes {
        Modes {
            mouse: self.vt.mouse_tracking(),
            drag: self.vt.mode(1002),
            motion: self.vt.mode(1003),
            sgr: self.vt.mode(1006) || self.vt.mode(1016),
            pixels: self.vt.mode(1016),
            utf8: self.vt.mode(1005),
            alt_scroll: self.vt.mode(1007),
            app_cursor: self.vt.mode(1),
            bracketed: self.vt.mode(2004),
            alt_screen: self.vt.alt_screen(),
        }
    }

    /// Whether the program asked for mouse press and drag reports
    /// (?1000–?1003). While it has, the pane forwards pointer gestures and
    /// rune's local text selection stands down — the `on_drag` target
    /// suppresses it, which is what a real terminal does too.
    pub fn wants_mouse(&self) -> bool {
        self.vt.mouse_tracking()
    }

    /// Whether the program is on the alternate screen: the terminal keeps no
    /// history there, the program scrolls its own view.
    pub fn alt_screen(&self) -> bool {
        self.vt.alt_screen()
    }

    /// Whether it asked for every-motion reports including hover (?1003).
    pub fn wants_hover(&self) -> bool {
        self.vt.mode(1003)
    }

    /// [`Terminal::mouse_at`] over the middle of cell `(row, column)`.
    #[cfg(test)]
    pub fn mouse(&self, kind: MouseKind, cell: (usize, usize), mods: u8) -> Option<Vec<u8>> {
        self.mouse_at(kind, centre(cell), mods)
    }

    /// The report bytes for `kind` with the pointer at the fractional cell
    /// `at` (row, column), or `None` when the program didn't ask for that
    /// kind of event. `mods` is the xterm modifier bits: 4 Shift, 8 Alt, 16
    /// Ctrl.
    pub fn mouse_at(&self, kind: MouseKind, at: (f32, f32), mods: u8) -> Option<Vec<u8>> {
        let modes = self.modes();
        let (cb, release) = match kind {
            MouseKind::Press(b) if modes.mouse => (b + mods, false),
            MouseKind::Release(b) if modes.mouse => (b + mods, true),
            MouseKind::Motion(b) if modes.drag || modes.motion => (32 + b + mods, false),
            MouseKind::Hover if modes.motion => (35 + mods, false),
            _ => return None,
        };
        let (row, column) = modes.position(at, self.size(), self.vt.cell_pixels());
        if modes.sgr {
            // SGR marks a release with `m` and the button's own code.
            let last = if release { 'm' } else { 'M' };
            return Some(format!("\x1b[<{cb};{column};{row}{last}").into_bytes());
        }
        // The legacy encoding has no release marker: button code 3.
        let code = if release { 3 + mods } else { cb };
        let mut report = vec![0x1b, b'[', b'M', 32 + code];
        for position in [column, row] {
            let value = 32 + position;
            if modes.utf8 && value >= 128 {
                let mut utf8 = [0; 4];
                report.extend(
                    char::from_u32(value as u32)?
                        .encode_utf8(&mut utf8)
                        .as_bytes(),
                );
            } else {
                report.push(u8::try_from(value).ok()?);
            }
        }
        Some(report)
    }

    /// Whole lines the wheel points add up to; a part of a line waits.
    fn take_lines(&mut self, dy: f32, line_h: f32) -> i32 {
        self.scroll_rem += dy / line_h.max(1.0);
        let lines = self.scroll_rem.trunc();
        self.scroll_rem -= lines;
        lines as i32
    }

    fn scroll_history(&mut self, lines: i32) {
        let before = self.vt.viewport_top();
        self.vt.scroll_viewport(lines as isize);
        self.follow_scroll(before);
        self.dirty = true;
        self.paced = None;
    }

    /// The user moved the view: the rows on screen move with it, so a
    /// selection dragged past the pane's edge reaches the rows the scroll
    /// brings in, before their frame is drawn.
    fn follow_scroll(&mut self, before: usize) {
        let Some(tracked) = self.drawn.top.as_ref() else {
            return;
        };
        if let Some((_, top)) = self.vt.tracked_at(tracked) {
            let after = self.vt.viewport_top();
            self.vt
                .retrack(tracked, (0, (top + after).saturating_sub(before)));
        }
    }

    /// Whether the program asked for pastes wrapped in ESC[200~ … ESC[201~.
    pub fn bracketed_paste(&self) -> bool {
        self.modes().bracketed
    }

    /// Back to the live screen — where typing lands.
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_rem = 0.0;
        if self.vt.display_offset() != 0 {
            let before = self.vt.viewport_top();
            self.vt.scroll_to_bottom();
            self.follow_scroll(before);
            self.dirty = true;
            self.paced = None;
        }
    }

    // -- Selection -----------------------------------------------------------
    // The terminal owns the selection, in the engine's screen rows, so it
    // reaches into the history and follows output that scrolls, and the
    // highlight and the copy come from the grid rather than from the rows
    // on screen.

    /// Start a selection at the visible `row` and `col`, on the cell's left or right half.
    /// A double click selects a word and a triple click a line.
    pub fn select_start(&mut self, kind: SelectionType, row: usize, col: usize, side: Side) {
        let pressed = (self.clamp_col(col), self.clamp_row(row));
        self.selection = Some(Selection {
            anchor: self.vt.track(pressed),
            pressed,
            side,
            kind,
        });
        self.select_apply(row, col, side);
        self.repaint();
    }

    /// Extend the selection to the visible `row` and `col`.
    pub fn select_update(&mut self, row: usize, col: usize, side: Side) {
        if self.selection.is_some() {
            self.select_apply(row, col, side);
            self.repaint();
        }
    }

    /// A visible `row` as the engine's screen row: the scrollback comes
    /// first, so the viewport starts at `viewport_top`. A row is counted
    /// from the top of the rows on screen, not from the live grid's: output
    /// held back by the frame pacing or a synchronized update may already
    /// have scrolled the grid, and the press is on the text the user sees.
    fn clamp_row(&self, row: usize) -> usize {
        self.shown_top() + row.min(self.vt.rows as usize - 1)
    }

    /// The screen row the rows on screen start at: where the last drawn
    /// frame's top row is now, or the live viewport's before the first frame.
    /// The row is tracked, not remembered by number: once the history is full,
    /// every new line of output drops its oldest row and renumbers the rest,
    /// so a number taken when the frame was drawn points rows further down by
    /// the time the press lands.
    fn shown_top(&self) -> usize {
        let rows = self.vt.rows as usize;
        let top = self.drawn.top.as_ref().and_then(|t| self.vt.tracked_at(t));
        match top {
            // A frame that no longer fits the grid (the history was cleared
            // since, or its top row was dropped) points nowhere: the live
            // viewport is the best guess.
            Some((_, top)) if top + rows <= self.vt.screen_rows() => top,
            _ => self.vt.viewport_top(),
        }
    }

    /// The pressed cell of the selection in progress, where its text is now.
    fn anchor_at(sel: &Selection, vt: &Vt) -> (u16, usize) {
        match &sel.anchor {
            // The pressed row left the history: the selection reaches its top.
            Some(tracked) => vt.tracked_at(tracked).unwrap_or((0, 0)),
            None => sel.pressed,
        }
    }

    fn clamp_col(&self, col: usize) -> u16 {
        col.min(self.vt.cols as usize - 1) as u16
    }

    /// Set the engine's selection from the stored gesture to the visible
    /// `row` and `col`.
    fn select_apply(&mut self, row: usize, col: usize, side: Side) {
        let Some(sel) = &self.selection else {
            return;
        };
        let (anchor, a_side, kind) = (Self::anchor_at(sel, &self.vt), sel.side, sel.kind);
        let to = (self.clamp_col(col), self.clamp_row(row));
        match kind {
            SelectionType::Semantic => self.vt.select(SelectKind::Word, anchor, to),
            SelectionType::Lines => self.vt.select(SelectKind::Line, anchor, to),
            SelectionType::Simple => {
                // The half-cell rule, the old engine's own: order the two
                // ends, then a start on a cell's right half begins at the
                // next cell and an end on a cell's left half stops at the
                // previous one. Identical points and sides, or the right
                // half of a cell to the left half of the next, select
                // nothing.
                let cols = self.vt.cols as usize;
                // Grid order is row first: an end is "before" the other
                // when it sits on an earlier row, or earlier on the row.
                let before = |a: (u16, usize), b: (u16, usize)| (a.1, a.0) <= (b.1, b.0);
                let (mut first, f_side, mut last, l_side) = if before(anchor, to) {
                    (anchor, a_side, to, side)
                } else {
                    (to, side, anchor, a_side)
                };
                let empty = (first == last && f_side == l_side)
                    || (f_side == Side::Right
                        && l_side == Side::Left
                        && first.1 == last.1
                        && first.0 + 1 == last.0);
                if empty {
                    self.vt.clear_selection();
                    return;
                }
                if l_side == Side::Left && first != last {
                    last = if last.0 == 0 {
                        (cols as u16 - 1, last.1.saturating_sub(1))
                    } else {
                        (last.0 - 1, last.1)
                    };
                }
                if f_side == Side::Right && first != last {
                    first = if first.0 as usize == cols - 1 {
                        (0, first.1 + 1)
                    } else {
                        (first.0 + 1, first.1)
                    };
                }
                // The adjustments can cross the ends (the right half of a
                // row's last cell to the left half of the next row's first):
                // that selects nothing.
                if !before(first, last) {
                    self.vt.clear_selection();
                    return;
                }
                self.vt.select(SelectKind::Cells, first, last);
            }
        }
    }

    /// Drop the selection; `true` when there was one.
    pub fn select_clear(&mut self) -> bool {
        let had = self.selection.take().is_some();
        if had {
            self.vt.clear_selection();
            self.repaint();
        }
        had
    }

    /// The selected text, or `None` when nothing (or an empty range) is selected.
    pub fn selection_text(&self) -> Option<String> {
        self.vt.selection_text()
    }

    /// Scroll the view `lines` into the history (negative: back toward the live screen),
    /// for a selection dragged past the pane's edge.
    pub fn scroll_by(&mut self, lines: i32) {
        self.scroll_history(lines);
    }

    fn repaint(&mut self) {
        self.dirty = true;
        self.paced = None;
    }

    /// The daemon's answer to `terminal.subscribe`: `Err` means the attach
    /// failed, `None` means the answer is still on its way.
    pub fn subscribe_reply(&mut self) -> Option<Result<SubscribeReply, BridgeError>> {
        let ready = self.ready.take()?;
        let reply = match ready.try_recv() {
            Ok(Ok(response)) => Some(match daemon::result_of(&response) {
                Ok(value) => serde_json::from_value::<SubscribeReply>(value.clone()).map_err(|error| {
                    BridgeError::new(
                        Code::Daemon(protocol::message::ErrorCode::Malformed),
                        format!("the daemon's subscribe reply did not fit the expected shape: {error}"),
                    )
                }),
                Err(error) => Err(error),
            }),
            Ok(Err(error)) => Some(Err(error)),
            Err(TryRecvError::Empty) => {
                // The answer is still on its way: keep the channel.
                self.ready = Some(ready);
                None
            }
            // The channel closed: the answer was already read (the reply
            // channel closes behind its answer) or the daemon is gone.
            Err(TryRecvError::Disconnected) => None,
        };
        // The reply's `next_seq` is where the live stream starts, not a
        // watermark: the replayed bytes still have to arrive and be
        // parsed before they can be acknowledged. What can be checked is
        // the pair's consistency — the replay cannot start past the live
        // stream's next byte.
        if let Some(Ok(subscribe)) = &reply
            && subscribe.replay_from > subscribe.next_seq
        {
            return Some(Err(BridgeError::new(
                Code::Daemon(protocol::message::ErrorCode::Malformed),
                format!(
                    "the daemon's subscribe reply is inconsistent: replay_from {} is past next_seq {}",
                    subscribe.replay_from, subscribe.next_seq
                ),
            )));
        }
        reply
    }
    /// Feed the bytes the daemon sent, for at most one turn: a flood is
    /// parsed over several frames, so input and painting are never starved
    /// (`more` says some may be left). Returns whether the grid changed.
    pub fn feed(&mut self) -> bool {
        let mut changed = false;
        let deadline = Instant::now()
            + if self.paint_seen {
                OUTPUT_TURN
            } else {
                FIRST_TURN
            };
        self.more = false;
        let mut taken = 0;
        loop {
            // A turn always takes one chunk, so it makes progress.
            if taken > 0 && Instant::now() >= deadline {
                self.more = true;
                break;
            }
            let Ok(chunk) = self.chunks.try_recv() else {
                break;
            };
            taken += 1;
            if chunk.seq == PAINT_SEQ {
                // The daemon's first paint rebuilds the screen and is not
                // part of the stream: `next_seq` stays where it was, and the
                // first live chunk, ahead of it, is parsed whole.
                self.vt.write(&chunk.data);
                self.vt.take_replies();
                self.vt.take_clipboard();
                self.paint_seen = true;
                self.last = Instant::now();
                changed = true;
                continue;
            }
            let end = chunk.seq + chunk.data.len() as u64;
            if end <= self.next_seq {
                // A resubscribe replays bytes the parser already has.
                continue;
            }
            // The replay can overlap the parsed tail: feed only the part
            // that was not seen yet. A chunk ahead of `next_seq` is a
            // gap the daemon already dropped — parse it whole.
            let skip = self.next_seq.saturating_sub(chunk.seq) as usize;
            let data = &chunk.data[skip.min(chunk.data.len())..];
            if data.is_empty() {
                continue;
            }
            self.vt.write(data);
            if !self.paint_seen {
                self.vt.take_replies();
                self.vt.take_clipboard();
            }
            self.next_seq = end;
            self.last = Instant::now();
            changed = true;
        }
        if changed {
            self.rev += 1;
            // Output that changes nothing on screen (a title, a cursor parked
            // where it was) is not a frame.
            if self.vt.shows_change() {
                self.dirty = true;
                self.paced.get_or_insert_with(Instant::now);
            }
        }
        changed
    }

    /// The last `feed` stopped on its time budget: more output may be
    /// waiting, and the next turn should come soon.
    pub fn more(&self) -> bool {
        self.more
    }

    /// The user typed into this terminal: its echo is drawn at once.
    pub fn typed(&mut self) {
        self.typed = Some(Instant::now());
        // Typing replaces what was selected, as in any terminal.
        self.select_clear();
    }

    /// The answers to the program's queries since the last call, to write to
    /// the PTY. Empty on a stream that did not start with a paint.
    pub fn take_replies(&mut self) -> Vec<u8> {
        self.vt.take_replies()
    }

    /// The text the program copied (OSC 52) since the last call, for the
    /// clipboard. Like replies, never from a stream that did not start
    /// with a paint: a replay's old copies stay off the clipboard.
    pub fn take_copy(&mut self) -> Option<String> {
        self.vt.take_clipboard()
    }

    /// How long the repaint waits: a program in a synchronized update is
    /// drawn once it ends (or after `vt::MAX_HOLD`); other output waits for the
    /// next frame of the clock and for the output to go quiet (`QUIET`), at
    /// most `MAX_HOLD` after the first output not yet drawn. A keystroke's
    /// echo, a resize, a scroll, a selection and the first draw are not held.
    /// `None` means "repaint now".
    pub fn hold(&self) -> Option<Duration> {
        if !self.dirty || !self.rendered {
            return None;
        }
        if let Some(deadline) = self.vt.render_hold_deadline() {
            let wait = deadline.saturating_duration_since(Instant::now());
            return (!wait.is_zero()).then_some(wait);
        }
        let first = self.paced?;
        if self.typed.is_some_and(|at| at.elapsed() < TYPING) {
            return None;
        }
        // The frame is due once the clock ticks and the output has settled, or
        // has been held as long as it may be. A program that finished a
        // synchronized update since the last frame marked its screen whole
        // itself: nothing is left to settle.
        let settled = if self.vt.sync_ended() {
            self.last
        } else {
            (self.last + QUIET).min(first + MAX_HOLD)
        };
        let due = settled.max(self.last_draw + FRAME);
        let wait = due.saturating_duration_since(Instant::now());
        (!wait.is_zero()).then_some(wait)
    }

    /// The rendered rows of the visible grid, rebuilt when a frame is due;
    /// rows the engine did not change are kept as they were.
    pub fn lines(&mut self, ink: &Ink) -> &[TermLine] {
        if self.dirty && self.hold().is_none() {
            let old = std::mem::take(&mut self.lines);
            self.lines = render_lines(&mut self.vt, ink, &mut self.drawn, old);
            self.dirty = false;
            self.rendered = true;
            self.paced = None;
            self.last_draw = Instant::now();
        }
        &self.lines
    }

    /// Take a fresh subscription after the connection was replaced: the
    /// grid stays, the output stream is new.
    pub fn resubscribe(
        &mut self,
        chunks: Receiver<Output>,
        ready: Receiver<Result<Response, BridgeError>>,
    ) {
        self.chunks = chunks;
        self.ready = Some(ready);
    }

    /// Resize the grid: the PTY follows the pane, so what the session
    /// draws is exactly what the pane shows.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.vt.resize(
            cols.min(u16::MAX as usize) as u16,
            rows.min(u16::MAX as usize) as u16,
        );
        // The reflow renumbers the rows: the drawn ones point nowhere now.
        self.drawn.top = None;
        self.dirty = true;
        self.rev += 1;
        // A resized grid is drawn at once: no burst is settling.
        self.paced = None;
    }
    /// A cell's size in device pixels, which programs are told and divide
    /// pixel mouse reports by. The grid is drawn again at once.
    pub fn set_cell_pixels(&mut self, width: u32, height: u32) {
        if self.vt.set_cell_pixels(width, height) {
            self.drawn.top = None;
            self.dirty = true;
            self.paced = None;
        }
    }

    /// How many times the grid's text changed; see the `rev` field.
    pub fn revision(&self) -> u64 {
        self.rev
    }
    /// How far the view is scrolled into the history, in rows.
    pub fn display_offset(&self) -> usize {
        self.vt.display_offset()
    }
    /// The text of everything the grid retains, for the find bar.
    pub fn haystack(&self) -> Haystack {
        // Grid lines count the screen rows from 0 and the retained history
        // negative, so `screen row - history` is the grid line.
        let history = self.vt.history_size() as i64;
        let mut text = String::new();
        let mut rows = Vec::new();
        for y in 0..self.vt.screen_rows() {
            let Some(row) = self.vt.text_row(y) else {
                continue;
            };
            rows.push(((y as i64 - history) as i32, text.len()));
            let start = text.len();
            for cell in &row.cells {
                text.push_str(&cell.text);
            }
            if !row.wraps {
                let padded = text[start..].trim_end_matches(' ').len();
                text.truncate(start + padded);
                text.push('\n');
            }
        }
        Haystack { text, rows }
    }
    /// The cells a match of `hay` covers, one `(grid line, first cell, one past
    /// the last)` per row it touches — two for a match across a wrapped row.
    pub fn match_cells(&self, hay: &Haystack, range: Range<usize>) -> Vec<(i32, usize, usize)> {
        let history = self.vt.history_size() as i64;
        let total = self.vt.screen_rows() as i64;
        let first = hay
            .rows
            .partition_point(|&(_, start)| start <= range.start)
            .saturating_sub(1);
        let mut out = Vec::new();
        for (i, &(line, start)) in hay.rows.iter().enumerate().skip(first) {
            if start >= range.end {
                break;
            }
            // A haystack of an older grid may name rows that are gone.
            let y = line as i64 + history;
            let Some(row) = (0..total)
                .contains(&y)
                .then(|| self.vt.text_row(y as usize))
                .flatten()
            else {
                continue;
            };
            let end = hay.rows.get(i + 1).map_or(hay.text.len(), |r| r.1);
            let (from, to) = (range.start.max(start) - start, range.end.min(end) - start);
            let (mut at, mut cells) = (0, None::<(usize, usize)>);
            for cell in &row.cells {
                if at < to && at + cell.text.len() > from {
                    let wide = usize::from(cell.wide);
                    let col = cell.col as usize;
                    let first = cells.map_or(col, |c| c.0);
                    cells = Some((first, col + 1 + wide));
                }
                at += cell.text.len();
                if at >= to {
                    break;
                }
            }
            if let Some((a, b)) = cells {
                out.push((line, a, b));
            }
        }
        out
    }
    /// Scroll so grid `line` is on screen, centred when it was not; a line
    /// already showing leaves the view where it is.
    pub fn reveal(&mut self, line: i32) {
        let (rows, offset) = (self.vt.rows as i32, self.vt.display_offset() as i32);
        if (-offset..rows - offset).contains(&line) {
            return;
        }
        self.vt.scroll_viewport((rows / 2 - line - offset) as isize);
        self.dirty = true;
        self.paced = None;
    }

    /// The grid size the terminal renders at.
    pub fn size(&self) -> (usize, usize) {
        (self.vt.cols as usize, self.vt.rows as usize)
    }

    /// The cursor's cell on the visible screen, (row, column) — where the
    /// input method's candidate window and the preedit go.
    /// It is the cursor of the rows on screen: the live one can already be
    /// elsewhere (output held back by the frame pacing, or a program halfway
    /// through redrawing its screen), and the marked text would jump there.
    pub fn cursor_cell(&self) -> Option<(usize, usize)> {
        let cell = if self.rendered && self.drawn.top.is_some() {
            self.drawn.cursor_cell
        } else {
            self.vt.cursor_cell()
        };
        let (cols, rows) = self.size();
        cell.map(|(col, row)| (row as usize, col as usize))
            .filter(|&(row, col)| row < rows && col < cols)
    }

    /// The palette changed while the grid did not: the cached rows repaint
    /// in the new colours on the next `lines` call. The parser, the stream
    /// offsets and the PTY size are untouched — no resize is faked.
    pub fn refresh_theme(&mut self) {
        self.dirty = true;
        // A colour swap is not output still settling: draw now instead of
        // outwaiting the burst hold.
        self.paced = None;
    }

    /// The bytes the daemon sent that were not acknowledged yet. A
    /// flow-controlled stream waits for this.
    pub fn unacked(&self) -> u64 {
        self.next_seq.saturating_sub(self.acked_seq)
    }

    /// When the parsed output is due to be acknowledged: `Some(ZERO)` now,
    /// `Some(wait)` once the output stayed quiet that much longer, `None`
    /// with nothing to acknowledge. A flood is acknowledged every
    /// `ACK_EVERY` bytes instead of on every turn.
    pub fn ack_wait(&self) -> Option<Duration> {
        match self.unacked() {
            0 => None,
            unacked if unacked >= ACK_EVERY => Some(Duration::ZERO),
            _ => Some(ACK_IDLE.saturating_sub(self.last.elapsed())),
        }
    }

    /// Remember the bytes that were acknowledged.
    pub fn acknowledge(&mut self, upto_seq: u64) {
        self.acked_seq = upto_seq;
    }
}

/// ANSI colour `i` in `theme`'s terminal palette (`Theme::ansi16`). Dark+
/// keeps the Tango set xterm.js ships, which the desktop renders on #1e1e1e.
fn ansi16(theme: crate::theme::Theme, i: u8) -> Color {
    let v = theme.ansi16()[(i & 15) as usize];
    Color {
        r: rune::color::srgb_decode(((v >> 16) & 0xff) as f32 / 255.0),
        g: rune::color::srgb_decode(((v >> 8) & 0xff) as f32 / 255.0),
        b: rune::color::srgb_decode((v & 0xff) as f32 / 255.0),
        a: 1.0,
    }
}

/// An engine colour as a rune colour.
fn rgb_color(rgb: vt::Rgb) -> Color {
    Color {
        r: rune::color::srgb_decode(rgb.0 as f32 / 255.0),
        g: rune::color::srgb_decode(rgb.1 as f32 / 255.0),
        b: rune::color::srgb_decode(rgb.2 as f32 / 255.0),
        a: 1.0,
    }
}

/// A rune colour (linear sRGB) as the engine's sRGB triple.
fn ink_rgb(c: Color) -> vt::Rgb {
    let v = |x: f32| (rune::color::srgb_encode(x) * 255.0).round() as u8;
    vt::Rgb(v(c.r), v(c.g), v(c.b))
}

/// The engine's theme for an ink: the theme's ansi16 set `ansi16` draws
/// with, the pane's default text and background, the cursor in the text
/// colour, and the wash the renderer paints under selected cells.
fn vt_theme(ink: &Ink) -> vt::Theme {
    vt::Theme {
        fg: ink_rgb(ink.text),
        bg: ink_rgb(ink.bg),
        cursor: ink_rgb(ink.text),
        selection_bg: ink_rgb(ink.bg.mix(ink.accent, 0.35)),
        palette16: std::array::from_fn(|i| ink_rgb(ansi16(ink.theme, i as u8))),
    }
}

/// What the cached `TermLine`s were built from. A row whose cells the engine
/// did not change, with the same wrap flag, theme and cursor, is moved into
/// the next frame's lines as it is instead of being built again.
#[derive(Default)]
struct Drawn {
    theme: Option<vt::Theme>,
    rows: Vec<Arc<Vec<vt::Cell>>>,
    wraps: Vec<bool>,
    cursor: Option<(u16, u16, vt::CursorShape, vt::Rgb)>,
    /// The cursor's cell in those rows (column, row), shown or hidden: where
    /// the input method draws its marked text.
    cursor_cell: Option<(u16, u16)>,
    /// The first of those rows, tracked as the engine moves its rows: what a
    /// pointer on a row points to.
    top: Option<vt::Tracked>,
}

/// Turn the terminal's visible grid rows into `TermLine`s, reusing the rows of
/// `old` that `drawn` says are unchanged.
fn render_lines(
    vt: &mut Vt,
    ink: &Ink,
    drawn: &mut Drawn,
    mut old: Vec<TermLine>,
) -> Vec<TermLine> {
    // The frame's cells carry resolved colours: the palette, inverse video
    // and the selection highlight are already folded in.
    let theme = vt_theme(ink);
    let theme_changed = drawn.theme != Some(theme);
    vt.set_theme(theme);
    let frame = vt.frame();
    let cursor = frame.cursor.map(|c| (c.x, c.y, c.shape, c.color));
    let cursor_moved = drawn.cursor != cursor;
    let reusable = !frame.all
        && !theme_changed
        && old.len() == frame.rows.len()
        && drawn.rows.len() == frame.rows.len();
    let on_row = |c: Option<(u16, u16, vt::CursorShape, vt::Rgb)>, row: usize| {
        c.is_some_and(|c| c.1 as usize == row)
    };
    let lines = frame
        .rows
        .iter()
        .enumerate()
        .map(|(row, cells)| {
            let wrapped = frame.wraps.get(row).copied().unwrap_or(false);
            let unchanged = reusable
                && Arc::ptr_eq(&drawn.rows[row], cells)
                && drawn.wraps.get(row) == Some(&wrapped)
                && !(cursor_moved && (on_row(drawn.cursor, row) || on_row(cursor, row)));
            if unchanged {
                std::mem::take(&mut old[row])
            } else {
                render_row(cells, row, frame.cursor.as_ref(), wrapped, ink)
            }
        })
        .collect();
    let top = match drawn.top.take() {
        Some(tracked) if vt.retrack(&tracked, (0, frame.top)) => Some(tracked),
        _ => vt.track((0, frame.top)),
    };
    *drawn = Drawn {
        theme: Some(theme),
        rows: frame.rows.clone(),
        wraps: frame.wraps.clone(),
        cursor,
        cursor_cell: frame.cursor_cell,
        top,
    };
    lines
}

/// One row's line.
fn render_row(
    cells: &[vt::Cell],
    row: usize,
    frame_cursor: Option<&vt::Cursor>,
    wrapped: bool,
    ink: &Ink,
) -> TermLine {
    // The theme's cursor colour marks the default: a program that set its
    // own (OSC 12) reports another colour, and that one wins over the ink.
    let theme_cursor = ink_rgb(ink.text);
    // The engine's cursor folds in the show/hide mode and the wide-glyph
    // adjustment: `None` means nothing to paint — no fake trailing block.
    // A block cursor is drawn by swapping the cell's colours in the row
    // walk below; the other shapes become a `TermCursor` on their row.
    let mut runs: Vec<TermRun> = Vec::new();
    let mut backs: Vec<Back> = Vec::new();
    let mut cur = String::new();
    let mut cur_style: Option<RunStyle> = None;
    // Bytes of text already in `runs`, so a cell knows where its text starts.
    let mut bytes = 0usize;
    let mut glyphs: Vec<Glyph> = Vec::with_capacity(cells.len());
    // The open background span: its first cell and colour.
    let mut back_start: Option<usize> = None;
    let mut back_color = Color::default();
    let cursor_here = frame_cursor.and_then(|cursor| {
        (cursor.y as usize == row).then(|| {
            // A wide glyph's cursor covers both of its cells.
            let span = usize::from(cells.get(cursor.x as usize).is_some_and(|c| c.wide)) + 1;
            (
                cursor.x as usize,
                span,
                cursor.shape,
                rgb_color(cursor.color),
            )
        })
    });
    // The ink under the cursor cell, for the non-block shapes.
    let mut cursor_fg: Option<Color> = None;
    for (col, cell) in cells.iter().enumerate() {
        let mut fg = rgb_color(cell.fg);
        if cell.faint {
            // xterm.js draws faint text as the colour at 50% opacity
            // over the background (.xterm-dim { color: multiplyOpacity(.5) }).
            fg = fg.mix(ink.bg, 0.5);
        }
        let mut bg = cell.bg.map(rgb_color);
        if cursor_here.is_some_and(|(at, ..)| at == col) {
            cursor_fg = Some(fg);
        }
        // A block cursor is the cell drawn inverse: its ink becomes
        // the background and its background the ink.
        if cursor_here.is_some_and(|(at, span, shape, _)| {
            shape == CursorShape::Block && (at..at + span).contains(&col)
        }) {
            let inked = bg.unwrap_or(ink.bg);
            bg = Some(fg);
            fg = inked;
        }
        // Merge the cell into the open background span, or close it.
        match bg {
            Some(color) if back_start.is_some() && color == back_color => {}
            Some(color) => {
                if let Some(start) = back_start.replace(col) {
                    backs.push(Back {
                        start,
                        end: col,
                        color: back_color,
                    });
                }
                back_color = color;
            }
            None => {
                if let Some(start) = back_start.take() {
                    backs.push(Back {
                        start,
                        end: col,
                        color: back_color,
                    });
                }
            }
        }
        // A spacer cell carries no glyph of its own — the wide
        // glyph already spans its cells, so columns don't drift.
        if cell.spacer {
            continue;
        }
        // A blank cell is a space (hidden text has no glyph either,
        // and draws as one).
        let text = if cell.text.is_empty() {
            " "
        } else {
            cell.text.as_str()
        };
        let weight = if cell.bold { 700.0 } else { 400.0 };
        let italic = cell.italic;
        let underline = cell
            .underline
            .map(|kind| (kind, cell.underline_color.map(rgb_color).unwrap_or(fg)));
        let style = (fg, weight, italic, underline, cell.strike);
        if cur_style != Some(style) {
            if !cur.is_empty() {
                bytes += cur.len();
                runs.push(run_of(std::mem::take(&mut cur), cur_style.unwrap()));
            }
            cur_style = Some(style);
        }
        glyphs.push(Glyph {
            byte: (bytes + cur.len()) as u32,
            col: col as u16,
            width: if cell.wide { 2 } else { 1 },
        });
        cur.push_str(text);
    }
    if let Some(start) = back_start.take() {
        backs.push(Back {
            start,
            end: cells.len(),
            color: back_color,
        });
    }
    if !cur.is_empty() {
        runs.push(run_of(cur, cur_style.unwrap()));
    }
    if runs.is_empty() {
        runs.push(TermRun {
            text: " ".into(),
            color: ink.text,
            weight: 400.0,
            italic: false,
            underline: None,
            strike: false,
        });
        glyphs.push(Glyph {
            byte: 0,
            col: 0,
            width: 1,
        });
    }
    let cursor = cursor_here.and_then(|(col, span, shape, color)| match shape {
        CursorShape::Block => None,
        // The cell's own ink colours the cursor, as it always did; a
        // program's own cursor colour still wins.
        _ => Some(TermCursor {
            col,
            span,
            shape,
            color: if color != rgb_color(theme_cursor) {
                color
            } else {
                cursor_fg.unwrap_or(color)
            },
        }),
    });
    TermLine {
        runs,
        backs,
        cursor,
        wrapped,
        glyphs,
    }
}

/// A run's look: ink, weight, italic, underline and strike.
type RunStyle = (Color, f32, bool, Option<(vt::Underline, Color)>, bool);

fn run_of(text: String, (color, weight, italic, underline, strike): RunStyle) -> TermRun {
    TermRun {
        text,
        color,
        weight,
        italic,
        underline,
        strike,
    }
}

/// The middle of cell `(row, column)`, as a fractional cell.
#[cfg(test)]
fn centre((row, column): (usize, usize)) -> (f32, f32) {
    (row as f32 + 0.5, column as f32 + 0.5)
}

/// Most wheel lines one turn reports or sends as keys, so a fling cannot
/// flood the PTY.
const MAX_WHEEL_LINES: u32 = 100;

/// What the pointer did over a pane cell, for a program in mouse-report
/// mode. Button numbers are xterm's: 0 left, 1 middle, 2 right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    /// A button went down.
    Press(u8),
    /// A button came up.
    Release(u8),
    /// The pointer moved with `u8` held — a drag.
    Motion(u8),
    /// The pointer moved with no button held — any-motion mode only.
    Hover,
}

/// One wheel report for the cell `(row, column)`, in the encoding the program
/// chose: SGR, or the legacy one (UTF-8 when requested). `None` when the cell
/// is past what the legacy encoding can address.
fn wheel_report(modes: &Modes, up: bool, at: (usize, usize), mods: u8) -> Option<Vec<u8>> {
    let button: u8 = (if up { 64 } else { 65 }) + mods;
    let (row, column) = at;
    if modes.sgr {
        return Some(format!("\x1b[<{button};{column};{row}M").into_bytes());
    }
    let mut report = vec![0x1b, b'[', b'M', 32 + button];
    for position in [column, row] {
        let value = 32 + position;
        if modes.utf8 && value >= 128 {
            let mut utf8 = [0; 4];
            report.extend(
                char::from_u32(value as u32)?
                    .encode_utf8(&mut utf8)
                    .as_bytes(),
            );
        } else {
            report.push(u8::try_from(value).ok()?);
        }
    }
    Some(report)
}

/// The bytes a key press sends to the PTY: the ANSI sequences a terminal
/// expects. `None` for the keys a terminal has no use for (function keys,
/// the modifier keys themselves).
pub fn key_bytes(ev: &rune::KeyEvent) -> Option<Vec<u8>> {
    use rune::Key;
    // Off macOS, Rune sets `cmd` with every Ctrl and reports Ctrl+letter as
    // `Command(letter)`. Ctrl without the logo key belongs to the shell
    // there: read it as the plain Ctrl chord (^C, ^D, ^R, Ctrl+Space, …).
    // On macOS `cmd` is the ⌘ (logo) key, so this never applies.
    let plain;
    let ev = if ev.mods.ctrl && ev.mods.cmd && !ev.mods.logo {
        let key = match &ev.key {
            Key::Command(c) => Key::Text(c.to_string()),
            key => key.clone(),
        };
        plain = rune::KeyEvent {
            key,
            mods: rune::Mods {
                cmd: false,
                ..ev.mods
            },
        };
        &plain
    } else {
        ev
    };
    // ⌘ is the app's, except the line-editing chords Terminal.app and iTerm
    // map to readline: ⌘←/⌘→ line start/end (^A/^E), ⌘⌫ kill line (^U).
    if ev.mods.cmd && !ev.mods.ctrl {
        return match ev.key {
            Key::Left => Some(vec![0x01]),
            Key::Right => Some(vec![0x05]),
            Key::Backspace => Some(vec![0x15]),
            _ => None,
        };
    }
    // xterm's modifier parameter: 1 + Shift(1) + Alt(2) + Ctrl(4).
    let m = (ev.mods.shift as u8) | (ev.mods.alt as u8) << 1 | (ev.mods.ctrl as u8) << 2;
    let m = (m != 0).then_some(m + 1);
    // CSI A–D/H/F, `CSI 1;m X` when modified; CSI n~, `CSI n;m ~` when modified.
    let cursor = |c: char| match m {
        Some(m) => format!("\x1b[1;{m}{c}"),
        None => format!("\x1b[{c}"),
    };
    let tilde = |n: u8| match m {
        Some(m) => format!("\x1b[{n};{m}~"),
        None => format!("\x1b[{n}~"),
    };
    // ⌥←/⌥→ move by word: ESC b / ESC f, what readline and Claude Code read.
    let word = ev.mods.alt && !ev.mods.shift && !ev.mods.ctrl;
    match &ev.key {
        Key::Text(text) => {
            // Ctrl+letter is a control byte; everything else is its UTF-8.
            if ev.mods.ctrl
                && !ev.mods.cmd
                && let Some(ch) = text.chars().next()
                && text.chars().count() == 1
                && (ch.is_ascii_alphabetic() || " @[\\]^_".contains(ch))
            {
                return Some(vec![(ch.to_ascii_lowercase() as u8) & 0x1f]);
            }
            // Ctrl+- and Ctrl+/ are xterm's ^_ (readline undo).
            if ev.mods.ctrl && !ev.mods.cmd && matches!(text.as_str(), "-" | "/") {
                return Some(vec![0x1f]);
            }
            // ⌥+letter is Meta: ESC then the letter (Claude Code's ⌥P model
            // switch, readline's ⌥B/⌥F/⌥D). `terminal_key` swaps in the letter
            // the key sits on, since macOS types `π` for ⌥P.
            if ev.mods.alt
                && !ev.mods.ctrl
                && text.len() == 1
                && text.starts_with(|c: char| c.is_ascii_alphabetic())
            {
                return Some([&[0x1b][..], text.as_bytes()].concat());
            }
            Some(text.as_bytes().to_vec())
        }
        // Shift/Option+Enter is ESC CR, the sequence Claude Code (and what
        // `/terminal-setup` binds Shift+Enter to) reads as a newline; a
        // bare terminal cannot tell it from Enter's CR otherwise.
        Key::Enter if ev.mods.shift || ev.mods.alt => Some(vec![0x1b, b'\r']),
        Key::Enter => Some(vec![b'\r']),
        // ⌥⌫ deletes a word: ESC DEL.
        Key::Backspace if ev.mods.alt => Some(vec![0x1b, 0x7f]),
        Key::Backspace => Some(vec![0x7f]),
        // Shift+Tab is back-tab (CSI Z): how Claude Code-style TUIs cycle modes.
        Key::Tab if ev.mods.shift => Some(b"\x1b[Z".to_vec()),
        Key::Tab => Some(vec![b'\t']),
        Key::Escape => Some(vec![0x1b]),
        Key::Left if word => Some(vec![0x1b, b'b']),
        Key::Right if word => Some(vec![0x1b, b'f']),
        Key::Left => Some(cursor('D').into_bytes()),
        Key::Right => Some(cursor('C').into_bytes()),
        Key::Up => Some(cursor('A').into_bytes()),
        Key::Down => Some(cursor('B').into_bytes()),
        Key::Home => Some(cursor('H').into_bytes()),
        Key::End => Some(cursor('F').into_bytes()),
        Key::Delete => Some(tilde(3).into_bytes()),
        Key::PageUp => Some(tilde(5).into_bytes()),
        Key::PageDown => Some(tilde(6).into_bytes()),
        Key::Insert => Some(tilde(2).into_bytes()),
        _ => None,
    }
}

/// 13 pt monospace on a 16 pt line — xterm fontSize 13 with a ~16 px cell.
const TERM_FONT: TextStyle = TextStyle::new(13.0, 400.0).mono().lh(16.0);

/// What a terminal row's text links to.
#[derive(Debug, PartialEq)]
pub enum LinkKind {
    Url,
    File { path: String, line: Option<u64> },
}

/// The web/local-file URLs and path-like tokens (`dir/file.ext[:line[:col]]`) in a
/// row, as byte ranges of `text`. A URL drops trailing sentence punctuation and
/// an unbalanced closing bracket. A file token needs an extension and either a
/// `/` or a line suffix.
// ponytail: a bare `README.md` is not linked (too many false hits such as
// `node.js`). A URL the terminal wrapped is joined by `row_links`, and so is a
// `file:///` one a program broke with its own newline when the pieces name a
// file; any other URL a program broke is still cut at the row end.
pub fn find_links(text: &str) -> Vec<(std::ops::Range<usize>, LinkKind)> {
    let mut out: Vec<(std::ops::Range<usize>, LinkKind)> = Vec::new();
    let mut from = 0;
    while from < text.len() {
        let next = [text[from..].find("http"), text[from..].find("file://")]
            .into_iter()
            .flatten()
            .min();
        let Some(i) = next else { break };
        let start = from + i;
        let rest = &text[start..];
        let scheme = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else if rest.starts_with("file:///") {
            8
        } else {
            from = start + if rest.starts_with("file://") { 7 } else { 4 };
            continue;
        };
        let len = rest
            .find(|c: char| c.is_whitespace() || "<>\"'`".contains(c))
            .unwrap_or(rest.len());
        let mut end = start + len;
        while end > start + scheme {
            let url = &text[start..end];
            let last = url.chars().last().unwrap_or(' ');
            let unbalanced =
                |open: char, close: char| url.matches(close).count() > url.matches(open).count();
            let drop = ".,;:!?".contains(last)
                || (last == ')' && unbalanced('(', ')'))
                || (last == ']' && unbalanced('[', ']'))
                || (last == '}' && unbalanced('{', '}'));
            if !drop {
                break;
            }
            end -= last.len_utf8();
        }
        if end > start + scheme {
            out.push((start..end, LinkKind::Url));
        }
        from = end.max(start + scheme);
    }
    let urls = out.len();

    let is_break = |c: char| c.is_whitespace() || "()[]{}<>\"'`,;".contains(c);
    let mut token: Option<usize> = None;
    let mut ends: Vec<(usize, usize)> = Vec::new();
    for (i, c) in text.char_indices() {
        match (token, is_break(c)) {
            (None, false) => token = Some(i),
            (Some(start), true) => {
                ends.push((start, i));
                token = None;
            }
            _ => {}
        }
    }
    if let Some(start) = token {
        ends.push((start, text.len()));
    }
    for (start, end) in ends {
        let raw = text[start..end].trim_end_matches(['.', ':']);
        let end = start + raw.len();
        if out[..urls]
            .iter()
            .any(|(r, _)| r.start < end && start < r.end)
        {
            continue;
        }
        let (mut path, mut nums) = (raw, Vec::new());
        for _ in 0..2 {
            match path.rsplit_once(':') {
                Some((head, tail))
                    if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    nums.extend(tail.parse::<u64>().ok());
                    path = head;
                }
                _ => break,
            }
        }
        let line = nums.last().copied();
        let name = path.rsplit('/').next().unwrap_or(path);
        let ext_ok = name.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=10).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                && ext.bytes().any(|b| b.is_ascii_alphabetic())
        });
        if ext_ok
            && !path.contains("://")
            && !path.starts_with('-')
            && (path.contains('/') || line.is_some())
        {
            out.push((
                start..end,
                LinkKind::File {
                    path: path.to_string(),
                    line,
                },
            ));
        }
    }
    out.sort_by_key(|(r, _)| r.start);
    out
}

/// The id a link carries to `State::open_terminal_link`: `u\turl` or
/// `f\tsession\tpath\tline`.
fn link_id(kind: &LinkKind, text: &str, session: &str) -> String {
    match kind {
        LinkKind::Url => format!("u\t{text}"),
        LinkKind::File { path, line } => format!(
            "f\t{session}\t{path}\t{}",
            line.map(|n| n.to_string()).unwrap_or_default()
        ),
    }
}

/// Whether `text`, drawn in `style`, takes exactly one cell in the row's line.
/// A character the monospace face lacks comes from a fallback font whose
/// advance is not the cell's, and would push every column after it out of
/// place: such a cell is drawn on its own, pinned to its column. Measured once
/// per character and style.
fn fits_cell(text: &str, style: TextStyle, cell_w: f32) -> bool {
    let mut chars = text.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        // A base with combining marks, or an emoji sequence.
        return false;
    };
    if ch.is_ascii_graphic() || ch == ' ' {
        return true;
    }
    thread_local! {
        static FITS: std::cell::RefCell<std::collections::HashMap<(char, u16, bool, u32), bool>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let key = (ch, style.weight as u16, style.italic, cell_w.to_bits());
    FITS.with(|fits| {
        *fits
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| (rune::text::advance(text, style) - cell_w).abs() < 0.01)
    })
}

/// Where one cell's text went in a [`GridRow`]: its bytes in the row's text,
/// and either its bytes in the grid row's line or the column it is pinned at.
struct Placed {
    text: Range<usize>,
    line: Range<usize>,
}

/// One terminal row as a row of the pane's [`rune::grid`]: the narrow cells'
/// text as one styled line, each cell that would not take exactly its columns
/// there (a wide glyph, a fallback-font one) pinned to its column, the
/// backgrounds, selection and find marks as fills under the text, and a bar,
/// underline or hollow cursor drawn over it. `hover` is the text range of the
/// link under the pointer, underlined in the accent colour.
fn grid_row(
    line: &TermLine,
    links: &[(Range<usize>, String)],
    marks: &[Mark],
    hover: Option<Range<usize>>,
    ink: &Ink,
    cell_w: f32,
    line_h: f32,
) -> GridRow {
    let text = line.text();
    let font = term_font();
    let style_of = |run: &TermRun| TextStyle {
        weight: run.weight,
        italic: run.italic,
        ..font
    };
    // Each run's range of the text, to find a cell's run.
    let mut run_ends = Vec::with_capacity(line.runs.len());
    let mut at = 0;
    for run in &line.runs {
        at += run.text.len();
        run_ends.push(at);
    }
    let run_at = |byte: usize| run_ends.partition_point(|&end| end <= byte);
    let mut out = String::with_capacity(text.len());
    let mut placed: Vec<Placed> = Vec::with_capacity(line.glyphs.len());
    let mut pins: Vec<(u16, u16, Range<usize>, usize)> = Vec::new();
    for (i, g) in line.glyphs.iter().enumerate() {
        let start = g.byte as usize;
        let end = line
            .glyphs
            .get(i + 1)
            .map_or(text.len(), |next| next.byte as usize);
        let cell = &text[start..end];
        let run = run_at(start).min(line.runs.len() - 1);
        let line_start = out.len();
        if g.width == 1 && fits_cell(cell, style_of(&line.runs[run]), cell_w) {
            out.push_str(cell);
        } else {
            // The line keeps a space for each of the pinned cell's columns, so
            // the cells after it stay on theirs.
            for _ in 0..g.width {
                out.push(' ');
            }
            pins.push((g.col, g.width, start..end, run));
        }
        placed.push(Placed {
            text: start..end,
            line: line_start..out.len(),
        });
    }
    // A range of the text as the same cells' range of the line.
    let to_line = |range: &Range<usize>| -> Option<Range<usize>> {
        let first = placed.partition_point(|p| p.text.end <= range.start);
        let last = placed.partition_point(|p| p.text.start < range.end);
        (first < last).then(|| placed[first].line.start..placed[last - 1].line.end)
    };
    let mut spans = Vec::with_capacity(line.runs.len());
    let mut decorations = Vec::new();
    let mut start = 0;
    for run in &line.runs {
        let range = start..start + run.text.len();
        start = range.end;
        let Some(on_line) = to_line(&range) else {
            continue;
        };
        let mut span = Span::new(on_line.start, on_line.end).color(run.color);
        if run.weight != 400.0 {
            span = span.weight(run.weight);
        }
        if run.italic {
            span = span.italic();
        }
        // The line's spaces stand in for the pinned cells, so a line under
        // or through the run runs under them too, unbroken.
        match run.underline {
            Some((vt::Underline::Single, color)) => span = span.underline(color),
            Some((kind, color)) => {
                let deco = TextDecoration::underline(on_line.clone()).color(color);
                decorations.push(match kind {
                    vt::Underline::Double => deco.double(),
                    vt::Underline::Curly => deco.wavy(),
                    vt::Underline::Dotted => deco.dotted(),
                    vt::Underline::Dashed => deco.dashed(),
                    vt::Underline::Single => deco,
                });
            }
            None => {}
        }
        if run.strike {
            decorations.push(TextDecoration::strikethrough(on_line.clone()).color(run.color));
        }
        spans.push(span);
    }
    if let Some(on_line) = hover.as_ref().and_then(to_line) {
        decorations.push(TextDecoration::underline(on_line).color(ink.accent));
    }
    let mut row = GridRow::new(out, spans, font)
        .color(ink.text)
        .wraps(line.wrapped);
    for (col, width, range, run) in pins {
        let run = &line.runs[run];
        row = row.cell(col, width, &text[range], style_of(run), run.color);
    }
    if !decorations.is_empty() {
        row = row.text_decorations(decorations);
    }
    for back in &line.backs {
        row = row.fill(back.start as u16, back.end as u16, back.color);
    }
    // Find matches wash over the backgrounds, under the glyphs.
    for mark in marks {
        let alpha = if mark.current { 0.75 } else { 0.3 };
        row = row.fill(mark.start as u16, mark.end as u16, ink.warning.alpha(alpha));
    }
    for (range, id) in links {
        if let Some(on_line) = to_line(range) {
            row = row.link(Link::new(on_line, id.clone()));
        }
    }
    if let Some(shape) = line
        .cursor
        .as_ref()
        .and_then(|c| cursor_shape(c, cell_w, line_h))
    {
        row = row.shape(shape);
    }
    row
}

/// A bar, underline or hollow cursor on its cell; a block cursor is the cell
/// drawn inverse, already in the row's colours.
fn cursor_shape(cursor: &TermCursor, cell_w: f32, line_h: f32) -> Option<Shape> {
    let x = cursor.col as f32 * cell_w;
    let w = cursor.span as f32 * cell_w;
    let shape = Shape::new();
    Some(match cursor.shape {
        CursorShape::Block => return None,
        CursorShape::Underline => {
            let t = (line_h * 0.15).max(1.0);
            shape.fill(
                vec![
                    [x, line_h - t],
                    [x + w, line_h - t],
                    [x + w, line_h],
                    [x, line_h],
                ],
                cursor.color,
            )
        }
        CursorShape::Bar => {
            let t = (cell_w * 0.22).max(1.0);
            shape.fill(
                vec![[x, 0.0], [x + t, 0.0], [x + t, line_h], [x, line_h]],
                cursor.color,
            )
        }
        CursorShape::Hollow => {
            let i = 1.0;
            shape.stroke_with(
                vec![
                    [x + i, i],
                    [x + w - i, i],
                    [x + w - i, line_h - i],
                    [x + i, line_h - i],
                ],
                true,
                1.5,
                LineCap::Butt,
                cursor.color,
            )
        }
    })
}

/// The link of a row under column `col`, as (its range of the row's text, its
/// id). A link's range is in the row's text, so the cells give its columns.
pub fn link_at<'a>(
    line: &TermLine,
    links: &'a [(Range<usize>, String)],
    col: usize,
) -> Option<&'a (Range<usize>, String)> {
    let glyph = line
        .glyphs
        .iter()
        .take_while(|g| g.col as usize <= col)
        .last()
        .filter(|g| col < g.col as usize + g.width as usize)?;
    let byte = glyph.byte as usize;
    links.iter().find(|(range, _)| range.contains(&byte))
}

// ---------------------------------------------------------------------------
// Line elements — the rows a pane draws: text over cell backgrounds and the
// cursor, laid out on the monospace cell grid.
// ---------------------------------------------------------------------------

/// Only the committed text belongs to the IME event. Rune forwards a Telex
/// word-ending Space as a separate key event; adding one here would double it.
pub fn committed_text(text: &str) -> String {
    text.to_owned()
}

/// What a paste of `text` types: newlines become CR (what Enter sends), and a
/// program in bracketed-paste mode gets the text wrapped so it can tell a paste
/// from typing. An embedded end marker is dropped so a paste cannot escape.
pub fn pasted_text(text: &str, bracketed: bool) -> String {
    let text = text.replace("\r\n", "\n").replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", ""))
    } else {
        text
    }
}

/// What a drop of `paths` types: each path with the shell's special
/// characters backslash-escaped (as Terminal.app does), joined by spaces
/// and followed by one.
pub fn dropped_paths_text(paths: &[std::path::PathBuf]) -> String {
    let mut text = String::new();
    for path in paths {
        for c in path.to_string_lossy().chars() {
            if " \t!\"#$&'()*;<>?[\\]^`{|}".contains(c) {
                text.push('\\');
            }
            text.push(c);
        }
        text.push(' ');
    }
    text
}

/// What pasting `content` into a terminal types: the paths of copied files,
/// else the text, else — for an image alone — the path of a PNG that `save`
/// writes. A path is what a drop on the pane already types and what Claude
/// Code, Codex and OpenCode attach as an image. Files come before text since a
/// copied file can carry its name as text. `None` when there is nothing to paste.
pub fn clipboard_paste_text(
    content: &rune::ClipboardContent,
    save: impl FnOnce(&[u8]) -> std::io::Result<std::path::PathBuf>,
) -> std::io::Result<Option<String>> {
    if !content.files().is_empty() {
        return Ok(Some(dropped_paths_text(content.files())));
    }
    if !content.text().is_empty() {
        return Ok(Some(content.text().to_owned()));
    }
    let Some(image) = content.image() else {
        return Ok(None);
    };
    Ok(Some(dropped_paths_text(&[save(image.png())?])))
}

/// How long a pasted image stays on disk: the agent reads it when the prompt
/// is sent, so a day outlasts any prompt while the folder cannot grow forever.
const PASTED_IMAGE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// Saves a pasted clipboard image under the Goko home and returns its path.
pub fn save_pasted_image(png: &[u8]) -> std::io::Result<std::path::PathBuf> {
    let home = app_core::home::home_dir().map_err(|e| std::io::Error::other(e.to_string()))?;
    save_pasted_image_in(&home.join("pasted-images"), png)
}

/// [`save_pasted_image`] into `dir`, first deleting what is older than a day.
fn save_pasted_image_in(dir: &std::path::Path, png: &[u8]) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    for entry in std::fs::read_dir(dir)?.flatten() {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > PASTED_IMAGE_TTL);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("paste-{nanos}.png"));
    std::fs::write(&path, png)?;
    Ok(path)
}

/// The monospace cell: one character's advance and the line height, both
/// in whole points, measured from the font the lines are drawn with.
pub fn cell_metrics() -> (f32, f32) {
    let (_, line_h) = rune::text::measure("M", &[], TERM_FONT, None);
    (cell_width(), line_h.round().max(1.0))
}

/// The face's advance rounded to whole points: a cell is then whole device
/// pixels at every scale in steps of 1/8 (1x, 1.25x, 1.5x, 2x...), which is
/// the size programs are told it is, and every column starts on a pixel.
fn cell_width() -> f32 {
    rune::text::advance("M", TERM_FONT)
        .max(1.0)
        .round()
        .max(1.0)
}

/// The terminal font with its letters spaced to the cell: `tracking` makes up
/// the difference between the face's advance and [`cell_metrics`]'s width, so
/// the shaped text stays on the columns the cells are drawn at.
pub fn term_font() -> TextStyle {
    let advance = rune::text::advance("M", TERM_FONT).max(1.0);
    TextStyle {
        tracking: cell_width() - advance,
        ..TERM_FONT
    }
}

/// A cell's size in device pixels at `scale`, as programs are told it.
pub fn cell_pixels(scale: f32) -> (u32, u32) {
    let (cell_w, line_h) = cell_metrics();
    let px = |pt: f32| (pt * scale.max(0.1)).round().max(1.0) as u32;
    (px(cell_w), px(line_h))
}

/// What one drawn [`GridRow`] was built from.
struct RowKey {
    line: TermLine,
    links: Vec<(Range<usize>, String)>,
    marks: Vec<Mark>,
    hover: Option<Range<usize>>,
}

/// A pane's grid rows as last drawn. A row built from the same line, links,
/// marks and hovered link is handed back as the same `Rc`, so rune keeps its
/// shaped text and its painted glyphs; when output scrolls, a row that moved up
/// is found further down the old rows and moves with its paint.
#[derive(Default)]
pub struct GridCache {
    rows: Vec<(RowKey, Rc<GridRow>)>,
    ink: Option<(Color, Color, Color)>,
    cell: [u32; 2],
}

impl GridCache {
    /// The grid rows for `lines`, reusing every unchanged one. `hover` is the
    /// id of the link under the pointer.
    #[allow(clippy::too_many_arguments)]
    pub fn rows(
        &mut self,
        lines: &[TermLine],
        links: &[Vec<(Range<usize>, String)>],
        marks: &[Vec<Mark>],
        hover: Option<&str>,
        ink: &Ink,
        cell_w: f32,
        line_h: f32,
    ) -> Vec<Rc<GridRow>> {
        let looks = (ink.text, ink.accent, ink.warning);
        let cell = [cell_w.to_bits(), line_h.to_bits()];
        if self.ink != Some(looks) || self.cell != cell {
            self.rows.clear();
            self.ink = Some(looks);
            self.cell = cell;
        }
        let old = std::mem::take(&mut self.rows);
        let mut old: Vec<Option<(RowKey, Rc<GridRow>)>> = old.into_iter().map(Some).collect();
        // Old rows are looked for from just past the last one reused: output
        // moves rows up, never down, so the search stays a single pass.
        let mut from = 0;
        let mut rows = Vec::with_capacity(lines.len());
        let mut kept = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            let links = links.get(i).map_or(&[][..], Vec::as_slice);
            let marks = marks.get(i).map_or(&[][..], Vec::as_slice);
            let hover = hover.and_then(|id| {
                links
                    .iter()
                    .find(|(_, link)| link == id)
                    .map(|(range, _)| range.clone())
            });
            let same = |key: &RowKey| {
                key.line == *line
                    && key.links.as_slice() == links
                    && key.marks.as_slice() == marks
                    && key.hover == hover
            };
            let found = (from..old.len())
                .chain(0..from.min(old.len()))
                .find(|&j| old[j].as_ref().is_some_and(|(key, _)| same(key)));
            let entry = match found {
                Some(j) => {
                    from = j + 1;
                    old[j].take().unwrap()
                }
                None => {
                    let row = grid_row(line, links, marks, hover.clone(), ink, cell_w, line_h);
                    let key = RowKey {
                        line: line.clone(),
                        links: links.to_vec(),
                        marks: marks.to_vec(),
                        hover,
                    };
                    (key, Rc::new(row))
                }
            };
            rows.push(entry.1.clone());
            kept.push(entry);
        }
        self.rows = kept;
        rows
    }
}

/// A pane's rows as one [`rune::grid`]: `cols` columns of the mono cell, each
/// row one cell tall, whatever the glyphs in it measure.
pub fn term_grid(cols: usize, rows: Vec<Rc<GridRow>>, ink: &Ink) -> El {
    let (cell_w, line_h) = cell_metrics();
    rune::grid(cols.min(u16::MAX as usize) as u16, cell_w, line_h, rows).color(ink.text)
}

/// Each row's links as (byte range in the row, link id), cached beside the
/// rendered rows: the scan joins wrapped rows and regexes every byte, so it
/// runs on content change — never per frame.
pub(crate) fn row_links(
    lines: &[TermLine],
    session: &str,
) -> Vec<Vec<(std::ops::Range<usize>, String)>> {
    let mut links: Vec<Vec<(std::ops::Range<usize>, String)>> = vec![Vec::new(); lines.len()];
    // Links are found over a whole wrapped text — a URL the terminal broke
    // across rows is one link — then handed back to each row it touches.
    let mut first = 0;
    while first < lines.len() {
        let mut last = first;
        while lines[last].wrapped && last + 1 < lines.len() {
            last += 1;
        }
        let texts: Vec<String> = lines[first..=last].iter().map(TermLine::text).collect();
        let joined = texts.concat();
        let found: Vec<_> = find_links(&joined)
            .into_iter()
            .map(|(range, kind)| {
                let id = link_id(&kind, &joined[range.clone()], session);
                (range, id)
            })
            .collect();
        let mut offset = 0;
        for (row, text) in texts.iter().enumerate() {
            let rows = offset..offset + text.len();
            for (range, id) in &found {
                let (start, end) = (range.start.max(rows.start), range.end.min(rows.end));
                if start < end {
                    links[first + row].push((start - offset..end - offset, id.clone()));
                }
            }
            offset = rows.end;
        }
        first = last + 1;
    }
    join_broken_file_links(lines, &mut links, session);
    links
}

/// A `file:///` link a program cut with its own newline: an agent wraps its
/// reply and indents the rest on the next row, which the terminal never marks
/// as wrapped. The pieces are joined only when the whole thing names a file on
/// disk, so prose after a link is never glued onto it.
// shortcut: only rows the program broke are rejoined (up to `BROKEN_ROWS`), not
// ones the terminal wrapped as well; a http link cut this way stays cut.
fn join_broken_file_links(
    lines: &[TermLine],
    links: &mut [Vec<(std::ops::Range<usize>, String)>],
    session: &str,
) {
    const BROKEN_ROWS: usize = 6;
    let texts: Vec<String> = lines.iter().map(TermLine::text).collect();
    for (i, line) in lines.iter().enumerate() {
        let tail = texts[i].trim_end();
        let Some(start) = tail.rfind("file:///").filter(|_| !line.wrapped) else {
            continue;
        };
        if tail[start..].contains(|c: char| c.is_whitespace() || "<>\"'`".contains(c)) {
            continue;
        }
        let mut url = tail[start..].to_string();
        let mut pieces = vec![(i, start..tail.len())];
        for (j, next) in texts.iter().enumerate().skip(i + 1).take(BROKEN_ROWS) {
            let indent = next.len() - next.trim_start().len();
            let token = next[indent..]
                .find(char::is_whitespace)
                .unwrap_or(next.len() - indent);
            if indent == 0 || token == 0 {
                break;
            }
            let candidate = format!("{url}{}", &next[indent..indent + token]);
            // Trimmed like a one-row URL (a closing bracket, a full stop).
            let Some(end) = find_links(&candidate)
                .into_iter()
                .find(|(r, k)| r.start == 0 && *k == LinkKind::Url)
                .map(|(r, _)| r.end)
                .filter(|end| *end > url.len())
            else {
                break;
            };
            let used = end - url.len();
            url = candidate[..end].to_string();
            pieces.push((j, indent..indent + used));
            let names_a_file = crate::file_preview::uri_path(&url)
                .and_then(|path| std::fs::metadata(path).ok())
                .is_some_and(|meta| meta.is_file());
            if names_a_file {
                let id = link_id(&LinkKind::Url, &url, session);
                for (row, range) in pieces {
                    links[row].retain(|(r, _)| !(r.start < range.end && range.start < r.end));
                    links[row].push((range, id.clone()));
                }
                break;
            }
            if used < token {
                break; // the link ended inside this row and is not a file
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::Output;
    use rune::{KeyEvent, Mods};

    fn ink() -> Ink {
        Ink::new()
    }

    /// A row of cells as the engine hands them over: one cell per character,
    /// a wide one followed by its spacer.
    fn cells(text: &str) -> Vec<vt::Cell> {
        let mut out = Vec::new();
        for g in text.chars() {
            let wide = matches!(g, '漢' | '字' | '🚀');
            out.push(vt::Cell {
                text: g.to_string(),
                fg: vt::Rgb(200, 200, 200),
                wide,
                ..Default::default()
            });
            if wide {
                out.push(vt::Cell {
                    spacer: true,
                    fg: vt::Rgb(200, 200, 200),
                    ..Default::default()
                });
            }
        }
        out
    }

    fn line_of(cells: &[vt::Cell]) -> TermLine {
        render_row(cells, 0, None, false, &ink())
    }

    fn row_of(line: &TermLine) -> GridRow {
        let (cell_w, line_h) = cell_metrics();
        grid_row(line, &[], &[], None, &ink(), cell_w, line_h)
    }

    #[test]
    fn a_wide_glyph_is_pinned_to_its_columns_and_the_line_keeps_their_place() {
        let line = line_of(&cells("a漢b"));
        assert_eq!(line.text(), "a漢b");
        let row = row_of(&line);
        // Two spaces hold the wide glyph's columns, so `b` stays on column 3.
        assert_eq!(row.text(), "a  b");
        assert_eq!(row.cell_count(), 1);
        let (text, places) = row.reading();
        assert_eq!(text, "a漢b");
        assert_eq!(places, vec![(0, 1), (1, 2), (3, 1)]);
    }

    #[test]
    fn a_letter_with_combining_marks_is_drawn_on_its_own_column() {
        let mut row = cells("xe ");
        row[1].text = "e\u{0301}".into();
        let line = line_of(&row);
        let grid = row_of(&line);
        assert_eq!(grid.text(), "x  ");
        assert_eq!(grid.cell_count(), 1);
        assert_eq!(grid.reading().0, "xe\u{0301}");
    }

    #[test]
    fn plain_ascii_stays_one_shaped_line() {
        let grid = row_of(&line_of(&cells("cargo test -- ok")));
        assert_eq!(grid.text(), "cargo test -- ok");
        assert_eq!(grid.cell_count(), 0);
    }

    #[test]
    fn backgrounds_and_find_marks_are_fills_under_the_text() {
        let mut row = cells("abcdef");
        for cell in &mut row[1..3] {
            cell.bg = Some(vt::Rgb(10, 20, 30));
        }
        let line = line_of(&row);
        let (cell_w, line_h) = cell_metrics();
        let mark = Mark {
            start: 4,
            end: 6,
            current: true,
        };
        let grid = grid_row(&line, &[], &[mark], None, &ink(), cell_w, line_h);
        assert_eq!(grid.fill_count(), 2);
    }

    #[test]
    fn curly_underlines_and_strikes_are_drawn_as_decorations() {
        let mut row = cells("wavy gone");
        for cell in &mut row[..4] {
            cell.underline = Some(vt::Underline::Curly);
        }
        for cell in &mut row[5..] {
            cell.strike = true;
        }
        let grid = row_of(&line_of(&row));
        let decorations = grid.decorations();
        assert_eq!(decorations.len(), 2);
        assert_eq!(decorations[0].range(), 0..4);
        assert_eq!(
            decorations[0].decoration_style(),
            rune::DecorationStyle::Wavy
        );
        assert_eq!(decorations[1].range(), 5..9);
        assert_eq!(
            decorations[1].decoration_line(),
            rune::DecorationLine::Strikethrough
        );
    }

    #[test]
    fn a_bar_cursor_is_drawn_over_the_row_and_a_block_one_inverts_its_cell() {
        let row = cells("ab");
        let (cell_w, line_h) = cell_metrics();
        for (shape, drawn) in [(CursorShape::Bar, true), (CursorShape::Block, false)] {
            let cursor = vt::Cursor {
                x: 1,
                y: 0,
                shape,
                color: vt::Rgb(255, 255, 255),
            };
            let line = render_row(&row, 0, Some(&cursor), false, &ink());
            let grid = grid_row(&line, &[], &[], None, &ink(), cell_w, line_h);
            assert_eq!(grid.overlay_shape().is_some(), drawn, "{shape:?}");
        }
    }

    #[test]
    fn a_link_past_a_wide_glyph_is_found_on_its_columns_and_underlined_on_hover() {
        let line = line_of(&cells("漢 see a/b.rs:3 x"));
        let links = row_links(std::slice::from_ref(&line), "s");
        let links = &links[0];
        assert_eq!(links.len(), 1);
        // `a/b.rs:3` starts on column 7: the wide glyph takes two.
        assert!(link_at(&line, links, 6).is_none());
        assert_eq!(link_at(&line, links, 7).map(|l| &l.1), Some(&links[0].1));
        assert_eq!(link_at(&line, links, 14).map(|l| &l.1), Some(&links[0].1));
        assert!(link_at(&line, links, 15).is_none());
        assert!(link_at(&line, links, 0).is_none());
        let (cell_w, line_h) = cell_metrics();
        let hovered = grid_row(
            &line,
            links,
            &[],
            Some(links[0].0.clone()),
            &ink(),
            cell_w,
            line_h,
        );
        assert_eq!(hovered.links().len(), 1);
        let underline = hovered
            .decorations()
            .last()
            .expect("the hovered link is underlined");
        assert_eq!(&hovered.text()[underline.range()], "a/b.rs:3");
    }

    #[test]
    fn unchanged_rows_and_rows_the_output_moved_up_are_drawn_again_as_they_were() {
        let (cell_w, line_h) = cell_metrics();
        let lines: Vec<TermLine> = ["one", "two", "three"]
            .iter()
            .map(|t| line_of(&cells(t)))
            .collect();
        let mut cache = GridCache::default();
        let first = cache.rows(&lines, &[], &[], None, &ink(), cell_w, line_h);
        let again = cache.rows(&lines, &[], &[], None, &ink(), cell_w, line_h);
        for (a, b) in first.iter().zip(&again) {
            assert!(Rc::ptr_eq(a, b), "an unchanged row is the same row");
        }
        // A new line printed at the bottom: every row moves up one.
        let scrolled = vec![lines[1].clone(), lines[2].clone(), line_of(&cells("four"))];
        let after = cache.rows(&scrolled, &[], &[], None, &ink(), cell_w, line_h);
        assert!(Rc::ptr_eq(&after[0], &again[1]));
        assert!(Rc::ptr_eq(&after[1], &again[2]));
        assert_eq!(after[2].text(), "four");
    }

    /// A terminal fed by a channel the test writes into.
    fn terminal() -> (Terminal, std::sync::mpsc::Sender<Output>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (_ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Response, BridgeError>>();
        let session = SessionId::new();
        (Terminal::new(session, rx, ready_rx), tx)
    }

    /// The rows after the output settled: the repaint waits for the burst
    /// to end, exactly as the app does.
    fn settled_lines(terminal: &mut Terminal, ink: &Ink) -> Vec<TermLine> {
        while terminal.hold().is_some() {
            std::thread::sleep(Duration::from_millis(2));
        }
        terminal.lines(ink).to_vec()
    }

    /// The text of the first rendered row, without the grid's padding.
    fn first_line(terminal: &mut Terminal, ink: &Ink) -> String {
        settled_lines(terminal, ink)
            .first()
            .map(|line| {
                line.runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<String>()
            })
            .unwrap_or_default()
            .trim_end()
            .to_string()
    }

    #[test]
    fn the_wheel_scrolls_the_history_and_typing_returns_to_the_bottom() {
        let (mut term, tx) = terminal();
        let data: String = (0..100).map(|n| format!("line{n}\r\n")).collect();
        tx.send(Output {
            seq: 0,
            data: data.into_bytes(),
        })
        .unwrap();
        term.feed();
        let live = first_line(&mut term, &ink());
        // Positive points reveal older lines; a part of a line waits.
        term.wheel(40.0, 16.0, (0, 0), false, 0);
        let up = first_line(&mut term, &ink());
        assert_ne!(up, live, "the view moved into the history");
        // 40 points left half a line over: 4 more are still under a
        // line, 8 more make one.
        term.wheel(4.0, 16.0, (0, 0), false, 0);
        assert_eq!(first_line(&mut term, &ink()), up, "part of a line waits");
        term.wheel(4.0, 16.0, (0, 0), false, 0);
        assert_ne!(first_line(&mut term, &ink()), up, "the parts add up");
        term.wheel(-1000.0, 16.0, (0, 0), false, 0);
        assert_eq!(
            first_line(&mut term, &ink()),
            live,
            "scrolled back to the bottom"
        );
        term.wheel(40.0, 16.0, (0, 0), false, 0);
        term.scroll_to_bottom();
        assert_eq!(first_line(&mut term, &ink()), live);
    }

    /// A terminal that printed `line0` … `line{n-1}`, one per row.
    fn numbered(n: usize) -> (Terminal, std::sync::mpsc::Sender<Output>) {
        let (mut term, tx) = terminal();
        let data: String = (0..n).map(|i| format!("line{i}\r\n")).collect();
        tx.send(Output {
            seq: 0,
            data: data.into_bytes(),
        })
        .unwrap();
        term.feed();
        (term, tx)
    }
    #[test]
    fn the_find_text_holds_the_history_and_the_screen() {
        let (term, _tx) = numbered(100);
        let hay = term.haystack();
        // `line7` scrolled into the history; `line99` is still on screen.
        let old = hay.text.find("line7\n").unwrap();
        let (line, a, b) = term.match_cells(&hay, old..old + 5)[0];
        assert!(line < 0, "a history row has a negative grid line: {line}");
        assert_eq!((a, b), (0, 5));
        let new = hay.text.find("line99\n").unwrap();
        let (line, a, b) = term.match_cells(&hay, new..new + 6)[0];
        assert!(line >= 0, "a row on screen: {line}");
        assert_eq!((a, b), (0, 6));
    }
    #[test]
    fn a_match_across_a_wrapped_row_covers_the_cells_of_both_rows() {
        let (mut term, tx) = terminal();
        term.resize(10, 4);
        tx.send(Output {
            seq: 0,
            data: b"abcdefghijklmnop".to_vec(),
        })
        .unwrap();
        term.feed();
        let hay = term.haystack();
        let at = hay.text.find("ijkl").expect("a wrapped row reads on");
        assert_eq!(
            term.match_cells(&hay, at..at + 4),
            vec![(0, 8, 10), (1, 0, 2)]
        );
    }
    #[test]
    fn a_wide_glyph_takes_two_cells_in_a_match() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "a日本b".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let hay = term.haystack();
        let cells = |needle: &str| {
            let at = hay.text.find(needle).unwrap();
            term.match_cells(&hay, at..at + needle.len())
        };
        assert_eq!(cells("本"), vec![(0, 3, 5)]);
        assert_eq!(cells("b"), vec![(0, 5, 6)]);
    }
    #[test]
    fn reveal_centres_a_line_that_is_off_screen_and_leaves_a_visible_one() {
        let (mut term, _tx) = numbered(100);
        let hay = term.haystack();
        let at = hay.text.find("line30\n").unwrap();
        let (line, ..) = term.match_cells(&hay, at..at + 6)[0];
        term.reveal(line);
        let rows = settled_lines(&mut term, &ink());
        let row = rows
            .iter()
            .position(|l| l.text().trim_end() == "line30")
            .expect("line30 is on screen");
        assert_eq!(row, TERM_ROWS / 2, "centred");
        let offset = term.display_offset();
        term.reveal(line);
        assert_eq!(term.display_offset(), offset, "a visible line stays put");
    }
    #[test]
    fn the_revision_counts_new_output_and_resizes_but_not_scrolls() {
        let (mut term, tx) = numbered(100);
        let rev = term.revision();
        term.wheel(40.0, 16.0, (0, 0), false, 0);
        assert_eq!(term.revision(), rev, "scrolling leaves the text alone");
        tx.send(Output {
            seq: term.next_seq,
            data: b"more\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.revision(), rev + 1, "new output");
        term.resize(80, 20);
        assert_eq!(term.revision(), rev + 2, "a resize reflows the text");
    }
    #[test]
    fn a_telex_commit_and_forwarded_space_type_one_separator() {
        let space = key_bytes(&rune::KeyEvent {
            key: rune::Key::Text(" ".into()),
            mods: rune::Mods::default(),
        })
        .unwrap();
        let typed = [committed_text("việt").as_bytes(), space.as_slice()].concat();
        assert_eq!(typed, "việt ".as_bytes());
        assert_eq!(committed_text("việt "), "việt ");
        assert_eq!(committed_text("你好"), "你好");
    }

    #[test]
    fn an_ime_commit_does_not_invent_a_delimiter() {
        assert_eq!(committed_text("con"), "con");
        assert_eq!(committed_text("việt"), "việt");
        assert_eq!(committed_text("tốt"), "tốt");
        assert_eq!(committed_text("vie\u{0323}\u{302}t"), "vie\u{0323}\u{302}t");
        assert_eq!(committed_text("me\u{0323}"), "me\u{0323}");
        assert_eq!(committed_text("你好"), "你好");
        assert_eq!(committed_text(" "), " ");
        assert_eq!(committed_text(""), "");
    }

    #[test]
    fn urls_and_file_paths_are_found_in_a_row() {
        let f = |text: &str| -> Vec<(String, LinkKind)> {
            find_links(text)
                .into_iter()
                .map(|(r, k)| (text[r].to_string(), k))
                .collect()
        };
        let file = |path: &str, line| LinkKind::File {
            path: path.to_string(),
            line,
        };
        assert_eq!(
            f("see https://a.dev/x?y=1, and (https://b.dev/w_(v))."),
            vec![
                ("https://a.dev/x?y=1".to_string(), LinkKind::Url),
                ("https://b.dev/w_(v)".to_string(), LinkKind::Url),
            ]
        );
        assert_eq!(
            f("see (file:///work/docs/plan%20a.md), file://host/private and https://example.dev/"),
            vec![
                ("file:///work/docs/plan%20a.md".to_string(), LinkKind::Url),
                ("https://example.dev/".to_string(), LinkKind::Url),
            ]
        );
        assert_eq!(
            f("● Update(src/main.rs:42:7) and ./a/b.ts."),
            vec![
                (
                    "src/main.rs:42:7".to_string(),
                    file("src/main.rs", Some(42))
                ),
                ("./a/b.ts".to_string(), file("./a/b.ts", None)),
            ]
        );
        // No slash and no line, no extension, a URL's own path, a bare http.
        assert!(f("README.md node.js v1.2 a/b http://").is_empty());
        assert_eq!(f("x.rs:9 ~/k/n.md").len(), 2);
        assert_eq!(f("http://h/p/f.rs").len(), 1, "the URL claims its path");
    }

    #[test]
    fn a_url_the_terminal_wrapped_is_one_link_over_every_row() {
        let (mut term, tx) = terminal();
        term.resize(30, 6);
        let url = "https://example.dev/a/very/long/path/that/wraps?x=1";
        tx.send(Output {
            seq: 0,
            data: format!("see {url} ok\r\nnext\r\n").into_bytes(),
        })
        .unwrap();
        term.feed();
        let ink = ink();
        let lines = settled_lines(&mut term, &ink);
        assert!(lines[0].wrapped && !lines[1].wrapped, "one wrapped text");
        let ids = row_links(&lines, "s");
        assert_eq!(ids[0].len(), 1, "the first row carries the link");
        assert_eq!(ids[1].len(), 1, "so does the row it wraps onto");
        assert_eq!(ids[0][0].1, ids[1][0].1);
        assert_eq!(ids[0][0].1, format!("u\t{url}"), "the whole URL, not a cut");
        assert!(ids[2].is_empty());
    }
    #[test]
    fn a_file_uri_the_terminal_wrapped_keeps_the_full_destination() {
        let (mut term, tx) = terminal();
        term.resize(30, 6);
        let url = "file:///work/project/docs/long-name.md";
        tx.send(Output {
            seq: 0,
            data: format!("see {url}\r\nnext\r\n").into_bytes(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        assert!(lines[0].wrapped);
        let ids = row_links(&lines, "s");
        assert_eq!(ids[0][0].1, format!("u\t{url}"));
        assert_eq!(ids[0][0].1, ids[1][0].1);
    }

    #[test]
    fn a_file_uri_a_program_broke_with_its_own_newline_is_rejoined_when_it_names_a_file() {
        let dir = std::env::temp_dir().join(format!("rune-broken-link-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs/changes")).unwrap();
        std::fs::write(dir.join("docs/changes/delta.md"), "x").unwrap();
        let url = format!("file://{}/docs/changes/delta.md", dir.display());
        let cut = url.find("docs").unwrap();
        let (mut term, tx) = terminal();
        term.resize(300, 8);
        let (head, rest) = url.split_at(cut);
        tx.send(Output {
            seq: 0,
            data: format!(
                "see ({head}\r\n  {rest}) now\r\nno ({head}\r\n  nothing/here.md) now\r\n"
            )
            .into_bytes(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        assert!(
            !lines[0].wrapped,
            "the program broke the row, not the terminal"
        );
        let ids = row_links(&lines, "s");
        let id = format!("u\t{url}");
        assert_eq!(ids[0].last().unwrap().1, id, "the first piece");
        assert_eq!(ids[1].len(), 1);
        assert_eq!(
            ids[1][0].1, id,
            "the indented rest, closing bracket left out"
        );
        let rest_row = lines[1].text();
        let end = ids[1][0].0.end;
        assert_eq!(&rest_row[end..end + 1], ")");
        let cut_id = &ids[2].last().expect("the first piece is still a link").1;
        assert!(
            ids[3].iter().all(|(_, id)| id != cut_id),
            "text that does not complete a file stays apart"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_paste_types_cr_newlines_and_brackets_only_on_request() {
        assert_eq!(pasted_text("a\r\nb\nc", false), "a\rb\rc");
        assert_eq!(pasted_text("x\ny", true), "\x1b[200~x\ry\x1b[201~");
        assert_eq!(pasted_text("a\x1b[201~b", true), "\x1b[200~ab\x1b[201~");
    }

    #[test]
    fn dropped_paths_are_escaped_for_the_shell() {
        let paths = [
            std::path::PathBuf::from("/tmp/a b.txt"),
            std::path::PathBuf::from("/tmp/it's(1).png"),
        ];
        assert_eq!(
            dropped_paths_text(&paths),
            "/tmp/a\\ b.txt /tmp/it\\'s\\(1\\).png "
        );
    }

    /// A 1x1 PNG: the smallest image `ClipboardImage::from_png` accepts.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Text pastes as itself; files, and an image with no text, paste as paths
    /// the way a drop does, which is what lets Claude Code, Codex and OpenCode
    /// attach them.
    #[test]
    fn a_clipboard_paste_types_text_or_the_paths_of_files_and_a_lone_image() {
        let image = || rune::ClipboardImage::from_png(PNG_1X1.to_vec()).expect("a valid png");
        let save = |png: &[u8]| {
            assert_eq!(png, PNG_1X1, "the clipboard's png is what gets saved");
            Ok(std::path::PathBuf::from("/tmp/p q.png"))
        };
        let paste = |c: &rune::ClipboardContent| clipboard_paste_text(c, save).unwrap();

        // Text wins over an image that rides along (a copied table cell).
        let c = rune::ClipboardContent::new("hi").with_image(image());
        assert_eq!(paste(&c).as_deref(), Some("hi"));
        // An image alone becomes its saved path, escaped like a drop.
        let c = rune::ClipboardContent::new("").with_image(image());
        assert_eq!(paste(&c).as_deref(), Some("/tmp/p\\ q.png "));
        // Files become their paths even with their name beside them as text,
        // and the icon the pasteboard carries for them is not pasted.
        let c = rune::ClipboardContent::new("a.png")
            .with_image(image())
            .with_files([std::path::PathBuf::from("/x/a.png")]);
        assert_eq!(paste(&c).as_deref(), Some("/x/a.png "));
        // Nothing pasteable pastes nothing.
        assert_eq!(paste(&rune::ClipboardContent::new("")), None);
        // A save that fails is an error to show, not a silent empty paste.
        let c = rune::ClipboardContent::new("").with_image(image());
        let failed = clipboard_paste_text(&c, |_| Err(std::io::Error::other("disk full")));
        assert!(failed.is_err());
    }

    #[test]
    fn a_pasted_image_is_saved_as_a_png_and_old_ones_are_swept() {
        let dir = std::env::temp_dir().join(format!("goko-paste-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("paste-old.png");
        std::fs::write(&old, b"old").unwrap();
        let two_days = Duration::from_secs(2 * 24 * 60 * 60);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - two_days)
            .unwrap();
        let fresh = dir.join("paste-fresh.png");
        std::fs::write(&fresh, b"fresh").unwrap();

        let saved = save_pasted_image_in(&dir, PNG_1X1).unwrap();

        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(std::fs::read(&saved).unwrap(), PNG_1X1);
        assert!(!old.exists(), "an image older than a day is swept");
        assert!(fresh.exists(), "a recent image is kept");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_cursor_cell_follows_the_output_and_the_scroll() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"abc".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.cursor_cell(), Some((0, 3)));
        let data: String = (0..100).map(|n| format!("line{n}\r\n")).collect();
        tx.send(Output {
            seq: 3,
            data: data.into_bytes(),
        })
        .unwrap();
        term.feed();
        let live = term.cursor_cell();
        assert!(live.is_some());
        term.wheel(1600.0, 16.0, (0, 0), false, 0);
        assert_eq!(
            term.cursor_cell(),
            None,
            "the cursor scrolled off the screen"
        );
    }

    /// Feed every chunk waiting, however many turns it takes.
    fn feed_all(term: &mut Terminal) {
        term.feed();
        while term.more() {
            term.feed();
        }
    }

    /// `n` numbered lines from `first`, sent as one chunk at `seq`; the next seq.
    fn send_lines(tx: &std::sync::mpsc::Sender<Output>, seq: u64, first: usize, n: usize) -> u64 {
        let data: String = (first..first + n).map(|i| format!("line{i}\r\n")).collect();
        let len = data.len() as u64;
        tx.send(Output {
            seq,
            data: data.into_bytes(),
        })
        .unwrap();
        seq + len
    }

    #[test]
    fn a_press_selects_the_row_shown_after_the_full_history_drops_rows() {
        // Once the history is full, each new line of output drops its oldest
        // row and every row's number moves up by one. A press on a row of
        // the frame on screen still selects that row's text, and the drag
        // keeps it, while the output goes on.
        let (mut term, tx) = terminal();
        let mut next = protocol::SCROLLBACK_LINES + 500;
        let mut seq = send_lines(&tx, 0, 0, next);
        feed_all(&mut term);
        let ink = ink();
        let shown: Vec<String> = settled_lines(&mut term, &ink)
            .iter()
            .map(|line| line.text().trim_end().to_string())
            .collect();
        let row = 5;
        let want = shown[row].clone();
        assert!(want.starts_with("line"), "{shown:?}");

        // More output arrives before the next frame is drawn.
        seq = send_lines(&tx, seq, next, 2000);
        next += 2000;
        feed_all(&mut term);
        term.select_start(SelectionType::Lines, row, 0, Side::Left);
        assert_eq!(
            term.selection_text().as_deref().map(str::trim_end),
            Some(want.as_str())
        );

        // The output goes on during the drag; the drag stays on the row.
        send_lines(&tx, seq, next, 2000);
        feed_all(&mut term);
        term.select_update(row, 3, Side::Right);
        assert_eq!(
            term.selection_text().as_deref().map(str::trim_end),
            Some(want.as_str())
        );
    }

    #[test]
    fn the_cursor_cell_is_the_one_of_the_rows_on_screen() {
        // The marked text of an input method sits on the cursor drawn on
        // screen, not on one the output moved before its frame was drawn.
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"$ abc".to_vec(),
        })
        .unwrap();
        term.feed();
        settled_lines(&mut term, &ink());
        assert_eq!(term.cursor_cell(), Some((0, 5)));
        tx.send(Output {
            seq: 5,
            data: b"\r\nmore output\r\nand more".to_vec(),
        })
        .unwrap();
        term.feed();
        assert!(term.hold().is_some(), "the new output waits for its frame");
        assert_eq!(term.cursor_cell(), Some((0, 5)));
        settled_lines(&mut term, &ink());
        assert_eq!(term.cursor_cell(), Some((2, 8)));
    }

    #[test]
    fn output_bytes_land_in_the_grid() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"hello\r\n".to_vec(),
        })
        .unwrap();
        assert!(term.feed());
        assert_eq!(first_line(&mut term, &ink()), "hello");
    }

    #[test]
    fn a_flood_is_parsed_in_turns_and_none_of_it_is_lost() {
        let (mut term, tx) = terminal();
        // After the first paint, a turn is the short live one.
        tx.send(Output {
            seq: PAINT_SEQ,
            data: Vec::new(),
        })
        .unwrap();
        term.feed();
        let line = format!("{}\r\n", "0123456789".repeat(100)).into_bytes();
        let mut seq = 0;
        for _ in 0..2000 {
            tx.send(Output {
                seq,
                data: line.clone(),
            })
            .unwrap();
            seq += line.len() as u64;
        }
        assert!(term.feed());
        // The engine parses fast enough that one turn may take all of it; when
        // it does not, the rest waits for the next turn and none is lost.
        while term.more() {
            term.feed();
        }
        assert_eq!(term.next_seq, seq);
    }

    #[test]
    fn a_keystrokes_echo_is_not_held_back_for_the_output_to_settle() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"a\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        settled_lines(&mut term, &ink());
        tx.send(Output {
            seq: 3,
            data: b"b\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert!(term.hold().is_some(), "new output waits to settle");
        term.typed();
        assert!(term.hold().is_none(), "the echo of a keystroke does not");
    }

    #[test]
    fn escape_sequences_colour_the_runs() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[31mred\u{1b}[0m\r\n".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let runs = &lines[0].runs;
        assert_eq!(runs[0].text, "red");
        // The red run is the Tango palette's red, not the default text.
        assert_ne!(runs[0].color, ink().text);
    }

    #[test]
    fn utf8_output_is_decoded() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "héllo\r\n".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(first_line(&mut term, &ink()), "héllo");
    }

    #[test]
    fn the_next_seq_follows_the_bytes_that_arrived() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 10,
            data: b"abc".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.next_seq, 13);
    }

    #[test]
    fn a_closed_reply_channel_does_not_drop_the_attachment() {
        // The daemon's answer arrives and the channel closes behind it: the
        // second read sees a closed channel, which is no answer and no
        // error. Treating it as an error dropped the attachment — and the
        // app re-attached in a loop, which read as a shaking terminal.
        let (_tx, rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        ready_tx
            .send(Ok(Response {
                id: 1,
                outcome: protocol::message::ResponseOutcome::Result {
                    result: serde_json::json!({ "replay_from": 0, "next_seq": 10 }),
                },
            }))
            .unwrap();
        let mut term = Terminal::new(SessionId::new(), rx, ready_rx);

        let reply = term.subscribe_reply().expect("the answer is there");
        assert_eq!(reply.unwrap().next_seq, 10);
        // The channel is closed now: no answer, and no error either.
        assert!(term.subscribe_reply().is_none());
    }

    #[test]
    fn a_cursor_addressed_redraw_lands_where_it_says() {
        let (mut term, tx) = terminal();
        // What a full-screen program does: switch to the alternate screen,
        // clear it, and place text at known positions.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x1b[?1049h");
        bytes.extend_from_slice(b"\x1b[2J");
        bytes.extend_from_slice(b"\x1b[10;5Hbottom");
        bytes.extend_from_slice(b"\x1b[1;1Htop");
        tx.send(Output {
            seq: 0,
            data: bytes,
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let text_of = |index: usize| -> String {
            lines[index]
                .runs
                .iter()
                .map(|run| run.text.as_str())
                .collect::<String>()
        };
        assert!(
            text_of(0).starts_with("top"),
            "row 1 holds the top text: {:?}",
            text_of(0)
        );
        assert!(
            text_of(9).contains("bottom"),
            "row 10 holds the bottom text: {:?}",
            text_of(9)
        );
    }

    #[test]
    fn a_burst_of_output_is_drawn_on_the_next_frame_not_piece_by_piece() {
        let (mut term, tx) = terminal();
        // The grid is drawn once first: from then on output waits for a frame.
        tx.send(Output {
            seq: 0,
            data: b"ready\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert!(!settled_lines(&mut term, &ink()).is_empty());

        // A full-screen redraw arrives in many pieces; `seq` is the byte
        // offset of each chunk's first byte, so it advances by chunk len.
        let mut seq = term.next_seq;
        for line in 0..8 {
            let data = format!("\u{1b}[Hline {line}\r\n").into_bytes();
            let len = data.len() as u64;
            tx.send(Output { seq, data }).unwrap();
            seq += len;
        }
        assert!(term.feed());
        // The repaint waits for the frame that draws the screen once.
        assert!(term.hold().is_some());
        std::thread::sleep(FRAME + Duration::from_millis(10));
        assert!(term.hold().is_none());
        let lines = term.lines(&ink());
        assert!(
            lines
                .iter()
                .any(|line| line.runs.iter().any(|run| run.text.contains("line 7"))),
            "the whole burst landed: {lines:?}"
        );
    }

    #[test]
    fn a_resubscribe_replay_is_not_parsed_twice() {
        let (mut term, tx) = terminal();
        let bytes = b"hello\r\nworld\r\n".to_vec();
        tx.send(Output {
            seq: 0,
            data: bytes.clone(),
        })
        .unwrap();
        term.feed();
        let before = settled_lines(&mut term, &ink());
        assert!(
            before.iter().any(|line| line.text().contains("world")),
            "the first draw landed: {before:?}"
        );

        // The daemon replays its retained buffer on resubscribe: every
        // byte is behind the parser already and must be skipped.
        let (rtx, rrx) = std::sync::mpsc::channel();
        let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
        term.resubscribe(rrx, ready_rx);
        rtx.send(Output {
            seq: 0,
            data: bytes,
        })
        .unwrap();
        assert!(!term.feed(), "the replayed bytes were already parsed");
        assert_eq!(term.lines(&ink()), &before[..]);
    }

    #[test]
    fn a_first_paint_rebuilds_the_grid_and_the_live_stream_continues() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"stale\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.next_seq, 7);

        // The daemon's paint starts with a reset; it is not stream bytes, so
        // the offset stays and the live chunk after it is parsed whole.
        tx.send(Output {
            seq: PAINT_SEQ,
            data: b"\x1bcpainted\r\n".to_vec(),
        })
        .unwrap();
        tx.send(Output {
            seq: 100,
            data: b"live".to_vec(),
        })
        .unwrap();
        assert!(term.feed());
        let text: String = settled_lines(&mut term, &ink())
            .iter()
            .map(TermLine::text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("painted") && text.contains("live"),
            "{text:?}"
        );
        assert!(!text.contains("stale"), "the paint replaced the old grid");
        assert_eq!(term.next_seq, 104);
    }

    #[test]
    fn a_paint_in_the_old_daemons_shape_renders_the_same_cells() {
        // The shape the daemon's old paint produced: a reset, the history
        // rows written from the top, a clear screen, the screen rows
        // addressed in place, a private mode, and the cursor moved where
        // it was. The parser sees one stream — the cells land the same.
        let (mut term, tx) = terminal();
        let mut paint = String::from("\x1bc");
        paint.push_str("h0\r\nh1\r\nh2\r\n");
        paint.push_str("\x1b[2J");
        paint.push_str("\x1b[1;1Hfirst");
        paint.push_str("\x1b[3;1Hthird");
        paint.push_str("\x1b[?1000h");
        paint.push_str("\x1b[3;7H");
        paint.push_str("\x1b[?25h");
        tx.send(Output {
            seq: PAINT_SEQ,
            data: paint.into_bytes(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        assert_eq!(lines[0].text().trim_end(), "first");
        assert!(lines[1].text().trim_end().is_empty());
        assert_eq!(lines[2].text().trim_end(), "third");
        assert_eq!(term.cursor_cell(), Some((2, 6)));
    }

    /// A terminal that has parsed `bytes`, with the history to scroll.
    fn terminal_with(bytes: &str) -> Terminal {
        let (mut term, tx) = terminal();
        let history: String = (0..100).map(|n| format!("line{n}\r\n")).collect();
        tx.send(Output {
            seq: 0,
            data: (history + bytes).into_bytes(),
        })
        .unwrap();
        term.feed();
        term
    }

    #[test]
    fn the_wheel_reports_to_a_program_that_asked_for_the_mouse() {
        let mut term = terminal_with("\x1b[?1000h\x1b[?1006h");
        // 40 points at 16 a line: two lines up, at row 3, column 6.
        assert_eq!(
            term.wheel(40.0, 16.0, (2, 5), false, 0),
            Some(b"\x1b[<64;6;3M\x1b[<64;6;3M".to_vec())
        );
        // Down, with Ctrl held (half a line was left over from the turn up).
        assert_eq!(
            term.wheel(-32.0, 16.0, (2, 5), false, 16),
            Some(b"\x1b[<81;6;3M".to_vec())
        );
        // Shift bypasses the program: the history scrolls and nothing is sent.
        let live = first_line(&mut term, &ink());
        assert_eq!(term.wheel(160.0, 16.0, (2, 5), true, 0), None);
        assert_ne!(first_line(&mut term, &ink()), live);
    }

    #[test]
    fn the_legacy_mouse_encoding_is_bytes_with_a_cap() {
        let mut term = terminal_with("\x1b[?1000h");
        assert_eq!(
            term.wheel(16.0, 16.0, (0, 0), false, 0),
            Some(vec![0x1b, b'[', b'M', 96, 33, 33])
        );
        // A column past 222 cannot be written in one byte: nothing is sent.
        assert_eq!(term.wheel(16.0, 16.0, (0, 300), false, 0), None);
    }

    /// Claude Code turns ?1016 on when the terminal says it knows it, divides
    /// the pixels by the reported cell size and selects that row: counted from
    /// 1, every click and drag landed one row down and one column right.
    #[test]
    fn a_pixel_mouse_report_divides_back_to_the_cell_under_the_pointer() {
        let mut term = terminal_with("\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1016h");
        // The answer the program divides by: a cell is 1x1 pixel.
        term.vt.write(b"\x1b[16t");
        assert_eq!(term.take_replies(), b"\x1b[6;1;1t");
        assert_eq!(
            term.mouse(MouseKind::Press(0), (9, 1), 0),
            Some(b"\x1b[<0;1;9M".to_vec())
        );
        assert_eq!(
            term.mouse(MouseKind::Motion(0), (9, 45), 0),
            Some(b"\x1b[<32;45;9M".to_vec())
        );
        assert_eq!(
            term.wheel(16.0, 16.0, (9, 1), false, 0),
            Some(b"\x1b[<64;1;9M".to_vec())
        );
    }

    #[test]
    fn a_pixel_mouse_report_uses_the_real_cell_size_the_program_was_told() {
        let mut term = terminal_with("\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1016h");
        // A 16x32 pixel cell (8x16 points at 2x).
        term.set_cell_pixels(16, 32);
        term.vt.write(b"\x1b[16t");
        assert_eq!(term.take_replies(), b"\x1b[6;32;16t");
        // A quarter down row 9, half across column 1: pixels from 0.
        assert_eq!(
            term.mouse_at(MouseKind::Press(0), (9.25, 1.5), 0),
            Some(b"\x1b[<0;24;296M".to_vec())
        );
        // A whole cell is the middle of the cell.
        assert_eq!(
            term.mouse(MouseKind::Release(0), (9, 1), 0),
            Some(b"\x1b[<0;24;304m".to_vec())
        );
        // Dividing by the cell size the program was told gives the cell back.
        assert_eq!((296 / 32, 24 / 16), (9, 1));
    }

    #[test]
    fn the_cell_is_whole_points_and_the_font_is_spaced_to_it() {
        let (cell_w, line_h) = cell_metrics();
        assert_eq!(cell_w, cell_w.round());
        assert_eq!(line_h, line_h.round());
        let advance = rune::text::advance("M", term_font());
        assert!(
            (advance - cell_w).abs() < 0.01,
            "a letter advances {advance}pt in a {cell_w}pt cell"
        );
        assert!(fits_cell("M", term_font(), cell_w));
        assert_eq!(
            cell_pixels(2.0),
            ((cell_w * 2.0) as u32, (line_h * 2.0) as u32)
        );
    }

    #[test]
    fn the_mouse_reports_presses_and_releases_in_sgr() {
        let term = terminal_with("\x1b[?1000h\x1b[?1006h");
        assert!(term.wants_mouse() && !term.wants_hover());
        // Left press and release at row 3, column 6.
        assert_eq!(
            term.mouse(MouseKind::Press(0), (2, 5), 0),
            Some(b"\x1b[<0;6;3M".to_vec())
        );
        assert_eq!(
            term.mouse(MouseKind::Release(0), (2, 5), 0),
            Some(b"\x1b[<0;6;3m".to_vec())
        );
        // With Ctrl held the modifier bits join the button code.
        assert_eq!(
            term.mouse(MouseKind::Press(0), (2, 5), 16),
            Some(b"\x1b[<16;6;3M".to_vec())
        );
        // Click-only mode takes no drag or hover reports.
        assert_eq!(term.mouse(MouseKind::Motion(0), (2, 5), 0), None);
        assert_eq!(term.mouse(MouseKind::Hover, (2, 5), 0), None);
    }

    #[test]
    fn drag_and_hover_follow_the_tracking_mode() {
        // ?1002: presses plus drag motion, no hover.
        let drag = terminal_with("\x1b[?1002h\x1b[?1006h");
        assert!(drag.wants_mouse() && !drag.wants_hover());
        assert_eq!(
            drag.mouse(MouseKind::Motion(0), (2, 5), 0),
            Some(b"\x1b[<32;6;3M".to_vec())
        );
        assert_eq!(drag.mouse(MouseKind::Hover, (2, 5), 0), None);
        // ?1003: hover too, under the no-button code 35.
        let any = terminal_with("\x1b[?1003h\x1b[?1006h");
        assert!(any.wants_mouse() && any.wants_hover());
        assert_eq!(
            any.mouse(MouseKind::Hover, (2, 5), 0),
            Some(b"\x1b[<35;6;3M".to_vec())
        );
        assert_eq!(
            any.mouse(MouseKind::Motion(1), (2, 5), 0),
            Some(b"\x1b[<33;6;3M".to_vec())
        );
    }

    #[test]
    fn the_legacy_mouse_encoding_marks_releases_with_button_three() {
        let term = terminal_with("\x1b[?1000h");
        assert_eq!(
            term.mouse(MouseKind::Press(0), (0, 0), 0),
            Some(vec![0x1b, b'[', b'M', 32, 33, 33])
        );
        assert_eq!(
            term.mouse(MouseKind::Release(0), (0, 0), 0),
            Some(vec![0x1b, b'[', b'M', 35, 33, 33])
        );
        // No reporting mode: nothing is encoded.
        let plain = terminal_with("");
        assert!(!plain.wants_mouse());
        assert_eq!(plain.mouse(MouseKind::Press(0), (0, 0), 0), None);
    }

    #[test]
    fn the_alternate_screen_scrolls_with_arrow_keys() {
        let mut term = terminal_with("\x1b[?1049h");
        assert_eq!(
            term.wheel(32.0, 16.0, (0, 0), false, 0),
            Some(b"\x1b[A\x1b[A".to_vec())
        );
        assert_eq!(
            term.wheel(-16.0, 16.0, (0, 0), false, 0),
            Some(b"\x1b[B".to_vec())
        );
        // Application cursor keys use the SS3 form.
        let mut app = terminal_with("\x1b[?1049h\x1b[?1h");
        assert_eq!(
            app.wheel(16.0, 16.0, (0, 0), false, 0),
            Some(b"\x1bOA".to_vec())
        );
        // Without alternate scroll, or with Shift, no key is sent.
        let mut off = terminal_with("\x1b[?1049h\x1b[?1007l");
        assert_eq!(off.wheel(16.0, 16.0, (0, 0), false, 0), None);
        assert_eq!(term.wheel(16.0, 16.0, (0, 0), true, 0), None);
    }

    #[test]
    fn queries_are_answered_on_a_paint_stream_and_not_on_a_replay() {
        // The cursor is after "abc" when the program asks where it is, and
        // what it is: the answers are the terminal's to write.
        let query = b"abc\x1b[6n\x1b[c".to_vec();
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: PAINT_SEQ,
            data: b"\x1bc".to_vec(),
        })
        .unwrap();
        tx.send(Output {
            seq: 0,
            data: query.clone(),
        })
        .unwrap();
        term.feed();
        // The cursor report is exact; the device attributes carry the engine's
        // own conformance level, so only their shape is fixed.
        let replies = term.take_replies();
        let (cursor, attributes) = replies.split_at(b"\x1b[1;4R".len());
        assert_eq!(cursor, b"\x1b[1;4R");
        assert!(
            attributes.starts_with(b"\x1b[?") && attributes.ends_with(b"c"),
            "{attributes:?}"
        );
        assert!(term.take_replies().is_empty(), "taken once");

        // A raw replay carries queries the program already got an answer to.
        let (mut replayed, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: query,
        })
        .unwrap();
        replayed.feed();
        assert!(replayed.take_replies().is_empty());
    }

    #[test]
    fn a_program_copy_reaches_the_clipboard_once_and_never_from_a_replay() {
        // OSC 52 with "copied" in base64 — what Claude Code and Codex send
        // for their own in-app selection while they hold the mouse.
        let copy = b"\x1b]52;c;Y29waWVk\x07".to_vec();
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: PAINT_SEQ,
            data: b"\x1bc".to_vec(),
        })
        .unwrap();
        tx.send(Output {
            seq: 0,
            data: copy.clone(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.take_copy().as_deref(), Some("copied"));
        assert_eq!(term.take_copy(), None, "taken once");

        // A primary-selection copy has nowhere to go.
        tx.send(Output {
            seq: copy.len() as u64,
            data: b"\x1b]52;p;Y29waWVk\x07".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.take_copy(), None);

        // A raw replay carries copies the user already made.
        let (mut replayed, tx) = terminal();
        tx.send(Output { seq: 0, data: copy }).unwrap();
        replayed.feed();
        assert_eq!(replayed.take_copy(), None);
    }

    #[test]
    fn a_replay_overlapping_the_parsed_tail_is_trimmed() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"hello".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.next_seq, 5);

        // The retained buffer starts before what was parsed: only the
        // tail of the chunk is new.
        let (rtx, rrx) = std::sync::mpsc::channel();
        let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
        term.resubscribe(rrx, ready_rx);
        rtx.send(Output {
            seq: 2,
            data: b"llo world".to_vec(),
        })
        .unwrap();
        assert!(term.feed());
        assert_eq!(term.next_seq, 11);
        assert_eq!(first_line(&mut term, &ink()), "hello world");
    }

    #[test]
    fn the_subscribe_reply_does_not_move_the_ack_watermark() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let mut term = Terminal::new(SessionId::new(), rx, ready_rx);
        ready_tx
            .send(Ok(Response {
                id: 1,
                outcome: protocol::message::ResponseOutcome::Result {
                    result: serde_json::json!({ "replay_from": 30, "next_seq": 42 }),
                },
            }))
            .unwrap();
        let reply = term
            .subscribe_reply()
            .expect("the answer is there")
            .unwrap();
        assert_eq!(reply.next_seq, 42);
        // The replay has not arrived: nothing is acknowledged yet.
        assert_eq!(term.next_seq, 0);

        // The first replay may start at a nonzero offset: the gap is the
        // daemon's dropped head, the chunk itself is parsed whole.
        tx.send(Output {
            seq: 30,
            data: vec![b'x'; 12],
        })
        .unwrap();
        term.feed();
        assert_eq!(term.next_seq, 42);
    }

    #[test]
    fn continuous_output_is_drawn_at_least_every_max_hold() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"ready\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert!(!settled_lines(&mut term, &ink()).is_empty());

        // A chunk every 5 ms for a while: the stream never goes quiet, yet the
        // screen is still drawn, none of the draws far apart.
        let mut seq = term.next_seq;
        let (start, mut last_draw, mut draws, mut worst) =
            (Instant::now(), Instant::now(), 0, Duration::ZERO);
        while start.elapsed() < Duration::from_millis(500) {
            let data = format!("tick {seq}\r\n").into_bytes();
            let len = data.len() as u64;
            tx.send(Output { seq, data }).unwrap();
            seq += len;
            term.feed();
            if term.hold().is_none() {
                term.lines(&ink());
                worst = worst.max(last_draw.elapsed());
                last_draw = Instant::now();
                draws += 1;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // At least three draws in 500 ms; four is only what an unloaded
        // machine reaches (about every 115 ms), so asking for it fails a slow
        // runner whose draws are all still within the bound. The bound leaves
        // room for a loaded CI runner, where a draw has come 160 to 180 ms
        // after the last one; a stream that is never drawn still fails it.
        assert!(draws >= 3, "{draws} draws in 500 ms");
        assert!(
            worst < MAX_HOLD + Duration::from_millis(120),
            "{worst:?} between draws"
        );
    }

    #[test]
    fn a_redraw_split_across_writes_is_drawn_whole() {
        // A program without synchronized updates erases its UI and draws it
        // again in three writes a few milliseconds apart; no frame between them
        // may show the UI torn.
        for gap_ms in [2u64, 6, 12] {
            let (mut term, tx) = terminal();
            term.resize(40, 10);
            let mut seq = 0u64;
            let mut base = Vec::new();
            for i in 0..7 {
                base.extend(format!("transcript {i}\r\n").bytes());
            }
            base.extend(b"UI-TOP\r\nUI-MID 0\r\nUI-BOT");
            tx.send(Output {
                seq,
                data: base.clone(),
            })
            .unwrap();
            seq += base.len() as u64;
            term.feed();
            settled_lines(&mut term, &ink());

            let mut last: Vec<String> = Vec::new();
            let (mut torn, mut drawn) = (0, 0);
            let mut observe = |term: &mut Terminal| {
                if term.hold().is_none() {
                    let rows: Vec<String> = term
                        .lines(&ink())
                        .iter()
                        .map(|line| line.text().trim_end().to_string())
                        .collect();
                    if rows != last {
                        drawn += 1;
                        let has = |prefix: &str| rows.iter().any(|row| row.starts_with(prefix));
                        if !(has("UI-TOP") && has("UI-MID") && has("UI-BOT")) {
                            torn += 1;
                        }
                        last = rows;
                    }
                }
            };
            for n in 1..=30 {
                let writes = [
                    b"\x1b[2A\r\x1b[0J".to_vec(),
                    format!("UI-TOP\r\nUI-MID {n}\r\n").into_bytes(),
                    b"UI-BOT".to_vec(),
                ];
                for data in writes {
                    tx.send(Output {
                        seq,
                        data: data.clone(),
                    })
                    .unwrap();
                    seq += data.len() as u64;
                    term.feed();
                    let until = Instant::now() + Duration::from_millis(gap_ms);
                    while Instant::now() < until {
                        term.feed();
                        observe(&mut term);
                        std::thread::sleep(Duration::from_micros(500));
                    }
                }
                // The redraw is over: the UI settles before the next one.
                let until = Instant::now() + Duration::from_millis(60);
                while Instant::now() < until {
                    term.feed();
                    observe(&mut term);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            assert!(drawn >= 20, "{drawn} frames at a {gap_ms} ms gap");
            assert_eq!(
                torn, 0,
                "{torn} of {drawn} frames torn at a {gap_ms} ms gap"
            );
        }
    }

    #[test]
    fn a_synchronized_update_is_drawn_whole_once_it_ends() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"old screen".to_vec(),
        })
        .unwrap();
        term.feed();
        let before = settled_lines(&mut term, &ink());
        assert!(before[0].text().contains("old screen"));

        // Half a frame inside a synchronized update: nothing new is drawn.
        let half = b"\x1b[?2026h\x1b[2J\x1b[Hnew".to_vec();
        let mut seq = term.next_seq;
        tx.send(Output {
            seq,
            data: half.clone(),
        })
        .unwrap();
        seq += half.len() as u64;
        assert!(term.feed());
        assert!(term.hold().is_some(), "the update holds the frame");
        assert!(term.lines(&ink())[0].text().contains("old screen"));

        // Its end releases the whole frame on the next tick.
        tx.send(Output {
            seq,
            data: b" frame\x1b[?2026l".to_vec(),
        })
        .unwrap();
        assert!(term.feed());
        std::thread::sleep(FRAME + Duration::from_millis(10));
        assert!(term.hold().is_none());
        assert!(term.lines(&ink())[0].text().contains("new frame"));
    }

    #[test]
    fn a_row_the_engine_did_not_change_is_moved_not_rebuilt() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"first\r\nsecond\r\nthird".to_vec(),
        })
        .unwrap();
        term.feed();
        settled_lines(&mut term, &ink());
        // The run's text buffer is what a rebuild would replace; read it from
        // the terminal's own rows, not from a copy.
        let first = term.lines(&ink())[0].runs[0].text.as_ptr();
        let second = term.lines(&ink())[1].runs[0].text.as_ptr();

        // Output on the third row only: rows above it keep their lines.
        tx.send(Output {
            seq: term.next_seq,
            data: b"!".to_vec(),
        })
        .unwrap();
        term.feed();
        settled_lines(&mut term, &ink());
        let after = term.lines(&ink());
        assert!(after[2].text().contains("third!"));
        assert_eq!(after[0].runs[0].text.as_ptr(), first);
        assert_eq!(after[1].runs[0].text.as_ptr(), second);
    }

    #[test]
    fn output_that_changes_nothing_on_screen_is_not_a_frame() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"steady".to_vec(),
        })
        .unwrap();
        term.feed();
        settled_lines(&mut term, &ink());
        assert!(!term.dirty);

        // A title and the cursor parked where it was.
        tx.send(Output {
            seq: term.next_seq,
            data: b"\x1b]2;a title\x07".to_vec(),
        })
        .unwrap();
        assert!(term.feed());
        assert!(!term.dirty, "a title is not a frame");
    }

    #[test]
    fn a_resized_grid_renders_the_new_shape() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: b"hello\r\n".to_vec(),
        })
        .unwrap();
        term.feed();
        assert_eq!(term.size(), (TERM_COLS, TERM_ROWS));

        // The pane got smaller: the grid follows it, and the content
        // reflows into the new shape.
        term.resize(40, 6);
        assert_eq!(term.size(), (40, 6));
        let lines = settled_lines(&mut term, &ink());
        assert_eq!(lines.len(), 6);
        assert!(
            lines
                .iter()
                .any(|line| line.runs.iter().any(|run| run.text.contains("hello"))),
            "the text survived the resize"
        );
    }

    #[test]
    fn ansi_backgrounds_become_cell_spans() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[41mRED\u{1b}[42mGRN\u{1b}[0m plain\r\n"
                .as_bytes()
                .to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let backs = &lines[0].backs;
        assert_eq!(backs.len(), 2, "one span per colour run: {backs:?}");
        assert_eq!((backs[0].start, backs[0].end), (0, 3));
        assert_eq!(backs[0].color, ansi16(crate::theme::Theme::Dark, 1));
        assert_eq!((backs[1].start, backs[1].end), (3, 6));
        assert_eq!(backs[1].color, ansi16(crate::theme::Theme::Dark, 2));
        // " plain" has the default background: no span covers it.
        assert!(backs.iter().all(|b| b.end <= 6));
    }

    #[test]
    fn background_spans_merge_across_style_runs() {
        let (mut term, tx) = terminal();
        // The fg changes mid-span; the bg does not, so one span covers all
        // three cells instead of one per styled run.
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[41mRE\u{1b}[31mD\u{1b}[0m\r\n".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        assert_eq!(lines[0].backs.len(), 1, "{:?}", lines[0].backs);
        assert_eq!((lines[0].backs[0].start, lines[0].backs[0].end), (0, 3));
    }

    #[test]
    fn inverse_video_swaps_the_cell_colours() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[7mINV\u{1b}[0m\r\n".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let ink = ink();
        // SGR 7 swaps fg/bg: the cells' background becomes the text ink
        // and their ink the pane background.
        assert_eq!(lines[0].backs.len(), 1, "{:?}", lines[0].backs);
        assert_eq!(lines[0].backs[0].color, ink.text);
        assert_eq!(lines[0].runs[0].text.trim_end(), "INV");
        assert_eq!(lines[0].runs[0].color, ink.bg);
    }

    #[test]
    fn the_cursor_is_where_the_term_puts_it() {
        let (mut term, tx) = terminal();
        // An underline cursor so the marker is inspectable; the block
        // shape is covered by the inverse-swap test below.
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[3 qabc\u{1b}[5;10H".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let cursor = lines[4].cursor.as_ref().expect("the cursor sits on row 5");
        assert_eq!((cursor.col, cursor.span), (9, 1));
        assert_eq!(cursor.shape, CursorShape::Underline);
        // The cell's own ink colours the cursor.
        assert_eq!(cursor.color, ink().text);
        // Every other row has no cursor.
        assert!(
            lines
                .iter()
                .enumerate()
                .all(|(i, l)| i == 4 || l.cursor.is_none())
        );

        // ?25l hides it: nothing is painted, not even a marker.
        tx.send(Output {
            seq: 15,
            data: "\u{1b}[?25l".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        assert!(lines.iter().all(|l| l.cursor.is_none()));
    }

    #[test]
    fn a_block_cursor_is_the_cell_drawn_inverse() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "ab".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let ink = ink();
        // The cursor sits on cell 2: its background span takes the cell's
        // ink and its glyph the pane background.
        let back = lines[0]
            .backs
            .iter()
            .find(|b| b.start == 2 && b.end == 3)
            .expect("the cursor cell is a background span");
        assert_eq!(back.color, ink.text);
        // No marker: the block shape paints through the cell swap.
        assert!(lines[0].cursor.is_none());
    }

    #[test]
    fn a_palette_swap_repaints_the_cached_rows() {
        let (mut term, tx) = terminal();
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[41mRED\u{1b}[0m".as_bytes().to_vec(),
        })
        .unwrap();
        term.feed();
        let dark = ink();
        let before = settled_lines(&mut term, &dark);
        let light = Ink::for_theme(crate::theme::Theme::Light);
        // Without a theme refresh the cached rows keep the old ink.
        {
            let stale = term.lines(&light);
            assert_eq!(stale[0].runs[0].color, dark.text);
        }
        term.refresh_theme();
        let after = settled_lines(&mut term, &light);
        assert_eq!(after[0].text(), before[0].text(), "same grid, new ink");
        // The resolved fg and the ANSI bg both followed the palette.
        assert_eq!(after[0].runs[0].color, light.text);
        assert_eq!(
            after[0].backs[0].color,
            ansi16(crate::theme::Theme::Light, 1)
        );
        // The stream offsets and the parser did not move.
        assert_eq!(term.next_seq, 12);
    }

    #[test]
    fn wide_chars_and_combining_marks_keep_their_cells() {
        let (mut term, tx) = terminal();
        //  is a wide glyph (two cells), ́ a combining mark on 'e'.
        tx.send(Output {
            seq: 0,
            data: "\u{1b}[3 qa\u{4e16}b e\u{301}\u{1b}[1;2H"
                .as_bytes()
                .to_vec(),
        })
        .unwrap();
        term.feed();
        let lines = settled_lines(&mut term, &ink());
        let text = lines[0].text();
        assert!(
            text.starts_with("a\u{4e16}b e\u{301}"),
            "the wide glyph emits once and the mark stays on its base: {text:?}"
        );
        // No spacer cell became a space between  and b.
        assert!(!text.contains("\u{4e16} "), "{text:?}");
        // The cursor was addressed onto the wide glyph: it covers both
        // of the glyph's cells.
        let cursor = lines[0].cursor.as_ref().expect("cursor on the glyph");
        assert_eq!((cursor.col, cursor.span), (1, 2));
    }

    #[test]
    fn keys_encode_to_the_bytes_a_terminal_expects() {
        let text = |key: rune::Key| {
            let bytes = key_bytes(&KeyEvent {
                key,
                mods: Mods::default(),
            })
            .unwrap();
            String::from_utf8(bytes).unwrap()
        };
        assert_eq!(text(rune::Key::Text("a".into())), "a");
        assert_eq!(text(rune::Key::Text("é".into())), "é");
        assert_eq!(text(rune::Key::Enter), "\r");
        assert_eq!(text(rune::Key::Backspace), "\u{7f}");
        assert_eq!(text(rune::Key::Tab), "\t");
        assert_eq!(text(rune::Key::Escape), "\u{1b}");
        assert_eq!(text(rune::Key::Left), "\u{1b}[D");
        assert_eq!(text(rune::Key::Right), "\u{1b}[C");
        assert_eq!(text(rune::Key::Up), "\u{1b}[A");
        assert_eq!(text(rune::Key::Down), "\u{1b}[B");
        assert_eq!(text(rune::Key::Home), "\u{1b}[H");
        assert_eq!(text(rune::Key::End), "\u{1b}[F");
        assert_eq!(text(rune::Key::PageUp), "\u{1b}[5~");
        assert_eq!(text(rune::Key::PageDown), "\u{1b}[6~");
        // The keys a terminal has no use for are not sent.
        assert!(
            key_bytes(&KeyEvent {
                key: rune::Key::Function(12),
                mods: Mods::default(),
            })
            .is_none()
        );
    }

    #[test]
    fn shift_or_option_enter_is_a_newline_not_a_submit() {
        let enter = |mods: Mods| {
            key_bytes(&KeyEvent {
                key: rune::Key::Enter,
                mods,
            })
            .unwrap()
        };
        assert_eq!(enter(Mods::default()), b"\r");
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        assert_eq!(enter(shift), b"\x1b\r");
        assert_eq!(enter(alt), b"\x1b\r");
    }

    #[test]
    fn ctrl_chords_reach_the_shell_off_macos() {
        // Linux and Windows: Rune sets `cmd` with Ctrl (no logo key) and
        // reports Ctrl+letter as `Command(letter)`.
        let ctrl = |key: rune::Key, shift: bool| {
            key_bytes(&KeyEvent {
                key,
                mods: Mods {
                    ctrl: true,
                    cmd: true,
                    shift,
                    ..Mods::default()
                },
            })
        };
        assert_eq!(ctrl(rune::Key::Command('c'), false), Some(vec![0x03]));
        assert_eq!(ctrl(rune::Key::Command('d'), false), Some(vec![0x04]));
        assert_eq!(ctrl(rune::Key::Command('r'), false), Some(vec![0x12]));
        assert_eq!(ctrl(rune::Key::Command('l'), false), Some(vec![0x0c]));
        assert_eq!(ctrl(rune::Key::Command('['), false), Some(vec![0x1b]));
        assert_eq!(ctrl(rune::Key::Command('/'), false), Some(vec![0x1f]));
        assert_eq!(ctrl(rune::Key::Text(" ".into()), false), Some(vec![0x00]));
        assert_eq!(ctrl(rune::Key::Command('a'), true), Some(vec![0x01]));
        assert_eq!(
            ctrl(rune::Key::Left, false),
            Some(b"\x1b[1;5D".to_vec()),
            "Ctrl+Left keeps xterm's modifier"
        );
        // macOS ⌘ (the logo key) stays the app's.
        let cmd_c = key_bytes(&KeyEvent {
            key: rune::Key::Command('c'),
            mods: Mods {
                cmd: true,
                logo: true,
                ..Mods::default()
            },
        });
        assert_eq!(cmd_c, None);
    }

    #[test]
    fn modified_keys_encode_like_a_mac_terminal() {
        let send = |key: rune::Key, shift, alt, ctrl, cmd| {
            let mods = Mods {
                shift,
                alt,
                ctrl,
                cmd,
                logo: cmd,
            };
            key_bytes(&KeyEvent { key, mods }).map(|b| String::from_utf8(b).unwrap())
        };
        use rune::Key::*;
        // Shift+Tab is back-tab.
        assert_eq!(send(Tab, true, false, false, false).unwrap(), "\u{1b}[Z");
        // ⌘←/⌘→/⌘⌫ are line start / end / kill; other ⌘ keys stay the app's.
        assert_eq!(send(Left, false, false, false, true).unwrap(), "\u{1}");
        assert_eq!(send(Right, false, false, false, true).unwrap(), "\u{5}");
        assert_eq!(
            send(Backspace, false, false, false, true).unwrap(),
            "\u{15}"
        );
        assert_eq!(send(Up, false, false, false, true), None);
        assert_eq!(send(Command('c'), false, false, false, true), None);
        // ⌥←/⌥→/⌥⌫ are word moves and word delete.
        assert_eq!(send(Left, false, true, false, false).unwrap(), "\u{1b}b");
        assert_eq!(send(Right, false, true, false, false).unwrap(), "\u{1b}f");
        assert_eq!(
            send(Backspace, false, true, false, false).unwrap(),
            "\u{1b}\u{7f}"
        );
        // Other modified navigation keys carry xterm's modifier parameter.
        assert_eq!(
            send(Right, true, false, false, false).unwrap(),
            "\u{1b}[1;2C"
        );
        assert_eq!(
            send(Left, false, false, true, false).unwrap(),
            "\u{1b}[1;5D"
        );
        assert_eq!(
            send(Delete, false, false, true, false).unwrap(),
            "\u{1b}[3;5~"
        );
        // Ctrl+punctuation control bytes.
        assert_eq!(
            send(Text("[".into()), false, false, true, false).unwrap(),
            "\u{1b}"
        );
        assert_eq!(
            send(Text(" ".into()), false, false, true, false).unwrap(),
            "\0"
        );
    }

    #[test]
    fn ctrl_letters_are_control_bytes() {
        let bytes = key_bytes(&KeyEvent {
            key: rune::Key::Text("c".into()),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        })
        .unwrap();
        assert_eq!(bytes, vec![0x03]);
        // Shift+Ctrl is still the control byte.
        let bytes = key_bytes(&KeyEvent {
            key: rune::Key::Text("C".into()),
            mods: Mods {
                ctrl: true,
                shift: true,
                ..Mods::default()
            },
        })
        .unwrap();
        assert_eq!(bytes, vec![0x03]);
    }
}
