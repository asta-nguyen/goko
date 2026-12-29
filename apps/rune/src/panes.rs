//! Terminal pane splits: the recursive binary layout every workspace tab
//! owns, the close lifecycle the daemon drives, and the per-pane terminal
//! attachments.
//!
//! Ported from the desktop's `stores/ui.ts` pane tree and
//! `TerminalWorkspace.tsx`'s `ResizableSplit`/close flow, in Rune's compact
//! idiom: one `term::Terminal` per visible pane, fed and rendered by the
//! same poll the single terminal used. The daemon still owns every
//! process — a pane close stops (force) then deletes, with the error kept
//! on the pane until Retry, exactly like the desktop.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::term::{SelectionType, Side};
use protocol::session::SessionId;
use rune::{Color, El, Phase, TextStyle, Tx, col, el, row};
use serde::{Deserialize, Serialize};

use crate::State;
use crate::data::SessionState;
use crate::editor::backend::{self, Job, Req};
use crate::editor::find::FindState;
use crate::sessions::{self, Pending, SessionLaunch};
use crate::sidebar::{self, RowTarget};
use crate::term;
use crate::theme::{self, Ink};

/// The smallest a pane may be along either axis, in points — the desktop's
/// `MIN_PANE_SIZE`. A split too small for both minimums recentres at 50/50.
pub const MIN_PANE_PX: f32 = 180.0;
/// The draggable separator's thickness, in points.
pub const SPLITTER_PX: f32 = 8.0;
/// Arrow-key ratio step; PageUp/PageDown step ten of these (the slider's
/// `on_step` deltas).
const KEY_STEP: f32 = 0.025;
/// The stored ratio's clamp — the desktop's `setSplitRatio` bounds.
const RATIO_MIN: f32 = 0.05;
const RATIO_MAX: f32 = 0.95;
/// How long a closing pane's stop may hang before Force kill shows — the
/// desktop's five-second window.
const FORCE_KILL_AFTER_MS: i64 = sessions::FORCE_KILL_AFTER_MS;
/// The host inset around each pane's line grid — the same 8 px the single
/// terminal used.
const PANE_PAD: f32 = 8.0;
/// How often a session that keeps printing has its find matches searched
/// again: the whole retained grid is read each time.
const FIND_EVERY: Duration = Duration::from_millis(250);
/// The find query's font, as the editor's find bar sets it.
const FIND_FONT: TextStyle = TextStyle::new(12.0, 400.0).mono();

/// Which way a split arranges its panes: `SideBySide` is a row (left |
/// right), `Stacked` a column (top / bottom).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Direction {
    SideBySide,
    Stacked,
}

/// One pane: the session it shows and where its close stands.
#[derive(Clone, Debug)]
pub struct Pane {
    pub id: String,
    /// The session key (`data::SessionInfo::id`) this pane renders.
    pub session: String,
    /// When the close began; `None` while the pane is open.
    pub closing_at: Option<i64>,
    /// When the close's stop was issued — the force-kill window counts
    /// from it.
    pub stop_requested_at: Option<i64>,
    /// The last close failure, shown on the pane until Retry.
    pub close_error: Option<String>,
}

/// A close that would stop a live session, awaiting confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseConfirm {
    Tab { tab: String },
    Session { key: String },
}

/// A binary split: `first` takes `ratio` of the space, `second` the rest,
/// with the separator between them.
#[derive(Clone, Debug)]
pub struct Split {
    pub id: String,
    pub direction: Direction,
    /// The first child's share of the space along the split's axis.
    pub ratio: f32,
    pub first: Box<Layout>,
    pub second: Box<Layout>,
}

/// A tab's content: one pane, or a tree of splits down to panes.
#[derive(Clone, Debug)]
pub enum Layout {
    Pane(Pane),
    Split(Split),
}

/// One workspace tab: its title, its pane tree and the pane the selection,
/// controls strip and keyboard point at. The tab id is its own — a split
/// tab has several sessions, so "the tab's session" does not exist.
#[derive(Clone, Debug)]
pub struct Tab {
    pub id: String,
    pub title: String,
    pub layout: Layout,
    /// The focused pane's id.
    pub active_pane: String,
    /// Every pane is closing — set by the tab's close button.
    pub closing: bool,
}

/// Where a `session.create` reply lands once it arrives.
#[derive(Clone, Debug)]
pub enum Placement {
    /// Its own tab, selected.
    Tab,
    /// A new pane splitting `pane` inside tab `tab`, along `direction`.
    /// A tab or pane that moved while the create flew falls back to a
    /// fresh tab — the desktop's `splitPane` does the same.
    Split {
        tab: String,
        pane: String,
        direction: Direction,
    },
    /// Replace an ended session without moving its tab or pane.
    Resume { session: String },
}

/// One pane's live terminal: the grid, its rendered rows and the size the
/// daemon's PTY was last told.
pub struct Attachment {
    pub term: term::Terminal,
    pub lines: Vec<term::TermLine>,
    /// The rows' links, recomputed with `lines` — `pane_cell` draws both.
    pub links: Vec<Vec<(std::ops::Range<usize>, String)>>,
    /// The grid size measured from the pane's rect.
    pub cols: usize,
    pub rows: usize,
    /// The size the daemon's PTY was last told about.
    pub pty: (usize, usize),
    /// The find bar (`⌘F`): query, matches into `found`, the current match.
    pub find: FindState,
    /// The text `find`'s matches index and the grid revision it was taken at.
    found: Option<(term::Haystack, u64)>,
    /// When `found` was taken: a session that keeps printing is searched again
    /// at most every [`FIND_EVERY`].
    found_at: Option<Instant>,
    /// The find matches on each row, parallel to `lines`.
    pub marks: Vec<Vec<term::Mark>>,
    /// The grid rows last drawn from `lines`: an unchanged row is drawn again
    /// as the same row, keeping its shaped text and paint.
    pub grid: std::cell::RefCell<term::GridCache>,
}

impl Attachment {
    pub fn new(term: term::Terminal, cols: usize, rows: usize) -> Attachment {
        Attachment {
            term,
            lines: Vec::new(),
            links: Vec::new(),
            cols,
            rows,
            pty: (0, 0),
            find: FindState::new(),
            found: None,
            found_at: None,
            marks: Vec::new(),
            grid: Default::default(),
        }
    }

    /// Swap in freshly rendered rows, their links and the find marks — what
    /// `pane_cell` draws, kept consistent by construction.
    pub fn set_lines(&mut self, lines: &[term::TermLine], session: &str) {
        self.lines = lines.to_vec();
        self.links = term::row_links(&self.lines, session);
        self.marks = self.marks_for_rows();
    }

    /// Whether `found` still describes the grid. Matches of an older grid
    /// point at the wrong cells, so they are never drawn or followed.
    fn fresh(&self) -> bool {
        self.found
            .as_ref()
            .is_some_and(|(_, rev)| *rev == self.term.revision())
    }

    /// Search everything the grid retains for the query and redraw the marks.
    pub fn search(&mut self) {
        let hay = self.term.haystack();
        self.find.refresh(&hay.text);
        self.found = Some((hay, self.term.revision()));
        self.found_at = Some(Instant::now());
        self.marks = self.marks_for_rows();
    }

    /// Search again for a new query or toggle, and start at the newest match
    /// on or above the bottom row shown — the output just printed — rather
    /// than at the oldest line of the history.
    pub fn search_from_newest(&mut self) {
        let hay = self.term.haystack();
        let offset = self.term.display_offset() as i32;
        let rows = (self.lines.len() as i32).max(1);
        let bottom = hay.span(-offset, rows - 1 - offset).end;
        self.find.refresh_newest(&hay.text, bottom);
        self.found = Some((hay, self.term.revision()));
        self.found_at = Some(Instant::now());
        self.marks = self.marks_for_rows();
    }

    /// How long until the matches of a changed grid may be searched again:
    /// `None` when nothing is stale, zero when a search is due now.
    pub fn search_wait(&self) -> Option<Duration> {
        if !self.find.open || self.find.query.text.is_empty() || self.fresh() {
            return None;
        }
        Some(
            self.found_at
                .map_or(Duration::ZERO, |at| FIND_EVERY.saturating_sub(at.elapsed())),
        )
    }

    /// Hide the find bar and its marks; the query stays for the next `⌘F`.
    pub fn close_find(&mut self) {
        self.find.close();
        self.find.query.focused = false;
        // The retained text can be a megabyte; the next `⌘F` takes it again.
        self.found = None;
        self.marks = self.marks_for_rows();
    }

    /// Step to the next or previous match and scroll it into view.
    pub fn step(&mut self, forward: bool, ink: &Ink, session: &str) {
        if !self.fresh() {
            self.search();
        }
        if forward {
            self.find.next();
        } else {
            self.find.prev();
        }
        self.show_active(ink, session);
    }

    /// Scroll the current match on screen and redraw the rows with it marked.
    pub fn show_active(&mut self, ink: &Ink, session: &str) {
        if self.fresh()
            && let Some((hay, _)) = &self.found
            && let Some(range) = self.find.active_range()
            && let Some(&(line, ..)) = self.term.match_cells(hay, range).first()
        {
            self.term.reveal(line);
        }
        let lines = self.term.lines(ink).to_vec();
        self.set_lines(&lines, session);
    }

    /// The matches on the rows now shown: the grid line `l` is on row
    /// `l + display_offset`.
    fn marks_for_rows(&self) -> Vec<Vec<term::Mark>> {
        let mut marks = vec![Vec::new(); self.lines.len()];
        let Some((hay, _)) = self.found.as_ref().filter(|_| self.fresh()) else {
            return marks;
        };
        if !self.find.open {
            return marks;
        }
        let offset = self.term.display_offset() as i32;
        let shown = hay.span(-offset, self.lines.len() as i32 - 1 - offset);
        let from = self.find.matches.partition_point(|m| m.end <= shown.start);
        for (i, range) in self.find.matches.iter().enumerate().skip(from) {
            if range.start >= shown.end {
                break;
            }
            let current = self.find.active == Some(i);
            for (line, start, end) in self.term.match_cells(hay, range.clone()) {
                if let Some(row) = usize::try_from(line + offset)
                    .ok()
                    .and_then(|row| marks.get_mut(row))
                {
                    row.push(term::Mark {
                        start,
                        end,
                        current,
                    });
                }
            }
        }
        marks
    }
}

// ---------------------------------------------------------------------------
// The layout tree — ports of stores/ui.ts's pane helpers.
// ---------------------------------------------------------------------------

/// Where a pane and its terminal grid were laid out, in window points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaneRects {
    pub pane: Option<[f32; 4]>,
    pub grid: Option<[f32; 4]>,
}

impl PaneRects {
    /// The grid's first cell's top-left corner in the pane's own points, as
    /// laid out. `None` before both were measured.
    fn grid_origin(&self) -> Option<(f32, f32)> {
        let (pane, grid) = (self.pane?, self.grid?);
        Some((grid[0] - pane[0], grid[1] - pane[1]))
    }
}

/// A pointer over a pane as a fractional (row, column) of its grid.
///
/// The grid is one element whose rows are `line_h` apart from its top and
/// whose columns are `cell_w` apart from its left, so the cell is counted from
/// its laid-out rect. With the pointer's window point (`window`) that rect is
/// used as it is, in window points: a pane-local point set against the pane's
/// laid-out rect put the press a row low on macOS. Without a window point (a
/// wheel turn) or before the grid was laid out, the local point is used: the
/// grid's laid-out place in the pane when known, else the padding.
fn grid_at(
    rects: Option<&PaneRects>,
    x: f32,
    y: f32,
    window: Option<[f32; 2]>,
    cell_w: f32,
    line_h: f32,
) -> (f32, f32) {
    let (cell_w, line_h) = (cell_w.max(1.0), line_h.max(1.0));
    if let (Some([wx, wy]), Some(grid)) = (window, rects.and_then(|r| r.grid)) {
        return ((wy - grid[1]) / line_h, (wx - grid[0]) / cell_w);
    }
    let (left, top) = rects
        .and_then(PaneRects::grid_origin)
        .unwrap_or((PANE_PAD, PANE_PAD));
    ((y - top) / line_h, (x - left) / cell_w)
}

/// A drag that moved less than this is a click.
fn drag_moved(d: &rune::Drag) -> bool {
    d.dx.abs() >= 4.0 || d.dy.abs() >= 4.0
}

/// The settings key the open tabs' layout is stored under.
pub const TABS_KEY: &str = "rune.tabs";
pub const TABS_SAVE_RETRY_SECS: f64 = 1.0;

/// A tab as saved: its title and the shape of its panes.
#[derive(Serialize, Deserialize)]
struct SavedTab {
    title: String,
    shape: Shape,
}

/// A layout reduced to what survives a restart: the split directions and
/// which session each pane shows.
#[derive(Serialize, Deserialize)]
enum Shape {
    Pane(String),
    Split(Direction, Box<Shape>, Box<Shape>),
}

impl Shape {
    fn of(layout: &Layout) -> Shape {
        match layout {
            Layout::Pane(pane) => Shape::Pane(pane.session.clone()),
            Layout::Split(split) => Shape::Split(
                split.direction,
                Box::new(Shape::of(&split.first)),
                Box::new(Shape::of(&split.second)),
            ),
        }
    }

    /// The layout again at 50/50, keeping only panes whose session `alive`
    /// accepts; `None` when none does.
    fn into_layout(self, alive: &dyn Fn(&str) -> bool) -> Option<Layout> {
        match self {
            Shape::Pane(key) => alive(&key).then(|| Layout::Pane(new_pane(&key))),
            Shape::Split(direction, first, second) => {
                match (first.into_layout(alive), second.into_layout(alive)) {
                    (Some(first), Some(second)) => Some(Layout::Split(Split {
                        id: split_id(&collect_panes(&second)[0].id),
                        direction,
                        ratio: 0.5,
                        first: Box::new(first),
                        second: Box::new(second),
                    })),
                    (one, other) => one.or(other),
                }
            }
        }
    }
}

pub fn pane_id(key: &str) -> String {
    format!("pane-{key}")
}

fn tab_id(key: &str) -> String {
    format!("tab-{key}")
}

fn split_id(added_pane: &str) -> String {
    format!("split-{added_pane}")
}

fn new_pane(session: &str) -> Pane {
    Pane {
        id: pane_id(session),
        session: session.to_string(),
        closing_at: None,
        stop_requested_at: None,
        close_error: None,
    }
}

/// Every pane in the layout, in tree order.
pub fn collect_panes(layout: &Layout) -> Vec<&Pane> {
    match layout {
        Layout::Pane(pane) => vec![pane],
        Layout::Split(split) => {
            let mut out = collect_panes(&split.first);
            out.extend(collect_panes(&split.second));
            out
        }
    }
}

/// The pane `id` names, wherever it sits in the tree.
pub fn pane_by_id<'a>(layout: &'a Layout, id: &str) -> Option<&'a Pane> {
    match layout {
        Layout::Pane(pane) => (pane.id == id).then_some(pane),
        Layout::Split(split) => {
            pane_by_id(&split.first, id).or_else(|| pane_by_id(&split.second, id))
        }
    }
}

/// The pane showing `session`, wherever it sits in the tree.
fn pane_by_session<'a>(layout: &'a Layout, session: &str) -> Option<&'a Pane> {
    match layout {
        Layout::Pane(pane) => (pane.session == session).then_some(pane),
        Layout::Split(split) => pane_by_session(&split.first, session)
            .or_else(|| pane_by_session(&split.second, session)),
    }
}

/// Whether `session` already has a pane in the layout — a session never
/// sits in two panes (the desktop's `sessionLocation` guard).
pub fn layout_has_session(layout: &Layout, session: &str) -> bool {
    pane_by_session(layout, session).is_some()
}

/// `splitPane`'s tree rewrite: the named pane becomes a 50/50 split with
/// the new session's pane second. `None` when the pane is missing or
/// already closing — a closing pane takes no new neighbour.
pub fn split_layout(
    layout: &Layout,
    pane: &str,
    direction: Direction,
    session: &str,
) -> Option<Layout> {
    match layout {
        Layout::Pane(p) => {
            if p.id != pane || p.closing_at.is_some() {
                return None;
            }
            let added = new_pane(session);
            Some(Layout::Split(Split {
                id: split_id(&added.id),
                direction,
                ratio: 0.5,
                first: Box::new(layout.clone()),
                second: Box::new(Layout::Pane(added)),
            }))
        }
        Layout::Split(s) => {
            if let Some(first) = split_layout(&s.first, pane, direction, session) {
                return Some(Layout::Split(Split {
                    id: s.id.clone(),
                    direction: s.direction,
                    ratio: s.ratio,
                    first: Box::new(first),
                    second: s.second.clone(),
                }));
            }
            split_layout(&s.second, pane, direction, session).map(|second| {
                Layout::Split(Split {
                    id: s.id.clone(),
                    direction: s.direction,
                    ratio: s.ratio,
                    first: s.first.clone(),
                    second: Box::new(second),
                })
            })
        }
    }
}

/// `removePane`: drop the session's pane; an emptied side collapses the
/// split into its sibling. `None` when nothing is left.
pub fn remove_pane(layout: &Layout, session: &str) -> Option<Layout> {
    match layout {
        Layout::Pane(p) => (p.session != session).then(|| layout.clone()),
        Layout::Split(s) => {
            let first = remove_pane(&s.first, session);
            let second = remove_pane(&s.second, session);
            match (first, second) {
                (None, second) => second,
                (first, None) => first,
                (Some(f), Some(snd)) => Some(Layout::Split(Split {
                    id: s.id.clone(),
                    direction: s.direction,
                    ratio: s.ratio,
                    first: Box::new(f),
                    second: Box::new(snd),
                })),
            }
        }
    }
}

/// The space a layout needs along one axis, in points — the desktop's
/// `minimumDimension`: a pane is `MIN_PANE_PX`, a split adds its
/// separator along its own axis and takes the larger child across it.
fn minimum_dimension(layout: &Layout, width_axis: bool) -> f32 {
    match layout {
        Layout::Pane(_) => MIN_PANE_PX,
        Layout::Split(s) => {
            let first = minimum_dimension(&s.first, width_axis);
            let second = minimum_dimension(&s.second, width_axis);
            let split_along = (s.direction == Direction::SideBySide) == width_axis;
            if split_along {
                first + SPLITTER_PX + second
            } else {
                first.max(second)
            }
        }
    }
}

/// The ratio range keeping both sides at their minimum inside `size`
/// points along the split's axis — the desktop's `ResizableSplit` bounds.
/// A split too small for both minimums recentres at 50/50.
fn ratio_bounds(first: &Layout, second: &Layout, direction: Direction, size: f32) -> (f32, f32) {
    let width_axis = direction == Direction::SideBySide;
    let available = (size - SPLITTER_PX).max(1.0);
    let min = minimum_dimension(first, width_axis) / available;
    let max = 1.0 - minimum_dimension(second, width_axis) / available;
    if min <= max { (min, max) } else { (0.5, 0.5) }
}

/// `f` on every pane showing `session`, across all tabs. Returns whether a
/// pane was found.
fn each_pane_mut(tabs: &mut [Tab], session: &str, f: &mut impl FnMut(&mut Pane)) -> bool {
    fn walk(layout: &mut Layout, session: &str, f: &mut impl FnMut(&mut Pane)) -> bool {
        match layout {
            Layout::Pane(pane) => {
                if pane.session == session {
                    f(pane);
                    true
                } else {
                    false
                }
            }
            Layout::Split(split) => {
                walk(&mut split.first, session, f) || walk(&mut split.second, session, f)
            }
        }
    }
    tabs.iter_mut().any(|tab| walk(&mut tab.layout, session, f))
}

fn find_split<'a>(layout: &'a Layout, id: &str) -> Option<&'a Split> {
    match layout {
        Layout::Pane(_) => None,
        Layout::Split(split) => {
            if split.id == id {
                Some(split)
            } else {
                find_split(&split.first, id).or_else(|| find_split(&split.second, id))
            }
        }
    }
}

fn find_split_mut<'a>(layout: &'a mut Layout, id: &str) -> Option<&'a mut Split> {
    match layout {
        Layout::Pane(_) => None,
        Layout::Split(split) => {
            if split.id == id {
                Some(split)
            } else {
                find_split_mut(&mut split.first, id)
                    .or_else(|| find_split_mut(&mut split.second, id))
            }
        }
    }
}

fn mark_layout_closing(layout: &mut Layout, now: i64) {
    match layout {
        Layout::Pane(pane) => {
            if pane.closing_at.is_none() {
                pane.closing_at = Some(now);
            }
            pane.stop_requested_at = None;
            pane.close_error = None;
        }
        Layout::Split(split) => {
            mark_layout_closing(&mut split.first, now);
            mark_layout_closing(&mut split.second, now);
        }
    }
}

// ---------------------------------------------------------------------------
// State: tabs, panes, placement, focus and the close lifecycle.
// ---------------------------------------------------------------------------

/// What a closing pane asks the daemon for next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CloseStep {
    /// A live session: stop it (force), then delete once it exits.
    Stop,
    /// An exited/failed session: delete it.
    Delete,
    /// The daemon's list lost it: drop every local trace, nothing to ask.
    Drop,
}

impl State {
    /// Whether a tab shows in the tab bar. With the active project in the
    /// selected workspace: that project's tabs only. Otherwise, show only
    /// the workspace's standalone terminals. A pane whose session has not
    /// arrived yet counts as here.
    fn tab_in_active_project(&self, tab: &Tab) -> bool {
        let active = self.active_project_in_view();
        collect_panes(&tab.layout).iter().all(|pane| {
            let Some(view) = self.session_by_key(&pane.session) else {
                return true;
            };
            match active {
                Some(project_id) => {
                    view.meta
                        .as_ref()
                        .and_then(|meta| meta.project_id.as_deref())
                        == Some(project_id)
                }
                None => self.loose_in_selected_workspace(view),
            }
        })
    }

    pub fn visible_tabs(&self) -> impl Iterator<Item = (usize, &Tab)> {
        self.open_tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| self.tab_in_active_project(tab))
    }

    /// The tab `active_tab` points at, when there is one.
    fn current_tab(&self) -> Option<&Tab> {
        self.open_tabs
            .get(self.active_tab)
            .filter(|tab| self.tab_in_active_project(tab))
    }

    /// The pane the tab's selection, controls strip and keyboard point at.
    pub fn focused_pane(tab: &Tab) -> Option<&Pane> {
        pane_by_id(&tab.layout, &tab.active_pane)
    }

    /// The daemon session the keyboard writes to: the focused pane's
    /// session of the active tab — never "the tab's session", a split tab
    /// has several.
    pub fn focused_terminal_session(&self) -> Option<SessionId> {
        let tab = self.current_tab()?;
        let pane = Self::focused_pane(tab)?;
        self.session_id(&pane.session)
    }

    /// The key of the focused pane's session — also its attachment's key.
    fn focused_pane_key(&self) -> Option<String> {
        let pane = Self::focused_pane(self.current_tab()?)?;
        Some(pane.session.clone())
    }

    /// `⌘F` in the Terminal view: show the focused pane's find bar and move
    /// the keyboard into its query. `false` when the pane has no live terminal.
    pub fn open_terminal_find(&mut self) -> bool {
        let Some(att) = self
            .focused_pane_key()
            .and_then(|key| self.attachments.get_mut(&key))
        else {
            return false;
        };
        att.find.open_panel();
        att.find.query.focused = true;
        let n = att.find.query.text.len();
        att.find.query.set_selection(0, n);
        att.search_from_newest();
        true
    }

    /// Hide `key`'s find bar and give the keyboard back to the shell. The query
    /// and the matches stay for the next `⌘F`.
    pub fn close_terminal_find(&mut self, key: &str, tx: &mut Tx) {
        if let Some(att) = self.attachments.get_mut(key) {
            att.close_find();
        }
        tx.blur();
    }

    /// Whether the focused pane's find bar holds the keyboard, so typing edits
    /// the query and does not reach the shell.
    pub fn terminal_find_focused(&self) -> bool {
        self.focused_pane_key()
            .and_then(|key| self.attachments.get(&key))
            .is_some_and(|att| att.find.open && att.find.query.focused)
    }

    /// Run `f` on `key`'s attachment with the palette its rows are drawn in.
    fn with_attachment(&mut self, key: &str, f: impl FnOnce(&mut Attachment, &Ink)) {
        let ink = self.ink;
        if let Some(att) = self.attachments.get_mut(key) {
            f(att, &ink);
        }
    }

    /// Type `bytes` into a live session, from the keyboard or a file drop.
    /// An exited session takes nothing; a live one first returns to the
    /// live screen, so typing never lands on the history being read.
    pub fn type_into_terminal(&mut self, session: SessionId, bytes: &[u8]) -> bool {
        let live = self
            .data
            .sessions
            .iter()
            .any(|view| view.info.session_id == session && view.info.state.live());
        if !live {
            return false;
        }
        for att in self.attachments.values_mut() {
            if att.term.session == session {
                att.term.scroll_to_bottom();
                att.term.typed();
            }
        }
        self.write_terminal(session, bytes);
        true
    }

    /// A drag in a pane that is not the program's: it selects. The first press
    /// starts a selection (a double click a word, a triple click a line), moving
    /// extends it, and past the pane's top or bottom edge the view scrolls on a
    /// repeat while the press is held. Releasing copies what is selected; a
    /// release that never moved is a click, reported to a program that captures
    /// the mouse (`captured`) instead.
    fn pane_select(
        &mut self,
        key: &str,
        d: &rune::Drag,
        tx: &mut Tx,
        captured: bool,
        cell_w: f32,
        line_h: f32,
    ) {
        let ink = self.ink;
        // A click that lands and lifts on a link opens it; a drag still selects.
        let link = if d.phase == Phase::Up && !d.cancelled() && d.clicks <= 1 && !drag_moved(d) {
            self.terminal_link_under(key, [d.x, d.y], Some(d.window), cell_w, line_h)
        } else {
            None
        };
        let Some(att) = self.attachments.get_mut(key) else {
            return;
        };
        let (cols, rows) = att.term.size();
        let (row_f, col_f) = grid_at(
            self.pane_rects.get(key),
            d.x,
            d.y,
            Some(d.window),
            cell_w,
            line_h,
        );
        if d.phase == Phase::Down && crate::trace::enabled() {
            let rects = self.pane_rects.get(key);
            let local = grid_at(rects, d.x, d.y, None, cell_w, line_h);
            let text = att
                .lines
                .get(row_f.max(0.0) as usize)
                .map(|line| line.text().trim_end().to_string())
                .unwrap_or_default();
            crate::trace::trace(&format!(
                "press local=({:.1},{:.1}) window=({:.1},{:.1}) pane={:?} grid={:?} \
                 row,col={row_f:.2},{col_f:.2} by-local={:.2},{:.2} cell={cell_w}x{line_h} row-text={text:?}",
                d.x,
                d.y,
                d.window[0],
                d.window[1],
                rects.and_then(|r| r.pane),
                rects.and_then(|r| r.grid),
                local.0,
                local.1,
            ));
        }
        let col_f = col_f.max(0.0);
        let col = (col_f as usize).min(cols.saturating_sub(1));
        let side = if col_f.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let row = (row_f.max(0.0) as usize).min(rows.saturating_sub(1));
        let mut click = None;
        match d.phase {
            Phase::Down => {
                let kind = match d.clicks {
                    0 | 1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                att.term.select_start(kind, row, col, side);
            }
            Phase::Move => {
                // Past an edge the view scrolls, faster the farther out the pointer is.
                let past = if row_f < 0.0 {
                    -row_f
                } else {
                    row_f - rows as f32 + 1.0
                };
                if past > 0.0 {
                    let lines = past.ceil().clamp(1.0, 5.0) as i32;
                    att.term.scroll_by(if row_f < 0.0 { lines } else { -lines });
                    // Draw the rows the scroll brought in before the end is
                    // placed on them, so the end lands on what is shown.
                    att.term.lines(&ink);
                    tx.drag_repeat_after(Duration::from_millis(50));
                }
                att.term.select_update(row, col, side);
            }
            Phase::Up => {
                let moved = drag_moved(d);
                // A cancelled drag selects nothing, and a click on a link opens
                // it rather than selecting.
                if d.cancelled() || link.is_some() {
                    att.term.select_clear();
                } else if captured && d.clicks <= 1 && !moved {
                    att.term.select_clear();
                    click = Some((d.x, d.y, d.window));
                } else if let Some(text) = att.term.selection_text() {
                    tx.copy(text);
                    self.notice = Some("Copied to clipboard".into());
                }
            }
        }
        // Draw the new highlight now, not on the next poll.
        let Some(att) = self.attachments.get_mut(key) else {
            return;
        };
        let lines = att.term.lines(&ink);
        if att.lines.as_slice() != lines {
            let lines = lines.to_vec();
            att.set_lines(&lines, key);
        }
        if let Some((x, y, window)) = click {
            for kind in [term::MouseKind::Press(0), term::MouseKind::Release(0)] {
                self.pane_mouse(key, kind, [x, y], Some(window), cell_w, line_h);
            }
        }
        if let Some(id) = link {
            self.open_terminal_link(&id, tx);
        }
    }

    /// The id of the terminal link under a pointer over pane `key`, if any.
    fn terminal_link_under(
        &self,
        key: &str,
        [x, y]: [f32; 2],
        window: Option<[f32; 2]>,
        cell_w: f32,
        line_h: f32,
    ) -> Option<String> {
        let att = self.attachments.get(key)?;
        let (row_f, col_f) = grid_at(self.pane_rects.get(key), x, y, window, cell_w, line_h);
        if row_f < 0.0 || col_f < 0.0 {
            return None;
        }
        let (row, col) = (row_f as usize, col_f as usize);
        let (line, links) = (att.lines.get(row)?, att.links.get(row)?);
        term::link_at(line, links, col).map(|(_, id)| id.clone())
    }

    /// The pointer moved over pane `key`: underline the link under it, in
    /// every row the link covers, or none.
    pub fn hover_terminal_link(
        &mut self,
        key: &str,
        point: [f32; 2],
        window: Option<[f32; 2]>,
        cell_w: f32,
        line_h: f32,
    ) {
        let hover = self
            .terminal_link_under(key, point, window, cell_w, line_h)
            .map(|id| (key.to_string(), id));
        if self.term_link_hover != hover {
            self.term_link_hover = hover;
        }
    }

    /// Cmd+C: put the focused pane's selection on the clipboard. `false` when
    /// nothing is selected there.
    pub fn copy_pane_selection(&mut self, tx: &mut Tx) -> bool {
        let Some(key) = self
            .current_tab()
            .and_then(State::focused_pane)
            .map(|pane| pane.session.clone())
        else {
            return false;
        };
        let Some(text) = self
            .attachments
            .get(&key)
            .and_then(|att| att.term.selection_text())
        else {
            return false;
        };
        tx.copy(text);
        self.notice = Some("Copied to clipboard".into());
        true
    }

    /// A pointer event over pane `key`'s cell — press, drag motion, hover
    /// or release — as the mouse-report bytes the program asked for. `x`,
    /// `y` are the pane's own layout points; the cell clamps to the grid.
    /// Nothing is sent while the program has no reporting mode on.
    pub fn pane_mouse(
        &mut self,
        key: &str,
        kind: term::MouseKind,
        [x, y]: [f32; 2],
        window: Option<[f32; 2]>,
        cell_w: f32,
        line_h: f32,
    ) {
        let Some(att) = self.attachments.get(key) else {
            return;
        };
        let (row_f, col_f) = grid_at(self.pane_rects.get(key), x, y, window, cell_w, line_h);
        // The pointer stays on the grid: a drag past its edge reports the edge.
        let on_grid = |at: f32, cells: usize| at.clamp(0.0, (cells.max(1) as f32) - 0.001);
        let at = (on_grid(row_f, att.rows), on_grid(col_f, att.cols));
        // xterm's modifier bits: 4 Shift, 8 Alt, 16 Ctrl.
        let mods = self.editor.modifiers;
        let m = (mods.shift as u8) << 2 | (mods.alt as u8) << 3 | (mods.ctrl as u8) << 4;
        let Some(bytes) = att.term.mouse_at(kind, at, m) else {
            return;
        };
        let session = att.term.session;
        #[cfg(test)]
        self.mouse_sent.push(bytes.clone());
        self.write_terminal(session, &bytes);
    }

    /// A click on a terminal link: a web URL opens in the browser, a local
    /// file URI or path opens as a preview tab, and a path with a line number
    /// in the session's checkout opens in the Editor at that line. Rune only
    /// reports the link when the press began and ended on it, so a drag that
    /// selects still selects.
    pub fn open_terminal_link(&mut self, id: &str, tx: &mut Tx) {
        // A double-click reports the link twice; one open per moment is plenty.
        if self
            .last_link_open
            .as_ref()
            .is_some_and(|(last, at)| last == id && at.elapsed() < Duration::from_millis(700))
        {
            return;
        }
        self.last_link_open = Some((id.to_string(), std::time::Instant::now()));
        let mut parts = id.split('\t');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some("u"), Some(url), ..) if url.starts_with("file://") => {
                crate::file_preview::open_uri(self, url, tx);
            }
            (Some("u"), Some(url), ..) => open_url(url),
            (Some("f"), Some(session), Some(path), line) => {
                let line = line.and_then(|n| n.parse().ok());
                if let Err(notice) = self.open_terminal_file(session, path, line, tx) {
                    self.notice = Some(notice);
                }
            }
            _ => {}
        }
    }

    /// Open `path` (relative to the session's cwd, `~/`, or absolute): at its
    /// line in the Editor when it has one and lies in the session's project
    /// checkout, otherwise as a read-only preview tab.
    fn open_terminal_file(
        &mut self,
        session: &str,
        path: &str,
        line: Option<u64>,
        tx: &mut Tx,
    ) -> Result<(), String> {
        let view = self.session_by_key(session).ok_or("the session is gone")?;
        let cwd = std::path::PathBuf::from(&view.info.cwd);
        let joined = match path.strip_prefix("~/") {
            Some(rest) => {
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest)
            }
            None => cwd.join(path),
        };
        let file = std::fs::canonicalize(&joined)
            .ok()
            .filter(|file| file.is_file())
            .ok_or_else(|| format!("{path}: no such file"))?;
        if crate::editor::media::opens_externally(path) {
            open_url(&file.to_string_lossy());
            return Ok(());
        }
        // A path with a line number inside the session's checkout jumps there in
        // the Editor; every other file opens as a read-only preview tab.
        if line.is_some()
            && let Some((project_id, checkout, rel)) = self.session_checkout_file(session, &file)
        {
            crate::editor::navigation::external_open(self, &project_id, &checkout, &rel, line, tx);
            crate::editor::navigation::navigate(
                self,
                crate::editor::navigation::PendingNav::SetView(crate::View::Editor),
                tx,
            );
            return Ok(());
        }
        crate::file_preview::show(self, file, tx);
        Ok(())
    }

    /// The project, checkout and checkout-relative path of `file` when it lies
    /// inside the checkout the session runs in.
    fn session_checkout_file(
        &self,
        session: &str,
        file: &std::path::Path,
    ) -> Option<(String, String, String)> {
        let view = self.session_by_key(session)?;
        let project_id = view.meta.as_ref()?.project_id.clone()?;
        let project = self
            .editor
            .projects
            .iter()
            .find(|project| project.project.id == project_id)?;
        let list = self
            .editor
            .sidebar_worktrees
            .get(&project_id)
            .and_then(|entry| entry.list.as_ref())
            .filter(|list| list.repo);
        let checkout = list
            .and_then(|list| crate::data::checkout_for_cwd(&list.worktrees, &view.info.cwd))
            .map(str::to_owned)
            .unwrap_or_else(|| project.project.root.clone());
        let rel = std::fs::canonicalize(&checkout).ok().and_then(|root| {
            file.strip_prefix(root)
                .ok()
                .map(|rel| rel.to_string_lossy().into_owned())
        })?;
        Some((project_id, checkout, rel))
    }

    /// A paste into `session`'s terminal, bracketed when its program asked.
    pub fn paste_into_terminal(&mut self, session: SessionId, text: &str) -> bool {
        let bracketed = self
            .attachments
            .values()
            .any(|att| att.term.session == session && att.term.bracketed_paste());
        self.type_into_terminal(session, term::pasted_text(text, bracketed).as_bytes())
    }

    /// A clipboard paste into `session`'s terminal: its text, or the paths of
    /// copied files or of a lone image saved to disk (see
    /// [`term::clipboard_paste_text`]). A failed image save shows a notice.
    pub fn paste_clipboard_into_terminal(
        &mut self,
        session: SessionId,
        content: &rune::ClipboardContent,
    ) -> bool {
        match term::clipboard_paste_text(content, term::save_pasted_image) {
            Ok(Some(text)) => self.paste_into_terminal(session, &text),
            Ok(None) => false,
            Err(err) => {
                self.notice = Some(format!("Could not save the pasted image: {err}"));
                false
            }
        }
    }

    /// Files dropped on a pane: focus it and type their escaped paths.
    pub fn drop_files(&mut self, tab: &str, pane: &str, key: &str, files: &[std::path::PathBuf]) {
        self.focus_pane(tab, pane);
        if let Some(session) = self.session_id(key) {
            self.type_into_terminal(session, term::dropped_paths_text(files).as_bytes());
        }
    }

    /// The focused pane's session key, for controls and close actions.
    pub fn focused_session_key(&self) -> Option<String> {
        let tab = self.current_tab()?;
        Self::focused_pane(tab).map(|pane| pane.session.clone())
    }

    /// Whether `key`'s session already sits in a pane — placement guards
    /// against a session landing twice.
    pub fn session_placed(&self, key: &str) -> bool {
        self.open_tabs
            .iter()
            .any(|tab| layout_has_session(&tab.layout, key))
    }

    /// Place a created session. A split whose target vanished opens a new
    /// tab; a resume never opens a tab if its target vanished.
    pub fn place_session(&mut self, key: &str, title: &str, placement: Placement) -> bool {
        match placement {
            Placement::Tab => {
                if self.session_placed(key) {
                    if self
                        .visible_tabs()
                        .any(|(_, tab)| layout_has_session(&tab.layout, key))
                    {
                        self.focus_session_tab(key);
                    }
                } else {
                    self.push_session_tab(key, title);
                }
            }
            Placement::Split {
                tab,
                pane,
                direction,
            } => {
                let placed = self
                    .open_tabs
                    .iter()
                    .position(|t| t.id == tab)
                    .and_then(|index| {
                        let layout =
                            split_layout(&self.open_tabs[index].layout, &pane, direction, key)?;
                        let new_pane = pane_id(key);
                        let tab = &mut self.open_tabs[index];
                        tab.layout = layout;
                        tab.active_pane = new_pane;
                        Some(())
                    })
                    .is_some();
                if !placed {
                    self.push_session_tab(key, title);
                }
            }
            Placement::Resume { session } => {
                if !self.can_resume_pane(&session)
                    || !each_pane_mut(&mut self.open_tabs, &session, &mut |pane| {
                        pane.session = key.to_owned();
                    })
                {
                    return false;
                }
                // The pane kept its identity and geometry, so Rune may not
                // report a new measurement when the PTY changes.
                if let Some(grid) = self.pane_grids.remove(&session) {
                    self.pane_grids.insert(key.to_owned(), grid);
                }
                if let Some(rects) = self.pane_rects.remove(&session) {
                    self.pane_rects.insert(key.to_owned(), rects);
                }
            }
        }
        self.sync_selection();
        true
    }

    /// Whether the source pane is still open and available for Resume.
    pub fn can_resume_pane(&self, key: &str) -> bool {
        self.open_tabs
            .iter()
            .find_map(|tab| pane_by_session(&tab.layout, key))
            .is_some_and(|pane| pane.closing_at.is_none())
    }

    /// Open `key`'s session in a fresh tab and make it active.
    fn push_session_tab(&mut self, key: &str, title: &str) {
        self.open_tabs.push(Tab {
            id: tab_id(key),
            title: title.to_string(),
            layout: Layout::Pane(new_pane(key)),
            active_pane: pane_id(key),
            closing: false,
        });
        self.active_tab = self.open_tabs.len() - 1;
    }

    /// Update a tab's title when its session is renamed.
    pub fn rename_session_tab(&mut self, session_key: &str, new_title: &str) {
        for tab in &mut self.open_tabs {
            if layout_has_session(&tab.layout, session_key) {
                tab.title = new_title.to_string();
            }
        }
    }

    /// Select `index`'s tab and point the selection at its active pane.
    pub fn activate_tab(&mut self, index: usize) {
        if !self
            .open_tabs
            .get(index)
            .is_some_and(|tab| self.tab_in_active_project(tab))
        {
            return;
        }
        self.active_tab = index;
        self.sync_selection();
    }

    /// Move the visible tab at position `from` to position `to` among the visible
    /// tabs. Hidden tabs keep their relative order, and the active tab stays active.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        let visible: Vec<usize> = self.visible_tabs().map(|(i, _)| i).collect();
        let (Some(&a), Some(&b)) = (visible.get(from), visible.get(to)) else {
            return;
        };
        let active = self.open_tabs.get(self.active_tab).map(|t| t.id.clone());
        let tab = self.open_tabs.remove(a);
        self.open_tabs.insert(b, tab);
        if let Some(id) = active {
            self.active_tab = self.open_tabs.iter().position(|t| t.id == id).unwrap_or(0);
        }
    }

    /// Select the tab with `id`, as a click on it does.
    pub fn activate_tab_id(&mut self, id: &str) {
        if let Some(index) = self.open_tabs.iter().position(|t| t.id == id) {
            self.activate_tab(index);
        }
    }

    /// Focus a session: its pane's tab and pane become active, opening a
    /// fresh tab when the session isn't placed yet — the desktop's
    /// `openSession`/`focusSession` path.
    pub fn focus_session_tab(&mut self, key: &str) {
        self.select_terminal_project_for_session(key);
        for (index, tab) in self.open_tabs.iter().enumerate() {
            if let Some(pane) = pane_by_session(&tab.layout, key) {
                let pane_id = pane.id.clone();
                self.active_tab = index;
                self.open_tabs[index].active_pane = pane_id;
                self.sync_selection();
                return;
            }
        }
        let title = self
            .session_by_key(key)
            .map(|view| view.title())
            .unwrap_or_else(|| key.to_string());
        self.push_session_tab(key, &title);
        self.sync_selection();
    }

    /// Clicking a pane makes it the tab's active pane: the selection, the
    /// controls strip and the keyboard all follow it.
    pub fn focus_pane(&mut self, tab: &str, pane: &str) {
        let Some(index) = self.open_tabs.iter().position(|t| t.id == tab) else {
            return;
        };
        if pane_by_id(&self.open_tabs[index].layout, pane).is_none() {
            return;
        }
        self.open_tabs[index].active_pane = pane.to_string();
        self.sync_selection();
    }

    /// Point the selection at the active tab's active pane; clears it when
    /// that pane's session row is gone. Shared by every tab/pane change.
    pub fn sync_selection(&mut self) {
        if self.current_tab().is_none() {
            let remembered = self
                .active_project_in_view()
                .and_then(|id| self.project_tabs.get(id));
            let active_tab = self
                .visible_tabs()
                .find(|(_, tab)| Some(&tab.id) == remembered)
                .or_else(|| self.visible_tabs().next())
                .map_or(usize::MAX, |(index, _)| index);
            self.active_tab = active_tab;
        }
        if let (Some(project), Some(tab)) = (self.active_project_in_view(), self.current_tab()) {
            self.project_tabs.insert(project.to_owned(), tab.id.clone());
        }
        let found = self.current_tab().and_then(|tab| {
            Self::focused_pane(tab)
                .and_then(|pane| self.session_by_key(&pane.session))
                .map(|view| (view.info.id.clone(), self.session_workspace(view)))
        });
        match found {
            Some((key, workspace)) => {
                self.selected_session = Some(key);
                self.active_workspace = Some(workspace);
            }
            None => {
                self.selected_session = None;
                if self.editor.checkout.is_none() {
                    self.active_workspace = None;
                }
            }
        }
    }

    /// Whether the split buttons may fire: connected, a focused pane in a
    /// tab that isn't closing, and no create already in flight.
    pub fn can_split(&self) -> bool {
        self.data.connected
            && self
                .pending
                .iter()
                .all(|p| !matches!(p, Pending::Create { .. }))
            && self
                .current_tab()
                .is_some_and(|tab| !tab.closing && Self::focused_pane(tab).is_some())
    }

    /// The tab-bar split buttons: a shell session in the focused pane's
    /// checkout, placed as a new pane when the create reply lands.
    pub fn split_active(&mut self, direction: Direction) {
        if !self.data.connected {
            return;
        }
        let Some(tab) = self.current_tab() else {
            return;
        };
        if tab.closing {
            return;
        }
        let Some(pane) = Self::focused_pane(tab) else {
            return;
        };
        let (tab_id, pane_id, session_key) =
            (tab.id.clone(), pane.id.clone(), pane.session.clone());
        if self
            .pending
            .iter()
            .any(|p| matches!(p, Pending::Create { .. }))
        {
            return;
        }
        // A split shares the focused session's checkout — "another shell
        // here", not a new workspace.
        let target = self
            .active_checkout_target()
            .unwrap_or(crate::sidebar::RowTarget::Workspace);
        let (fallback_cwd, fallback_project) = self.checkout_of(&target);
        let focused = self.session_by_key(&session_key);
        let project_id = focused
            .and_then(|view| view.meta.as_ref().and_then(|m| m.project_id.clone()))
            .or(fallback_project);
        let cwd = focused
            .map(|view| view.info.cwd.clone())
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(fallback_cwd);
        // Named like New tab's shell: a loose one gets a generated name, so
        // two split panes never both read "bash".
        let title = if project_id.is_none() {
            sessions::generate_session_name()
        } else {
            String::new()
        };
        self.launch_session_placed(
            SessionLaunch {
                argv: vec![backend::default_shell()],
                cwd,
                project_id,
                agent: "shell".to_string(),
                title,
            },
            Placement::Split {
                tab: tab_id,
                pane: pane_id,
                direction,
            },
        );
    }

    /// Close one pane the way the desktop does: mark it closing, then let
    /// `poll_closes` stop (force) and delete its session while the split
    /// collapses around it. A single-pane tab marks the whole tab closing.
    pub fn begin_close_pane(&mut self, tab: &str, pane: &str) {
        let Some(index) = self.open_tabs.iter().position(|t| t.id == tab) else {
            return;
        };
        let now = self.now_ms;
        let single = matches!(self.open_tabs[index].layout, Layout::Pane(_));
        let marked = {
            let layout = &mut self.open_tabs[index].layout;
            fn mark(layout: &mut Layout, pane: &str, now: i64) -> bool {
                match layout {
                    Layout::Pane(p) => {
                        if p.id == pane {
                            if p.closing_at.is_none() {
                                p.closing_at = Some(now);
                            }
                            p.stop_requested_at = None;
                            p.close_error = None;
                            true
                        } else {
                            false
                        }
                    }
                    Layout::Split(s) => {
                        mark(&mut s.first, pane, now) || mark(&mut s.second, pane, now)
                    }
                }
            }
            mark(layout, pane, now)
        };
        if marked && single {
            self.open_tabs[index].closing = true;
        }
    }

    /// Close a whole tab: every pane begins the stop→delete lifecycle and
    /// the tab drops as its last pane leaves.
    pub fn begin_close_tab(&mut self, index: usize) {
        let Some(tab) = self.open_tabs.get_mut(index) else {
            return;
        };
        mark_layout_closing(&mut tab.layout, self.now_ms);
        tab.closing = true;
    }

    fn live_session_label(&self, key: &str) -> Option<String> {
        let view = self.session_by_key(key).filter(|view| !view.ended())?;
        if view.agent_id().is_some_and(|agent| agent != "shell") {
            return view.agent_label(&self.data.agents).map(str::to_owned);
        }
        let title = view.title();
        Some(if title.is_empty() {
            "A terminal session".into()
        } else {
            title
        })
    }

    fn live_sessions_in(&self, panes: &[&Pane]) -> Vec<String> {
        panes
            .iter()
            .filter(|pane| pane.closing_at.is_none())
            .filter_map(|pane| self.live_session_label(&pane.session))
            .collect()
    }

    /// The tab's close X asks before stopping any live session in the tab.
    pub fn request_close_tab(&mut self, index: usize) {
        let Some(tab) = self.open_tabs.get(index) else {
            return;
        };
        if self
            .live_sessions_in(&collect_panes(&tab.layout))
            .is_empty()
        {
            self.begin_close_tab(index);
        } else {
            self.close_confirm = Some(CloseConfirm::Tab {
                tab: tab.id.clone(),
            });
        }
    }

    /// The controls bar's Close pane uses the same guard as a sidebar close.
    pub fn request_close_focused_pane(&mut self) {
        if let Some(key) = self.focused_pane_key() {
            self.request_close_session(&key);
        }
    }

    pub fn request_close_session(&mut self, key: &str) {
        if self.open_tabs.iter().any(|tab| {
            pane_by_session(&tab.layout, key).is_some_and(|pane| pane.closing_at.is_some())
        }) {
            return;
        }
        if self.live_session_label(key).is_some() {
            self.close_confirm = Some(CloseConfirm::Session {
                key: key.to_owned(),
            });
        } else {
            self.close_session(key);
        }
    }

    /// The confirmation's Stop and close: run the close it held. A tab or
    /// pane that went away meanwhile closes nothing.
    pub fn confirm_close(&mut self) {
        match self.close_confirm.take() {
            Some(CloseConfirm::Tab { tab }) => {
                if let Some(index) = self.open_tabs.iter().position(|t| t.id == tab) {
                    self.begin_close_tab(index);
                }
            }
            Some(CloseConfirm::Session { key }) if self.session_by_key(&key).is_some() => {
                self.close_session(&key);
            }
            Some(CloseConfirm::Session { .. }) => {}
            None => {}
        }
    }

    /// The live sessions the confirmation would stop, plus the title for a tab close.
    pub fn close_confirm_subject(&self) -> Option<(Vec<String>, String)> {
        match self.close_confirm.as_ref()? {
            CloseConfirm::Tab { tab } => {
                let tab = self.open_tabs.iter().find(|t| &t.id == tab)?;
                Some((
                    self.live_sessions_in(&collect_panes(&tab.layout)),
                    tab.title.clone(),
                ))
            }
            CloseConfirm::Session { key } => {
                self.session_by_key(key)?;
                Some((
                    self.live_session_label(key).into_iter().collect(),
                    String::new(),
                ))
            }
        }
    }

    /// Close after confirmation or an internal cleanup: placed sessions begin
    /// the pane-close lifecycle; others are stopped or deleted when ended.
    pub fn close_session(&mut self, key: &str) {
        let located = self.open_tabs.iter().find_map(|tab| {
            pane_by_session(&tab.layout, key).map(|p| (tab.id.clone(), p.id.clone()))
        });
        if let Some((tab, pane)) = located {
            self.begin_close_pane(&tab, &pane);
            return;
        }
        match self.session_by_key(key).map(|view| view.info.state) {
            Some(state) if !state.ended() => {
                self.stop_session(key, true);
            }
            _ => {
                self.delete_session(key);
            }
        }
    }

    /// The pane showing `session` has a close failure: record it where the
    /// badge reads it. `false` when no closing pane owns the session — a
    /// manual stop's error stays a notice.
    pub fn set_pane_close_error(&mut self, session: &str, message: &str) -> bool {
        let mut found = false;
        let _ = each_pane_mut(&mut self.open_tabs, session, &mut |pane| {
            if pane.closing_at.is_some() {
                pane.close_error = Some(message.to_string());
                found = true;
            }
        });
        found
    }

    /// The closing pane's stop has hung: its session is still `stopping`
    /// past the force-kill window, so the pane offers Force kill.
    pub fn pane_close_ready(&self, session: &str) -> bool {
        let Some(since) = self.open_tabs.iter().find_map(|tab| {
            collect_panes(&tab.layout)
                .into_iter()
                .find(|pane| pane.session == session)
                .and_then(|pane| pane.stop_requested_at)
        }) else {
            return false;
        };
        self.session_by_key(session)
            .is_some_and(|view| view.info.state == SessionState::Stopping)
            && self.now_ms - since >= FORCE_KILL_AFTER_MS
    }

    /// The pane's close failed or stalled: clear the attempt so the next
    /// poll drives it again — stop a live session, delete a finished one.
    pub fn retry_pane_close(&mut self, session: &str) {
        self.close_inflight.remove(session);
        let _ = each_pane_mut(&mut self.open_tabs, session, &mut |pane| {
            pane.stop_requested_at = None;
            pane.close_error = None;
        });
    }

    /// The stop has hung past the window: ask the daemon to kill the
    /// process group outright and restart the wait — the desktop's Force
    /// kill button.
    pub fn force_kill_pane(&mut self, session: &str) {
        let now = self.now_ms;
        let _ = each_pane_mut(&mut self.open_tabs, session, &mut |pane| {
            pane.stop_requested_at = Some(now);
        });
        self.close_inflight.remove(session);
        self.stop_session(session, true);
    }

    /// Drive every closing pane one step: stop a live session (force),
    /// delete it once it has exited, drop it when the daemon's list lost
    /// it. Runs every poll; each pane's in-flight request is tracked so
    /// nothing is issued twice, and a failed issue simply retries next
    /// poll (a disconnected daemon pauses the whole pass).
    pub fn poll_closes(&mut self) -> bool {
        if !self.data.connected {
            return false;
        }
        let now = self.now_ms;
        // Collect first: the issues below mutate the same trees.
        let mut steps: Vec<(String, CloseStep)> = Vec::new();
        for tab in &self.open_tabs {
            for pane in collect_panes(&tab.layout) {
                if pane.closing_at.is_none() || pane.close_error.is_some() {
                    continue;
                }
                let key = pane.session.clone();
                if self.close_inflight.contains(&key) {
                    continue;
                }
                match self.session_by_key(&key).map(|view| view.info.state) {
                    // The daemon's list lost it: nothing to stop or delete.
                    None => steps.push((key, CloseStep::Drop)),
                    Some(state) if state.ended() => steps.push((key, CloseStep::Delete)),
                    // A session still starting is left alone until it is
                    // running — the desktop waits the same way.
                    Some(SessionState::Created) | Some(SessionState::Starting) => {}
                    Some(_) => {
                        if pane.stop_requested_at.is_none() {
                            steps.push((key, CloseStep::Stop));
                        }
                    }
                }
            }
        }
        let mut changed = false;
        for (key, step) in steps {
            match step {
                CloseStep::Stop => {
                    if self.stop_session(&key, true) {
                        self.close_inflight.insert(key.clone());
                        let _ = each_pane_mut(&mut self.open_tabs, &key, &mut |pane| {
                            pane.stop_requested_at = Some(now);
                        });
                        changed = true;
                    }
                }
                CloseStep::Delete => {
                    if self.delete_session(&key) {
                        self.close_inflight.insert(key);
                        changed = true;
                    }
                }
                CloseStep::Drop => {
                    self.forget_session(&key);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Remove `key`'s pane wherever it lives, collapsing the splits around
    /// it; a tab emptied this way is dropped. Shared by session deletion
    /// and pane-close completion.
    pub fn remove_session_everywhere(&mut self, key: &str) {
        // The active tab is tracked by id: a removal before it shifts the
        // indices, and keeping the bare index would land on the next tab.
        let active_id = self
            .open_tabs
            .get(self.active_tab)
            .map(|tab| tab.id.clone());
        let mut index = 0;
        while index < self.open_tabs.len() {
            let (layout, active_pane, was_closing) = {
                let tab = &self.open_tabs[index];
                (
                    remove_pane(&tab.layout, key),
                    tab.active_pane.clone(),
                    tab.closing,
                )
            };
            match layout {
                Some(layout) => {
                    let panes = collect_panes(&layout);
                    let first_id = panes.first().map(|pane| pane.id.clone());
                    let still_active = panes.iter().any(|pane| pane.id == active_pane);
                    let all_closing = panes.iter().all(|pane| pane.closing_at.is_some());
                    let tab = &mut self.open_tabs[index];
                    tab.layout = layout;
                    if !still_active {
                        tab.active_pane = first_id.unwrap_or_default();
                    }
                    tab.closing = was_closing && all_closing;
                    index += 1;
                }
                None => {
                    self.open_tabs.remove(index);
                }
            }
        }
        self.active_tab = match active_id {
            Some(id) => self
                .open_tabs
                .iter()
                .position(|tab| tab.id == id)
                // The active tab itself closed: the tab that slid into its
                // slot takes focus (or the last one) — the desktop's
                // neighbouring focus.
                .unwrap_or_else(|| self.active_tab.min(self.open_tabs.len().saturating_sub(1))),
            None => self.open_tabs.len().saturating_sub(1),
        };
        self.sync_selection();
    }

    // -- Layout across restarts ---------------------------------------------

    /// The open tabs as the settings store keeps them: each tab's title and
    /// split tree, not the ratios — a restored split starts at 50/50.
    fn tabs_snapshot(&self) -> String {
        let tabs: Vec<SavedTab> = self
            .open_tabs
            .iter()
            .filter(|tab| !tab.closing)
            .map(|tab| SavedTab {
                title: tab.title.clone(),
                shape: Shape::of(&tab.layout),
            })
            .collect();
        serde_json::to_string(&tabs).unwrap_or_default()
    }

    /// At most one outstanding write while polling. A failed startup read and
    /// failed writes retry on a later poll, without waiting for the user to change the tabs.
    pub fn save_tabs_if_changed(&mut self) {
        if self.tabs_read_due && self.clock >= self.tabs_save_retry_at {
            self.tabs_read_due = !backend::enqueue(
                &mut self.editor.backend,
                Job::project(Req::GetSetting {
                    key: TABS_KEY.to_string(),
                }),
            );
            if self.tabs_read_due {
                self.tabs_save_retry_at = self.clock + TABS_SAVE_RETRY_SECS;
            }
        }
        if self.tabs_save_pending.is_none() && self.clock >= self.tabs_save_retry_at {
            self.queue_tabs_save();
        }
    }

    pub fn queue_tabs_save(&mut self) {
        let Some(saved) = &self.tabs_saved else {
            return;
        };
        let now = self.tabs_snapshot();
        if self.tabs_save_pending.as_ref().unwrap_or(saved) == &now {
            return;
        }
        if backend::enqueue(
            &mut self.editor.backend,
            Job::project(Req::SetSetting {
                key: TABS_KEY.to_string(),
                value: now.clone(),
            }),
        ) {
            self.tabs_save_pending = Some(now);
        } else {
            self.tabs_save_retry_at = self.clock + TABS_SAVE_RETRY_SECS;
        }
    }

    pub fn tabs_save_finished(&mut self, saved: bool) {
        let Some(snapshot) = self.tabs_save_pending.take() else {
            return;
        };
        if saved {
            self.tabs_saved = Some(snapshot);
        } else {
            self.tabs_save_retry_at = self.clock + TABS_SAVE_RETRY_SECS;
        }
    }

    /// Reopen the saved tabs once both the setting and the daemon's session
    /// list have arrived. A pane whose session is gone, or already open in a
    /// tab, drops out; its split collapses to the pane beside it.
    pub fn restore_tabs(&mut self) {
        if self.tabs_saved.is_some() || !self.sessions_loaded {
            return;
        }
        let Some(raw) = self.tabs_pending.take() else {
            return;
        };
        let saved: Vec<SavedTab> = raw
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        for tab in saved {
            let alive = |key: &str| self.session_by_key(key).is_some() && !self.session_placed(key);
            let Some(layout) = tab.shape.into_layout(&alive) else {
                continue;
            };
            let Some(first) = collect_panes(&layout).first().map(|p| (*p).clone()) else {
                continue;
            };
            self.open_tabs.push(Tab {
                id: tab_id(&first.session),
                title: tab.title,
                layout,
                active_pane: first.id,
                closing: false,
            });
        }
        self.tabs_saved = Some(self.tabs_snapshot());
        self.sync_selection();
    }

    /// The daemon's session list is authoritative: a pane whose session is
    /// no longer listed is dropped like a deleted one.
    pub fn reconcile_panes(&mut self) {
        let missing: Vec<String> = self
            .open_tabs
            .iter()
            .flat_map(|tab| collect_panes(&tab.layout))
            .filter(|pane| self.session_by_key(&pane.session).is_none())
            .map(|pane| pane.session.clone())
            .collect();
        for key in missing {
            self.forget_session(&key);
        }
    }

    /// Drop every local trace of a session the daemon no longer has: its
    /// pane(s), terminal attachment and stored metadata row.
    pub(crate) fn forget_session(&mut self, key: &str) {
        if let Some(att) = self.attachments.remove(key) {
            self.daemon.detach_output(att.term.session);
        }
        self.session_metas.remove(key);
        self.resume_preparing.remove(key);
        self.resume_identity.remove(key);
        self.stop_captures.remove(key);
        backend::enqueue(
            &mut self.editor.backend,
            Job::project(Req::DeleteSessionMeta(key.to_string())),
        );
        self.remove_session_everywhere(key);
    }

    // -- Terminal attachments ------------------------------------------------

    /// Attach a terminal to every pane of every open tab, once the pane
    /// has been measured, and detach the ones whose pane is gone. A hidden
    /// terminal keeps parsing its output without drawing it: detaching on
    /// a tab, view or project switch threw the grid and its scrollback
    /// away, and the replay that rebuilt it holds only the daemon's last
    /// megabyte — cut mid-sequence, with next to no history.
    pub fn sync_terminals(&mut self) -> bool {
        let wanted: Vec<String> = self
            .open_tabs
            .iter()
            .flat_map(|tab| collect_panes(&tab.layout))
            .map(|pane| pane.session.clone())
            .collect();
        let mut changed = false;
        let stale: Vec<String> = self
            .attachments
            .keys()
            .filter(|key| !wanted.contains(*key))
            .cloned()
            .collect();
        for key in stale {
            if let Some(att) = self.attachments.remove(&key) {
                self.daemon.detach_output(att.term.session);
                changed = true;
            }
        }
        let flow = self.daemon.supports_flow_control();
        let paint = self.daemon.supports_paint();
        for key in wanted {
            if self.attachments.contains_key(&key) {
                continue;
            }
            let Some(session) = self.session_id(&key) else {
                continue;
            };
            // Wait for the pane's first layout, before subscribing: the replay
            // has to be parsed at the real grid size, and the layout asks for a
            // frame once it has measured the pane. Subscribing first and
            // dropping the channels made the daemon replay the session's output
            // again on every poll for a pane never shown (a restored tab in the
            // background), which kept the app and the daemon busy and growing.
            let Some(&(cols, rows)) = self.pane_grids.get(&key) else {
                continue;
            };
            #[cfg(test)]
            {
                self.output_subscribes += 1;
            }
            // Size the PTY to the pane before attaching, so the first paint is
            // the daemon's terminal at the pane's size: replayed into a grid of
            // another size, the cursor lands on the wrong row and the program's
            // next "erase below" wipes the rows under it. The daemon handles a
            // connection's requests in order and a paint waits for the resize.
            self.resize_terminal(session, cols as u16, rows as u16);
            let Some((chunks, ready)) = self.daemon.attach_output(session, flow, paint) else {
                continue;
            };
            // The daemon replays its retained output as soon as the stream
            // attaches: the grid must already be the pane's size, or the
            // replay is parsed at the default grid and reflowed to a
            // broken layout (the PTY is already this size, so no SIGWINCH
            // makes the program redraw).
            let mut terminal = term::Terminal::new(session, chunks, ready);
            terminal.resize(cols, rows);
            let (cell_w, cell_h) = term::cell_pixels(self.term_scale);
            terminal.set_cell_pixels(cell_w, cell_h);
            let mut attachment = Attachment::new(terminal, cols, rows);
            attachment.pty = (cols, rows);
            self.attachments.insert(key.clone(), attachment);
            changed = true;
        }
        changed
    }

    /// Feed every attached pane's terminal and refresh its rendered rows.
    /// Returns whether any grid changed.
    pub fn poll_terminals(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        let ink = self.ink;
        let flow = self.daemon.supports_flow_control();
        let mut acks: Vec<(SessionId, u64)> = Vec::new();
        let mut resizes: Vec<(SessionId, u16, u16)> = Vec::new();
        let mut replies: Vec<(SessionId, Vec<u8>)> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let shown: Vec<String> = if self.view == crate::View::Terminal {
            self.current_tab()
                .map(|tab| {
                    collect_panes(&tab.layout)
                        .iter()
                        .map(|pane| pane.session.clone())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for (key, att) in self.attachments.iter_mut() {
            // A subscribe the daemon refused means there is nothing to
            // show: drop the attachment; sync_terminals retries later.
            if let Some(Err(error)) = att.term.subscribe_reply() {
                self.notice = Some(format!("the terminal could not attach: {error}"));
                failed.push(key.clone());
                continue;
            }
            att.term.feed();
            // A flood is parsed a turn at a time: ask for the next one.
            if att.term.more() {
                tx.wake_after(std::time::Duration::from_millis(1));
            }
            // The program's queries (where is the cursor, what are you) are
            // answered by the terminal, hidden panes included.
            let answered = att.term.take_replies();
            if !answered.is_empty() {
                replies.push((att.term.session, answered));
            }
            if flow {
                match att.term.ack_wait() {
                    Some(wait) if wait.is_zero() => {
                        acks.push((att.term.session, att.term.next_seq))
                    }
                    Some(wait) => tx.wake_after(wait),
                    None => {}
                }
            }
            // The program's own copy (OSC 52). Taken from every pane so a
            // stale one never lands later, but only a pane on screen — one
            // the user can be selecting in — may set the clipboard.
            let copy = att.term.take_copy();
            // A hidden pane only keeps its grid current: it is laid out
            // and drawn when it comes back.
            if !shown.contains(key) {
                continue;
            }
            if let Some(text) = copy {
                tx.copy(text);
                self.notice = Some("Copied to clipboard".into());
            }
            // Fit the grid to the measured pane before drawing.
            if att.term.size() != (att.cols, att.rows) {
                att.term.resize(att.cols, att.rows);
            }
            // A repaint that waits for the output to settle asks for the
            // frame that will draw it.
            if let Some(wait) = att.term.hold() {
                tx.wake_after(wait);
            }
            if att.cols > 0 && att.rows > 0 && att.pty != (att.cols, att.rows) {
                att.pty = (att.cols, att.rows);
                resizes.push((att.term.session, att.cols as u16, att.rows as u16));
            }
            // Compare slices: `lines()` hands back the grid's cache, so an
            // unchanged screen costs no copy at all.
            let lines = att.term.lines(&ink);
            if att.lines.as_slice() != lines {
                let lines = lines.to_vec();
                att.set_lines(&lines, key);
                changed = true;
            }
            // The find bar's matches follow the grid: output that arrived since
            // they were taken is searched again, no more often than FIND_EVERY.
            match att.search_wait() {
                Some(wait) if wait.is_zero() => {
                    att.search();
                    changed = true;
                }
                Some(wait) => tx.wake_after(wait),
                None => {}
            }
        }
        for key in failed {
            if let Some(att) = self.attachments.remove(&key) {
                self.daemon.detach_output(att.term.session);
            }
            changed = true;
        }
        // A flow-controlled stream waits for the acknowledgement, so the
        // bytes each pane processed are reported back.
        for (session, upto_seq) in acks {
            self.ack_terminal(session, upto_seq);
            if let Some(att) = self
                .attachments
                .values_mut()
                .find(|att| att.term.session == session)
            {
                att.term.acknowledge(upto_seq);
            }
        }
        for (session, cols, rows) in resizes {
            self.resize_terminal(session, cols, rows);
        }
        for (session, bytes) in replies {
            self.write_terminal(session, &bytes);
        }
        changed
    }

    /// Fit one attachment's grid to its measured pane and tell the daemon
    /// the same size — per pane, so a split never shares a PTY size.
    pub fn resize_attachment(&mut self, key: &str) {
        let send = self.attachments.get_mut(key).and_then(|att| {
            let (cols, rows) = (att.cols, att.rows);
            if att.term.size() != (cols, rows) {
                att.term.resize(cols, rows);
            }
            if cols > 0 && rows > 0 && att.pty != (cols, rows) {
                att.pty = (cols, rows);
                return Some((att.term.session, cols as u16, rows as u16));
            }
            None
        });
        if let Some((session, cols, rows)) = send {
            self.resize_terminal(session, cols, rows);
        }
    }

    /// The panes are drawn at `scale` device pixels per point: tell every
    /// terminal's program a cell's size in those pixels.
    pub fn set_term_scale(&mut self, scale: f32) {
        if !(scale.is_finite() && scale > 0.0) || scale == self.term_scale {
            return;
        }
        self.term_scale = scale;
        let (cell_w, cell_h) = term::cell_pixels(scale);
        for att in self.attachments.values_mut() {
            att.term.set_cell_pixels(cell_w, cell_h);
        }
    }

    /// A subscriber fell behind (or the connection was replaced): drop the
    /// session's output route and take a fresh subscription, which replays
    /// the daemon's retained output. The grid stays.
    pub fn resubscribe_session(&mut self, session: SessionId) -> bool {
        let Some(key) = self
            .attachments
            .iter()
            .find(|(_, att)| att.term.session == session)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        self.daemon.detach_output(session);
        let flow = self.daemon.supports_flow_control();
        let paint = self.daemon.supports_paint();
        let Some((chunks, ready)) = self.daemon.attach_output(session, flow, paint) else {
            return false;
        };
        if let Some(att) = self.attachments.get_mut(&key) {
            att.term.resubscribe(chunks, ready);
        }
        true
    }

    /// Every attachment's stream died with the connection: resubscribe all.
    pub fn resubscribe_all(&mut self) {
        let sessions: Vec<SessionId> = self
            .attachments
            .values()
            .map(|att| att.term.session)
            .collect();
        for session in sessions {
            self.resubscribe_session(session);
        }
    }

    /// Every split id the tabs currently hold — measured sizes for splits
    /// that no longer exist are pruned against this.
    pub fn split_ids(&self) -> HashSet<String> {
        fn walk(layout: &Layout, out: &mut HashSet<String>) {
            if let Layout::Split(split) = layout {
                out.insert(split.id.clone());
                walk(&split.first, out);
                walk(&split.second, out);
            }
        }
        let mut out = HashSet::new();
        for tab in &self.open_tabs {
            walk(&tab.layout, &mut out);
        }
        out
    }

    /// A line describing the attachments, for the trace.
    pub fn terminal_trace(&self) -> String {
        let grids: Vec<String> = self
            .attachments
            .values()
            .map(|att| {
                let (cols, rows) = att.term.size();
                format!("{cols}x{rows}")
            })
            .collect();
        format!("panes={} grids={grids:?}", self.attachments.len())
    }

    // -- Split ratios ---------------------------------------------------------

    /// The stored ratio of the split `id` names, wherever it lives.
    fn split_ratio(&self, id: &str) -> Option<f32> {
        self.open_tabs
            .iter()
            .find_map(|tab| find_split(&tab.layout, id).map(|split| split.ratio))
    }

    /// The split's stored ratio and its measured minimum bounds, when the
    /// separator has been laid out at least once.
    fn split_context(&self, id: &str) -> Option<(f32, Option<(f32, f32)>)> {
        self.open_tabs.iter().find_map(|tab| {
            let split = find_split(&tab.layout, id)?;
            let bounds = self
                .split_sizes
                .get(id)
                .copied()
                .map(|size| ratio_bounds(&split.first, &split.second, split.direction, size));
            Some((split.ratio, bounds))
        })
    }

    /// Store a new ratio for the split, clamped to the stored range — the
    /// render clamps again against the measured minimums.
    pub fn set_split_ratio(&mut self, id: &str, ratio: f32) {
        if let Some(split) = self
            .open_tabs
            .iter_mut()
            .find_map(|tab| find_split_mut(&mut tab.layout, id))
        {
            split.ratio = ratio.clamp(RATIO_MIN, RATIO_MAX);
        }
    }

    /// Arrow-key resize: ±1 per press, ±10 for PageUp/PageDown — the same
    /// deltas a slider's `on_step` reports, clamped to the measured
    /// minimums when the separator has a size.
    pub fn adjust_split(&mut self, id: &str, steps: i32) {
        let Some((ratio, bounds)) = self.split_context(id) else {
            return;
        };
        let delta = steps as f32 * KEY_STEP;
        let next = match bounds {
            Some((min, max)) => (ratio + delta).clamp(min, max),
            None => (ratio + delta).clamp(RATIO_MIN, RATIO_MAX),
        };
        self.set_split_ratio(id, next);
    }

    /// Home/End on the separator: the measured minimum bounds, or the
    /// stored range before the first layout.
    pub fn jump_split(&mut self, id: &str, to_max: bool) {
        let Some((_, bounds)) = self.split_context(id) else {
            return;
        };
        match bounds {
            Some((lo, hi)) => self.set_split_ratio(id, if to_max { hi } else { lo }),
            None => self.set_split_ratio(id, if to_max { RATIO_MAX } else { RATIO_MIN }),
        }
    }
}

// ---------------------------------------------------------------------------
// The workspace view — TerminalWorkspace's PaneTree.
// ---------------------------------------------------------------------------

/// The terminal workspace: the active tab's pane tree. Every visible pane
/// draws its own attached session's grid; splits get a draggable,
/// keyboard-resizable separator with the desktop's minimum pane size.
pub fn terminal_workspace(s: &State, ink: &Ink) -> El {
    let Some(tab) = s.current_tab() else {
        return start_view(s, ink);
    };
    layout_el(s, ink, &tab.layout, tab)
}

/// The Terminal view with no open tab: the line, then start buttons for
/// the target. A selected workspace with no project offers Add Project.
fn start_view(s: &State, ink: &Ink) -> El {
    let target = start_target(s);
    // Say what works from here: with no project there are no start buttons
    // below, only Add Project and New tab's shell.
    let line = if target.is_some() {
        "No terminal sessions. Start one below, from the sidebar, or with New tab."
    } else {
        "No terminal sessions. Add a project to start an agent in it, or open a shell with New tab."
    };
    let mut empty = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(ink.bg)
        .items_center()
        .justify_center()
        .gap(12.0)
        .px(16.0)
        .child(
            theme::txt(line, theme::T12, ink.muted)
                .wrap()
                .shrink()
                .align(rune::Align::Center)
                .max_w(420.0),
        );
    let Some(target) = target else {
        // The sidebar's own button, keyed apart so the two never share one.
        return empty.child(sidebar::add_project(ink).key("terminal-add-project"));
    };
    let connected = s.data.connected;
    let mut btn_list = Vec::new();
    // Shell gets its own button below, so the agent list leaves it out.
    for agent in s
        .data
        .agents
        .iter()
        .filter(|agent| agent.available && agent.id != "shell")
    {
        let agent_id = agent.id.clone();
        let target = target.clone();
        btn_list.push(start_button(
            &agent.label,
            connected,
            ink,
            move |s: &mut State| s.request_session_argv(target.clone(), agent_id.clone()),
        ));
    }
    let shell = target;
    btn_list.push(start_button(
        "Shell",
        connected,
        ink,
        move |s: &mut State| {
            let (cwd, project_id) = s.checkout_of(&shell);
            s.launch_session(SessionLaunch {
                argv: vec![backend::default_shell()],
                cwd,
                project_id,
                agent: "shell".to_string(),
                title: String::new(),
            });
        },
    ));

    let mut buttons = row()
        .w_full()
        .max_w(340.0)
        .flex_wrap()
        .gap(8.0)
        .items_center()
        .justify_center();
    for btn in btn_list {
        buttons = buttons.child(btn);
    }
    empty = empty.child(buttons);
    if !connected {
        empty = empty.child(
            theme::txt("Waiting for the Goko daemon", theme::T11, ink.muted)
                .wrap()
                .shrink()
                .align(rune::Align::Center),
        );
    }
    empty
}

/// Where the start buttons launch: the active checkout, else the selected
/// workspace's first project. `None` when that workspace has no project.
fn start_target(s: &State) -> Option<RowTarget> {
    let first = s
        .editor
        .projects
        .iter()
        .find(|project| project.project.workspace_id == s.workspace_id())?;
    Some(s.active_checkout_target().unwrap_or(RowTarget::Project {
        project_id: first.project.id.clone(),
    }))
}

/// A primary start button. Disabled (dimmed, no press handler) while the
/// daemon is away, since a session cannot start without it.
fn start_button(
    label: &str,
    enabled: bool,
    ink: &Ink,
    action: impl Fn(&mut State) + 'static,
) -> El {
    let mut b = row()
        .key(format!("start:{label}"))
        .h(28.0)
        .px(10.0)
        .items_center()
        .radius(8.0)
        .fill(ink.accent)
        .role("button")
        .label(label)
        .child(theme::txt(label, theme::T128, ink.white));
    if enabled {
        b = b
            .hover(ink.white.alpha(0.12))
            .press(ink.white.alpha(0.2))
            .press_scale(0.97)
            .motion(theme::STATE_SPRING)
            .focusable(true)
            .focus_ring(2.0, 1.0, ink.accent)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                action(s);
                crate::yield_focus(s, tx);
            });
    } else {
        b = b
            .opacity(0.4)
            .disabled(true)
            .help("Waiting for the Goko daemon");
    }
    b
}

/// One node of the pane tree, filling its parent's box.
fn layout_el(s: &State, ink: &Ink, layout: &Layout, tab: &Tab) -> El {
    match layout {
        Layout::Pane(pane) => pane_cell(s, ink, pane, tab),
        Layout::Split(split) => {
            let side = split.direction == Direction::SideBySide;
            let (first_share, second_share) = effective_shares(s, split);
            let sid = split.id.clone();
            let is_side = side;
            (if side { row() } else { col() })
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .child(split_child(
                    s,
                    ink,
                    &split.first,
                    tab,
                    split,
                    first_share,
                    "a",
                ))
                .child(split_separator(ink, split, side))
                .child(split_child(
                    s,
                    ink,
                    &split.second,
                    tab,
                    split,
                    second_share,
                    "b",
                ))
                .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
                    // The separator's drag and keyboard math need the
                    // split's own size along its axis.
                    let size = if is_side { rect[2] } else { rect[3] };
                    if s.split_sizes.get(&sid).copied() != Some(size) {
                        s.split_sizes.insert(sid.clone(), size);
                        tx.wake_after(Duration::from_millis(16));
                    }
                })
        }
    }
}

/// The ratio actually laid out: clamped to the measured pane minimums —
/// the desktop computes the same bounds inside `ResizableSplit`.
fn effective_shares(s: &State, split: &Split) -> (f32, f32) {
    let raw = split.ratio.clamp(RATIO_MIN, RATIO_MAX);
    let Some(size) = s.split_sizes.get(&split.id).copied() else {
        return (raw, 1.0 - raw);
    };
    let (min, max) = ratio_bounds(&split.first, &split.second, split.direction, size);
    let ratio = raw.clamp(min, max);
    (ratio, 1.0 - ratio)
}

/// One side of a split: a grown box the subtree fills. The cross axis is
/// stated explicitly (`h_full` in a row, `w_full` in a column) — `grow`
/// only owns the main axis.
#[allow(clippy::too_many_arguments)]
fn split_child(
    s: &State,
    ink: &Ink,
    layout: &Layout,
    tab: &Tab,
    split: &Split,
    share: f32,
    tag: &str,
) -> El {
    let side = split.direction == Direction::SideBySide;
    let mut cell = el()
        .key(format!("split:{}:{tag}", split.id))
        .grow(share.max(0.01))
        .min_w(0.0)
        .min_h(0.0);
    cell = if side { cell.h_full() } else { cell.w_full() };
    cell.child(layout_el(s, ink, layout, tab))
}

/// The pointer travel that moves a separator, along the split's axis: a
/// `SideBySide` split's panes sit in a row so the separator drags
/// horizontally, a `Stacked` split's vertically. The off-axis component
/// of a diagonal drag does nothing.
fn axis_delta(dx: f32, dy: f32, side_by_side: bool) -> f32 {
    if side_by_side { dx } else { dy }
}

/// The 8 px drag bar between two panes: pointer drag and arrow keys (with
/// Home/End at the bounds) both move the ratio, clamped so neither pane
/// drops under the minimum size.
fn split_separator(ink: &Ink, split: &Split, side: bool) -> El {
    let sid = split.id.clone();
    let mut sep = el()
        .key(format!("split:{sid}"))
        .role("separator")
        .label("Resize terminal panes")
        .cursor(if side {
            rune::Cursor::ResizeColumn
        } else {
            rune::Cursor::ResizeRow
        })
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent);
    sep = if side {
        sep.w(SPLITTER_PX).h_full()
    } else {
        sep.h(SPLITTER_PX).w_full()
    };
    // The visible hairline centred in the hit area.
    sep = sep.child(if side {
        el().absolute((SPLITTER_PX - 1.0) / 2.0, 0.0)
            .w(1.0)
            .h_full()
            .fill(ink.border)
    } else {
        el().absolute(0.0, (SPLITTER_PX - 1.0) / 2.0)
            .w_full()
            .h(1.0)
            .fill(ink.border)
    });
    let drag_id = sid.clone();
    let step_id = sid.clone();
    let limit_id = sid;
    sep.on_drag(
        move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                d.data = s.split_ratio(&drag_id).unwrap_or(0.5);
            }
            Phase::Move => {
                let Some(size) = s.split_sizes.get(&drag_id).copied() else {
                    return;
                };
                let Some((min, max)) = s.split_context(&drag_id).and_then(|(_, b)| b) else {
                    return;
                };
                let available = (size - SPLITTER_PX).max(1.0);
                let ratio = (d.data + axis_delta(d.dx, d.dy, side) / available).clamp(min, max);
                s.set_split_ratio(&drag_id, ratio);
                tx.instant();
            }
            Phase::Up => {}
        },
    )
    .on_step(move |s: &mut State, steps: i32, _tx: &mut Tx| {
        s.adjust_split(&step_id, steps);
    })
    .on_step_limit(move |s: &mut State, max: bool, _tx: &mut Tx| {
        s.jump_split(&limit_id, max);
    })
}

/// One pane: its session's live grid, the focus ring when active, and the
/// Closing badge while the close lifecycle runs.
fn pane_cell(s: &State, ink: &Ink, pane: &Pane, tab: &Tab) -> El {
    let key = pane.session.clone();
    let pane_key = key.clone();
    let wheel_key = key.clone();
    let pid = pane.id.clone();
    let tid = tab.id.clone();
    let menu_tab = tid.clone();
    let (drop_tid, drop_pid, drop_key, hover_key) =
        (tid.clone(), pid.clone(), key.clone(), key.clone());
    let focused = pane.id == tab.active_pane;
    let title = s
        .session_by_key(&key)
        .map(|view| view.title())
        .unwrap_or_else(|| key.clone());
    // The same cell metrics the single terminal measured.
    let (cell_w, line_h) = term::cell_metrics();
    // The rows as one grid of cells: every glyph on its column, and a row that
    // did not change drawn again as it was.
    let link_hover = s
        .term_link_hover
        .as_ref()
        .filter(|(pane, _)| *pane == key)
        .map(|(_, id)| id.as_str());
    let grid = s.attachments.get(&key).map(|att| {
        let rows = att.grid.borrow_mut().rows(
            &att.lines, &att.links, &att.marks, link_hover, ink, cell_w, line_h,
        );
        let cols = att.lines.first().map_or(att.cols, |_| att.term.size().0);
        let rects_key = key.clone();
        let mut grid = term::term_grid(cols, rows, ink)
            .key(format!("grid:{}", pane.id))
            .cursor(if link_hover.is_some() {
                rune::Cursor::Pointer
            } else {
                rune::Cursor::Text
            })
            // Where the grid really is: pointer cells count from it.
            .on_layout(move |s: &mut State, rect: [f32; 4]| {
                s.pane_rects.entry(rects_key.clone()).or_default().grid = Some(rect);
            });
        if link_hover.is_some() {
            grid = grid.help("Click to open");
        }
        if focused && let Some((row, col)) = att.term.cursor_cell() {
            // A screen reader follows the focused pane's cursor cell.
            grid = grid.grid_caret(col as u16, row as u16);
        }
        grid
    });
    // In a split the focused pane is the one Stop, Close pane and the keys
    // act on, so it gets a full accent border and every pane names itself.
    let split = matches!(tab.layout, Layout::Split(_));
    let border = if s.drop_pane.as_deref() == Some(key.as_str()) {
        ink.accent
    } else if focused && split {
        ink.accent.alpha(0.85)
    } else if focused {
        ink.accent.alpha(0.4)
    } else {
        ink.accent.alpha(0.0)
    };
    let name_tag = split.then(|| pane_name_tag(&title, focused, ink));
    let mut cell = el()
        .key(format!("pane:{}", pane.id))
        .label(title)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(ink.bg)
        .border(1.0, border)
        .on_press(move |s: &mut State| s.focus_pane(&tid, &pid))
        .on_drop_files(move |s: &mut State, files, _tx: &mut Tx| {
            s.drop_files(&drop_tid, &drop_pid, &drop_key, files);
        })
        .on_drop_hover(move |s: &mut State, over, _tx: &mut Tx| {
            if over {
                s.drop_pane = Some(hover_key.clone());
            } else if s.drop_pane.as_deref() == Some(hover_key.as_str()) {
                s.drop_pane = None;
            }
        })
        .on_wheel(move |s: &mut State, e: rune::WheelEvent, _tx: &mut Tx| {
            let ink = s.ink;
            let speed = s.scroll_speed;
            let Some(att) = s.attachments.get_mut(&wheel_key) else {
                return false;
            };
            // The cell under the pointer, for a program that asked for mouse
            // reports; the event is in the pane's own points.
            let (row_f, col_f) =
                grid_at(s.pane_rects.get(&wheel_key), e.x, e.y, None, cell_w, line_h);
            let on_grid = |at: f32, cells: usize| at.clamp(0.0, (cells.max(1) as f32) - 0.001);
            let at = (on_grid(row_f, att.rows), on_grid(col_f, att.cols));
            let mods = if e.mods.alt { 8 } else { 0 } + if e.mods.ctrl { 16 } else { 0 };
            let bytes = att
                .term
                .wheel_at(e.dy * speed, line_h, at, e.mods.shift, mods);
            let lines = att.term.lines(&ink);
            if att.lines.as_slice() != lines {
                let lines = lines.to_vec();
                att.set_lines(&lines, &wheel_key);
            }
            let session = att.term.session;
            if let Some(bytes) = bytes {
                s.write_terminal(session, &bytes);
            }
            true
        })
        .on_layout_tx(move |s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            s.pane_rects.entry(pane_key.clone()).or_default().pane = Some(rect);
            s.set_term_scale(tx.scale());
            // A point to spare on the width: a line a hair too wide would
            // wrap, and a wrapped line is what made content jump.
            let cols = ((rect[2] - 2.0 * PANE_PAD - 1.0) / cell_w)
                .floor()
                .max(20.0) as usize;
            let rows = ((rect[3] - 2.0 * PANE_PAD) / line_h).floor().max(4.0) as usize;
            let measured = s.pane_grids.insert(pane_key.clone(), (cols, rows));
            if measured.is_none() {
                // The first measure lets the terminal attach.
                tx.wake_after(Duration::from_millis(16));
            }
            let resized = s.attachments.get_mut(&pane_key).is_some_and(|att| {
                if (att.cols, att.rows) == (cols, rows) {
                    return false;
                }
                att.cols = cols;
                att.rows = rows;
                true
            });
            if resized {
                s.resize_attachment(&pane_key);
                tx.wake_after(Duration::from_millis(16));
            }
        });
    // The terminal owns the selection (`Terminal::select_*`), so a drag in a
    // pane selects, reaches into the history and scrolls when it leaves the pane.
    // A program in mouse-report mode (Claude Code and Codex both capture the
    // mouse) still lets you select there: a click with no drag is reported to it.
    // But a program on the alternate screen (Claude Code's fullscreen mode) keeps
    // no history for the terminal to select or scroll through: it scrolls and
    // selects inside its own UI, so it gets the drag, and while the pointer is
    // held past the pane's top or bottom it is told so again and again, which is
    // what makes it scroll. Holding Option hands the drag to any capturing
    // program, and Shift takes the pointer back for selection, as Ghostty, kitty
    // and Alacritty do.
    let (mouse, hover, alt_screen) = s
        .attachments
        .get(&key)
        .filter(|_| !s.editor.modifiers.shift)
        .map(|att| {
            (
                att.term.wants_mouse(),
                att.term.wants_hover(),
                att.term.alt_screen(),
            )
        })
        .unwrap_or_default();
    let full = mouse && (alt_screen || s.editor.modifiers.alt);
    let drag_key = key.clone();
    cell = if full {
        cell.pointer_buttons([rune::PointerButton::Middle]).on_drag(
            move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
                s.pane_drag_held = d.phase != rune::Phase::Up;
                let button = match tx.button() {
                    rune::PointerButton::Primary => 0,
                    rune::PointerButton::Middle => 1,
                    _ => return,
                };
                let kind = match d.phase {
                    rune::Phase::Down => term::MouseKind::Press(button),
                    rune::Phase::Move => term::MouseKind::Motion(button),
                    rune::Phase::Up => term::MouseKind::Release(button),
                };
                s.pane_mouse(&drag_key, kind, [d.x, d.y], Some(d.window), cell_w, line_h);
                if d.phase == rune::Phase::Up
                    && button == 0
                    && !d.cancelled()
                    && d.clicks <= 1
                    && !drag_moved(d)
                    && let Some(id) =
                        s.terminal_link_under(&drag_key, [d.x, d.y], Some(d.window), cell_w, line_h)
                {
                    s.open_terminal_link(&id, tx);
                }
                // Held past the top or bottom: keep reporting the edge cell, so the
                // program keeps scrolling without the pointer having to move.
                let rows = s
                    .attachments
                    .get(&drag_key)
                    .map_or(0, |att| att.term.size().1);
                let (row_f, _) = grid_at(
                    s.pane_rects.get(&drag_key),
                    d.x,
                    d.y,
                    Some(d.window),
                    cell_w,
                    line_h,
                );
                let outside = row_f < 0.0 || row_f > rows as f32;
                if outside && d.phase != rune::Phase::Up {
                    tx.drag_repeat_after(Duration::from_millis(50));
                }
            },
        )
    } else {
        cell.on_drag(move |s: &mut State, d: &mut rune::Drag, tx: &mut Tx| {
            s.pane_drag_held = d.phase != rune::Phase::Up;
            s.pane_select(&drag_key, d, tx, mouse, cell_w, line_h);
        })
    };
    if mouse {
        let sec_key = key.clone();
        cell = cell.on_secondary_press_local(
            move |s: &mut State, e: rune::PointerEvent, _tx: &mut Tx| {
                s.pane_mouse(
                    &sec_key,
                    term::MouseKind::Press(2),
                    [e.x, e.y],
                    Some([e.window_x, e.window_y]),
                    cell_w,
                    line_h,
                );
                s.pane_mouse(
                    &sec_key,
                    term::MouseKind::Release(2),
                    [e.x, e.y],
                    Some([e.window_x, e.window_y]),
                    cell_w,
                    line_h,
                );
            },
        );
    } else {
        // A program that does not capture the mouse leaves the right-click
        // for the tab menu, so Hand off and the copy actions are reachable
        // from the terminal itself, not only from the tab pill.
        cell = cell.on_secondary_press(move |s: &mut State, p: rune::PointerPress, _tx| {
            s.tab_menu = Some(crate::tab_debug::MenuTarget {
                tab: menu_tab.clone(),
                x: p.x,
                y: p.y,
            });
            s.subagents_at = None;
        });
    }
    let hov_key = key.clone();
    cell = cell.on_pointer_move_local(move |s: &mut State, e: rune::PointerEvent, _tx: &mut Tx| {
        // Rune hears every move, held or not. A move with the button held is
        // the drag's to report (code 32); a bare hover (35) would tell the
        // program no button is down and end its selection mid-drag.
        if s.pane_drag_held {
            return;
        }
        let window = Some([e.window_x, e.window_y]);
        s.hover_terminal_link(&hov_key, [e.x, e.y], window, cell_w, line_h);
        if hover {
            s.pane_mouse(
                &hov_key,
                term::MouseKind::Hover,
                [e.x, e.y],
                window,
                cell_w,
                line_h,
            );
        }
    });
    let leave_key = key.clone();
    cell = cell.on_hover_change(move |s: &mut State, inside: bool, _tx: &mut Tx| {
        if !inside
            && s.term_link_hover
                .as_ref()
                .is_some_and(|(pane, _)| *pane == leave_key)
        {
            s.term_link_hover = None;
        }
    });
    cell = cell.child(
        col()
            .w_full()
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .padding(PANE_PAD)
            .shrink()
            .children(grid),
    );
    // The input method follows the focused, live pane's cursor: the
    // marked text is drawn there and the candidate window opens beside it.
    if focused
        && pane.closing_at.is_none()
        && let Some(att) = s.attachments.get(&key)
        && let Some((row, col)) = att.term.cursor_cell()
    {
        let (left, top) = s
            .pane_rects
            .get(&key)
            .and_then(PaneRects::grid_origin)
            .unwrap_or((PANE_PAD, PANE_PAD));
        let (x, y) = (left + col as f32 * cell_w, top + row as f32 * line_h);
        cell = cell.child(el().absolute(x, y).w(cell_w).h(line_h).ime_cursor());
        if !s.preedit.is_empty() {
            cell = cell.child(preedit_el(&s.preedit, ink).absolute(x, y));
        }
    }
    if let Some(tag) = name_tag {
        cell = cell.child(tag);
    }
    if pane.closing_at.is_some() {
        cell = cell.child(closing_badge(s, ink, pane, &key));
    } else if let Some(att) = s.attachments.get(&key)
        && att.find.open
    {
        cell = cell.child(find_bar(&att.find, ink, &key));
    }
    cell
}

/// A split pane's name in its top-right corner, so each pane can be told
/// apart (the controls bar names only the focused one): accent on the focused
/// pane, muted on the others.
fn pane_name_tag(title: &str, focused: bool, ink: &Ink) -> El {
    row()
        .pin(None, Some(6.0), Some(8.0), None)
        .h(20.0)
        .px(6.0)
        .items_center()
        .radius(4.0)
        .fill(ink.panel.alpha(0.9))
        .border(
            1.0,
            if focused {
                ink.accent.alpha(0.6)
            } else {
                ink.border
            },
        )
        .child(
            theme::txt(
                title,
                theme::T11M,
                if focused { ink.accent } else { ink.muted },
            )
            .max_w(220.0)
            .truncate_middle(),
        )
}

/// The `TextEdit` of `key`'s find query. The field's events can outlive the
/// attachment by a frame; they then land on a spare instead of panicking.
fn find_query<'a>(s: &'a mut State, key: &str) -> &'a mut rune::TextEdit {
    match s.attachments.get_mut(key) {
        Some(att) => &mut att.find.query,
        None => &mut s.find_idle,
    }
}

/// The find bar over a pane: query field, match count, case toggle,
/// prev/next/close — the editor's find bar, floated over the grid so the PTY
/// keeps its size.
fn find_bar(find: &FindState, ink: &Ink, key: &str) -> El {
    // The keys the handlers below each own.
    let [edit, change, input, case, prev, next, close] = std::array::from_fn(|_| key.to_string());
    let mut bar = row()
        .absolute(12.0, 12.0)
        .h(34.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(6.0)
        .border(1.0, ink.border)
        .fill(ink.panel.alpha(0.97));
    bar = bar.child(
        rune::text_input(&find.query, FIND_FONT)
            .label("Find")
            .single_line()
            .placeholder("Find", ink.muted)
            .w(180.0)
            .color(ink.text)
            .caret(ink.text, ink.accent.alpha(0.3))
            .on_edit(move |s: &mut State| find_query(s, &edit))
            .on_input_change(move |s: &mut State, _tx: &mut Tx| {
                s.with_attachment(&change, |att, ink| {
                    att.search_from_newest();
                    att.show_active(ink, &change);
                });
            })
            .on_input_key(
                move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| -> bool {
                    match ev.key {
                        rune::Key::Escape => {
                            s.close_terminal_find(&input, tx);
                            true
                        }
                        // Enter walks up to older output, as terminals
                        // search; Shift+Enter walks back down.
                        rune::Key::Enter => {
                            s.with_attachment(&input, |att, ink| {
                                att.step(ev.mods.shift, ink, &input)
                            });
                            true
                        }
                        _ => match crate::editor::code::find_option_letter(ev) {
                            Some(letter @ ('c' | 'w' | 'r')) => {
                                s.with_attachment(&input, |att, ink| {
                                    flip_option(&mut att.find.options, letter);
                                    att.search_from_newest();
                                    att.show_active(ink, &input);
                                });
                                true
                            }
                            _ => false,
                        },
                    }
                },
            ),
    );
    bar = bar.child(theme::txt(&find.count_label(), theme::T12, ink.muted).min_w(58.0));
    for (glyph, name, letter, on) in [
        ("Aa", "Match case", 'c', find.options.case_sensitive),
        ("ab", "Match whole word", 'w', find.options.whole_word),
        (".*", "Use regular expression", 'r', find.options.regex),
    ] {
        let key = case.clone();
        bar = bar.child(
            theme::search_toggle(
                glyph,
                name,
                &crate::editor::code::find_option_chord_label(letter),
                on,
                ink,
            )
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.with_attachment(&key, |att, ink| {
                    flip_option(&mut att.find.options, letter);
                    att.search_from_newest();
                    att.show_active(ink, &key);
                });
            }),
        );
    }
    bar = bar.child(
        theme::btn_sm("↑", None, false, ink)
            .label("Older match (Enter)")
            .help("Older match (Enter)")
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.with_attachment(&prev, |att, ink| att.step(false, ink, &prev));
            }),
    );
    bar = bar.child(
        theme::btn_sm("↓", None, false, ink)
            .label("Newer match (Shift+Enter)")
            .help("Newer match (Shift+Enter)")
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.with_attachment(&next, |att, ink| att.step(true, ink, &next));
            }),
    );
    bar.child(theme::btn_sm("Close", None, false, ink).on_press(
        move |s: &mut State, tx: &mut Tx| {
            s.close_terminal_find(&close, tx);
        },
    ))
}

/// Flip the find option a chord letter names.
fn flip_option(options: &mut app_core::text_search::SearchOptions, letter: char) {
    let flag = match letter {
        'c' => &mut options.case_sensitive,
        'w' => &mut options.whole_word,
        _ => &mut options.regex,
    };
    *flag = !*flag;
}

/// The marked text an input method is composing, over the cursor's cell.
/// An underline marks it, on the terminal's own background: without one the
/// cursor block and the text after the cursor show through the letters being
/// composed, and a Telex word reads as two words drawn on top of each other.
fn preedit_el(text: &str, ink: &Ink) -> El {
    theme::txt(text, term::term_font(), ink.text)
        .spans(vec![rune::Span::new(0, text.len()).underline(ink.accent)])
        .fill(ink.bg)
}

/// The pane's close progress: "Closing", the last error with Retry, and
/// Force kill once the stop has hung — the desktop's pane badge.
fn closing_badge(s: &State, ink: &Ink, pane: &Pane, key: &str) -> El {
    let mut badge = row()
        .absolute(12.0, 12.0)
        .gap(8.0)
        .items_center()
        .px(10.0)
        .py(6.0)
        .radius(6.0)
        .border(1.0, ink.border)
        .fill(ink.panel.alpha(0.95));
    badge = badge.child(theme::txt("Closing", theme::T11M, ink.text));
    if let Some(error) = &pane.close_error {
        badge = badge.child(
            theme::txt(error, theme::T11, ink.danger)
                .max_w(280.0)
                .truncate_middle()
                .help_when_truncated(error.clone()),
        );
        let retry_key = key.to_string();
        badge = badge.child(badge_button(
            "Retry",
            ink.text,
            ink,
            move |s: &mut State| {
                s.retry_pane_close(&retry_key);
            },
        ));
    }
    if s.pane_close_ready(key) {
        let kill_key = key.to_string();
        badge = badge.child(badge_button(
            "Force kill",
            ink.danger,
            ink,
            move |s: &mut State| {
                s.force_kill_pane(&kill_key);
            },
        ));
    }
    badge
}

/// A small pressable label inside the closing badge.
fn badge_button(label: &str, tone: Color, ink: &Ink, f: impl Fn(&mut State) + 'static) -> El {
    el().px(6.0)
        .py(2.0)
        .radius(4.0)
        .role("button")
        .label(label)
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .hover(tone.alpha(0.12))
        .child(theme::txt(label, theme::T11M, tone))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            f(s);
            crate::yield_focus(s, tx);
        })
}

/// Open `url` with the platform's opener, without waiting for it.
pub(crate) fn open_url(url: &str) {
    #[cfg(windows)]
    let opener = "explorer";
    #[cfg(not(windows))]
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Ok(mut child) = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_handle;
    use app_core::error::BridgeError;
    use protocol::session::{SessionInfo as DaemonInfo, SessionState as DaemonState};
    use std::sync::mpsc;

    #[test]
    fn a_pointer_maps_to_the_row_drawn_under_it() {
        // Before the grid was laid out, it sits at the padding.
        assert_eq!(
            grid_at(None, 8.0, 8.0 + 16.0 * 3.5, None, 8.0, 16.0),
            (3.5, 0.0)
        );
        // Laid out a row lower than the padding (the pane at y 100, the grid
        // at y 124): a pointer over the third drawn row is on row 2, not 3.
        let rects = PaneRects {
            pane: Some([200.0, 100.0, 600.0, 400.0]),
            grid: Some([208.0, 124.0, 584.0, 16.0 * 20.0]),
        };
        let (row, col) = grid_at(
            Some(&rects),
            8.0 + 8.0 * 4.5,
            24.0 + 16.0 * 2.5,
            None,
            8.0,
            16.0,
        );
        assert_eq!((row.floor(), col.floor()), (2.0, 4.0));
        // Half measured is not measured.
        let half = PaneRects {
            grid: None,
            ..rects
        };
        assert_eq!(grid_at(Some(&half), 8.0, 24.0, None, 8.0, 16.0).0, 1.0);
    }

    #[test]
    fn a_window_point_maps_to_the_grids_window_rect() {
        // The grid laid out at window y 124, its rows one cell apart: a
        // pointer at window y 124 + 2.5 rows is on row 2, whatever the
        // pane-local point says (a drawn origin a row off put it on row 3).
        let rects = PaneRects {
            pane: Some([200.0, 100.0, 600.0, 400.0]),
            grid: Some([208.0, 124.0, 584.0, 16.0 * 20.0]),
        };
        let window = [208.0 + 8.0 * 4.5, 124.0 + 16.0 * 2.5];
        let (row, col) = grid_at(Some(&rects), 0.0, 999.0, Some(window), 8.0, 16.0);
        assert_eq!((row.floor(), col.floor()), (2.0, 4.0));
        // Before the grid was laid out, the local point still counts.
        let unmeasured = PaneRects {
            grid: None,
            ..rects
        };
        let (row, _) = grid_at(Some(&unmeasured), 8.0, 24.0, Some(window), 8.0, 16.0);
        assert_eq!(row, 1.0);
    }

    fn state() -> State {
        State::new(test_handle())
    }

    fn daemon_session(state: DaemonState) -> DaemonInfo {
        DaemonInfo {
            id: SessionId::new(),
            title: "shell".into(),
            argv: vec!["/bin/zsh".into()],
            cwd: "/work/repo".into(),
            state,
            pid: None,
            exit_code: None,
            error: None,
            started_at: 1_700_000_000_000,
            ended_at: None,
        }
    }

    /// A running session in the scene, opened in its own tab.
    fn tabbed_session(s: &mut State, title: &str) -> (String, DaemonInfo) {
        let info = daemon_session(DaemonState::Running);
        let mut info = info;
        info.title = title.into();
        let key = crate::data::SessionInfo::key(info.id);
        s.upsert_session(info.clone());
        s.focus_session_tab(&key);
        (key, info)
    }

    fn give_agent(s: &mut State, key: &str, agent: &str) {
        let view = s
            .data
            .sessions
            .iter_mut()
            .find(|v| v.info.id == key)
            .unwrap();
        view.meta = Some(app_core::store::SessionMeta {
            session_id: key.to_owned(),
            project_id: None,
            agent: agent.into(),
            argv: vec![],
            cwd: "/work/repo".into(),
            title: String::new(),
            created_at: 0,
            workspace_id: None,
        });
    }

    #[test]
    fn a_loose_split_pane_gets_a_generated_name_like_a_new_tab() {
        let mut s = state();
        s.data.connected = true;
        let _ = tabbed_session(&mut s, "zen-sparrow");
        s.split_active(Direction::SideBySide);
        let Some(Pending::Create { launch, .. }) = s.pending.first() else {
            panic!("the split asked for a session");
        };
        assert!(
            sessions::is_generated_name(&launch.title),
            "not a bare shell name: {:?}",
            launch.title
        );
    }

    #[test]
    fn closing_a_running_agent_asks_first() {
        let mut s = state();
        let (agent, _) = tabbed_session(&mut s, "fix the parser");
        give_agent(&mut s, &agent, "claude");
        let agent_tab = s.active_tab;
        s.request_close_tab(agent_tab);
        assert!(
            !s.open_tabs[agent_tab].closing,
            "the agent keeps running until the user says"
        );
        assert_eq!(
            s.close_confirm,
            Some(CloseConfirm::Tab {
                tab: s.open_tabs[agent_tab].id.clone()
            })
        );
        let (agents, title) = s.close_confirm_subject().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(title, "fix the parser");
        // Cancel keeps the tab; asking again and confirming closes it.
        s.close_confirm = None;
        s.request_close_focused_pane();
        assert_eq!(s.close_confirm, Some(CloseConfirm::Session { key: agent }));
        s.confirm_close();
        assert!(s.close_confirm.is_none());
        assert!(
            collect_panes(&s.open_tabs[agent_tab].layout)[0]
                .closing_at
                .is_some()
        );
    }

    #[test]
    fn closing_a_live_shell_requires_confirmation_for_tab_and_pane() {
        let mut s = state();
        let (shell, mut info) = tabbed_session(&mut s, "zsh");
        give_agent(&mut s, &shell, "shell");
        let tab = s.active_tab;

        s.request_close_tab(tab);
        assert!(matches!(s.close_confirm, Some(CloseConfirm::Tab { .. })));
        assert!(!s.open_tabs[tab].closing);

        s.close_confirm = None;
        s.request_close_focused_pane();
        assert_eq!(
            s.close_confirm,
            Some(CloseConfirm::Session { key: shell.clone() })
        );
        assert!(!s.open_tabs[tab].closing);

        s.close_confirm = None;
        s.request_close_session(&shell);
        assert_eq!(s.close_confirm, Some(CloseConfirm::Session { key: shell }));
        assert!(!s.open_tabs[tab].closing);
        s.close_confirm = None;

        info.state = DaemonState::Exited;
        s.upsert_session(info);
        s.request_close_tab(tab);
        assert!(
            s.close_confirm.is_none(),
            "an ended shell closes immediately"
        );
        assert!(s.open_tabs[tab].closing);
    }

    /// An attachment whose terminal printed `line0` … `line99`, rows drawn.
    fn numbered_attachment() -> (Attachment, mpsc::Sender<crate::daemon::Output>) {
        let (tx, rx) = mpsc::channel();
        let (_ready_tx, ready_rx) =
            mpsc::channel::<Result<protocol::message::Response, BridgeError>>();
        let mut terminal = term::Terminal::new(SessionId::new(), rx, ready_rx);
        let data: String = (0..100).map(|n| format!("line{n}\r\n")).collect();
        tx.send(crate::daemon::Output {
            seq: 0,
            data: data.into_bytes(),
        })
        .unwrap();
        terminal.feed();
        let mut att = Attachment::new(terminal, term::TERM_COLS, term::TERM_ROWS);
        let ink = Ink::new();
        while att.term.hold().is_some() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let lines = att.term.lines(&ink).to_vec();
        att.set_lines(&lines, "k");
        (att, tx)
    }
    fn marked(att: &Attachment) -> Vec<(usize, term::Mark)> {
        att.marks
            .iter()
            .enumerate()
            .flat_map(|(row, marks)| marks.iter().map(move |m| (row, *m)))
            .collect()
    }
    #[test]
    fn find_marks_every_match_on_screen_and_scrolls_to_the_current_one() {
        let (mut att, _tx) = numbered_attachment();
        att.find.open_panel();
        att.find.set_query("line7");
        att.search();
        // `line7` is in the history and `line70`…`line79` on screen.
        assert_eq!(att.find.matches.len(), 11);
        assert_eq!(att.find.count_label(), "1 of 11");
        let on_screen = marked(&att);
        assert_eq!(on_screen.len(), 10, "only the rows shown are marked");
        assert!(on_screen.iter().all(|(_, m)| !m.current));
        assert!(on_screen.iter().all(|(_, m)| (m.start, m.end) == (0, 5)));
        att.show_active(&Ink::new(), "k");
        let shown = marked(&att);
        let current: Vec<_> = shown.iter().filter(|(_, m)| m.current).collect();
        assert_eq!(current.len(), 1, "the first match scrolled into view");
        assert_eq!(att.lines[current[0].0].text().trim_end(), "line7");
    }
    #[test]
    fn find_steps_both_ways_and_wraps() {
        let (mut att, _tx) = numbered_attachment();
        att.find.open_panel();
        att.find.set_query("line7");
        att.search();
        let ink = Ink::new();
        att.step(false, &ink, "k");
        assert_eq!(
            att.find.count_label(),
            "11 of 11",
            "back from the first wraps"
        );
        att.step(true, &ink, "k");
        assert_eq!(
            att.find.count_label(),
            "1 of 11",
            "forward from the last wraps"
        );
        let current = marked(&att).into_iter().find(|(_, m)| m.current);
        assert!(current.is_some(), "the current match is on screen");
    }
    #[test]
    fn a_found_grid_that_moved_on_is_neither_drawn_nor_followed_until_searched_again() {
        let (mut att, tx) = numbered_attachment();
        att.find.open_panel();
        att.find.set_query("line7");
        att.search();
        assert_eq!(att.search_wait(), None, "fresh matches wait for nothing");
        tx.send(crate::daemon::Output {
            seq: att.term.next_seq,
            data: b"line7 again\r\n".to_vec(),
        })
        .unwrap();
        att.term.feed();
        let ink = Ink::new();
        while att.term.hold().is_some() {
            std::thread::sleep(Duration::from_millis(2));
        }
        let lines = att.term.lines(&ink).to_vec();
        att.set_lines(&lines, "k");
        assert!(marked(&att).is_empty(), "stale matches are not drawn");
        assert!(att.search_wait().is_some(), "the new output is searched");
        att.search();
        assert_eq!(att.find.matches.len(), 12, "the new line counts");
        assert_eq!(att.search_wait(), None);
    }
    #[test]
    fn closing_the_find_bar_clears_the_marks_and_keeps_the_query() {
        let (mut att, _tx) = numbered_attachment();
        att.find.open_panel();
        att.find.set_query("line7");
        att.search();
        assert!(!marked(&att).is_empty());
        att.close_find();
        assert!(marked(&att).is_empty());
        assert!(!att.find.open);
        assert_eq!(att.find.query.text, "line7", "the query waits for ⌘F");
        assert_eq!(att.search_wait(), None, "a closed bar searches nothing");
    }
    #[test]
    fn an_empty_query_marks_nothing() {
        let (mut att, _tx) = numbered_attachment();
        att.find.open_panel();
        att.search();
        assert!(marked(&att).is_empty());
        assert_eq!(att.find.count_label(), "");
    }
    fn pane(layout: &Layout) -> &Pane {
        match layout {
            Layout::Pane(p) => p,
            Layout::Split(_) => panic!("expected a single pane"),
        }
    }

    // -- The tree ------------------------------------------------------------

    #[test]
    fn split_layout_turns_the_pane_into_a_5050_split() {
        let first = new_pane("a");
        let layout = Layout::Pane(first.clone());
        let split = split_layout(&layout, &first.id, Direction::SideBySide, "b").unwrap();
        let Layout::Split(s) = &split else {
            panic!("expected a split");
        };
        assert_eq!(s.direction, Direction::SideBySide);
        assert_eq!(s.ratio, 0.5);
        assert_eq!(collect_panes(&split).len(), 2);
        assert_eq!(pane_by_id(&split, &pane_id("b")).unwrap().session, "b");
    }

    #[test]
    fn split_layout_nests_inside_a_split_and_refuses_bad_targets() {
        let a = new_pane("a");
        let layout = Layout::Pane(a.clone());
        let split = split_layout(&layout, &a.id, Direction::SideBySide, "b").unwrap();
        // Splitting the right pane nests a second split on that side.
        let nested = split_layout(&split, &pane_id("b"), Direction::Stacked, "c").unwrap();
        let Layout::Split(root) = &nested else {
            panic!("expected a split");
        };
        assert!(matches!(&*root.second, Layout::Split(_)));
        assert_eq!(collect_panes(&nested).len(), 3);
        // A missing pane or a closing one refuses the split.
        assert!(split_layout(&nested, "pane-nope", Direction::SideBySide, "d").is_none());
        let mut closing = nested.clone();
        if let Layout::Split(s) = &mut closing
            && let Layout::Pane(p) = &mut *s.first
        {
            p.closing_at = Some(1);
        }
        assert!(split_layout(&closing, &pane_id("a"), Direction::SideBySide, "d").is_none());
    }

    #[test]
    fn remove_pane_collapses_the_split_around_it() {
        let a = new_pane("a");
        let layout =
            split_layout(&Layout::Pane(a.clone()), &a.id, Direction::SideBySide, "b").unwrap();
        // Removing the added pane leaves the original pane alone.
        let left = remove_pane(&layout, "b").unwrap();
        assert!(matches!(left, Layout::Pane(_)));
        assert_eq!(pane(&left).session, "a");
        // Removing the only pane empties the tree.
        assert!(remove_pane(&left, "a").is_none());
        // In a three-pane tree, removing the middle keeps the outer split.
        let three = split_layout(&layout, &pane_id("b"), Direction::Stacked, "c").unwrap();
        let two = remove_pane(&three, "b").unwrap();
        assert_eq!(collect_panes(&two).len(), 2);
        assert!(pane_by_session(&two, "b").is_none());
    }

    #[test]
    fn minimum_dimension_and_ratio_bounds_follow_the_desktop() {
        let a = new_pane("a");
        let layout =
            split_layout(&Layout::Pane(a.clone()), &a.id, Direction::SideBySide, "b").unwrap();
        let Layout::Split(s) = &layout else {
            panic!("expected a split");
        };
        // Along the split's axis the minimums add with the separator;
        // across it they take the larger child.
        assert_eq!(
            minimum_dimension(&layout, true),
            2.0 * MIN_PANE_PX + SPLITTER_PX
        );
        assert_eq!(minimum_dimension(&layout, false), MIN_PANE_PX);
        // At 800 pt the bounds keep both panes >= MIN_PANE_PX.
        let (min, max) = ratio_bounds(&s.first, &s.second, s.direction, 800.0);
        assert!((min - MIN_PANE_PX / (800.0 - SPLITTER_PX)).abs() < 0.001);
        assert!((max - (1.0 - MIN_PANE_PX / (800.0 - SPLITTER_PX))).abs() < 0.001);
        assert!(max > min);
        // Too small for both minimums: recentre.
        let (min, max) = ratio_bounds(&s.first, &s.second, s.direction, 100.0);
        assert_eq!((min, max), (0.5, 0.5));
    }

    // -- Focus and selection ---------------------------------------------------

    #[test]
    fn activating_a_tab_selects_its_active_pane() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let (b, _) = tabbed_session(&mut s, "second");
        assert_eq!(s.selected_session.as_deref(), Some(b.as_str()));
        s.activate_tab(0);
        assert_eq!(s.selected_session.as_deref(), Some(a.as_str()));
        assert_eq!(s.active_workspace.is_some(), s.session_by_key(&a).is_some());
    }

    // -- Placement -------------------------------------------------------------

    #[test]
    fn a_split_placement_lands_the_new_session_as_a_pane() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let info = daemon_session(DaemonState::Running);
        let key = crate::data::SessionInfo::key(info.id);
        // Drive the real reply path: a Pending::Create whose placement is
        // the active tab's only pane.
        let (reply_tx, reply_rx) = mpsc::channel();
        let tab = s.open_tabs[0].id.clone();
        let pane = pane_id(&a);
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Split {
                tab,
                pane,
                direction: Direction::SideBySide,
            },
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info.clone())).unwrap();
        assert!(s.drain_pending());
        // One tab, a split layout, the new session focused.
        assert_eq!(s.open_tabs.len(), 1);
        let tab = &s.open_tabs[0];
        assert!(matches!(tab.layout, Layout::Split(_)));
        assert_eq!(collect_panes(&tab.layout).len(), 2);
        assert_eq!(tab.active_pane, pane_id(&key));
        assert_eq!(s.selected_session.as_deref(), Some(key.as_str()));
    }

    #[test]
    fn a_split_placement_with_a_missing_tab_falls_back_to_a_new_tab() {
        let mut s = state();
        let (_a, _) = tabbed_session(&mut s, "first");
        let info = daemon_session(DaemonState::Running);
        let key = crate::data::SessionInfo::key(info.id);
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Split {
                tab: "tab-gone".into(),
                pane: "pane-gone".into(),
                direction: Direction::SideBySide,
            },
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info)).unwrap();
        s.drain_pending();
        assert_eq!(s.open_tabs.len(), 2);
        assert_eq!(s.selected_session.as_deref(), Some(key.as_str()));
        assert!(matches!(s.open_tabs[1].layout, Layout::Pane(_)));
    }

    #[test]
    fn a_tab_placement_opens_and_selects_a_fresh_tab() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let info = daemon_session(DaemonState::Running);
        let key = crate::data::SessionInfo::key(info.id);
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Tab,
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info)).unwrap();
        s.drain_pending();
        assert_eq!(s.open_tabs.len(), 2);
        assert_eq!(s.active_tab, 1);
        assert_eq!(s.selected_session.as_deref(), Some(key.as_str()));
        assert_ne!(s.open_tabs[1].id, s.open_tabs[0].id);
        let _ = a;
    }

    // -- The close lifecycle -----------------------------------------------------

    #[test]
    fn closing_a_pane_stops_its_session_then_waits() {
        let mut s = state();
        s.data.connected = true;
        let (key, _) = tabbed_session(&mut s, "first");
        let tab = s.open_tabs[0].id.clone();
        let pane = pane_id(&key);
        s.begin_close_pane(&tab, &pane);
        // The pane is marked closing and the tab (single pane) too.
        let marked = match &s.open_tabs[0].layout {
            Layout::Pane(p) => p.closing_at.is_some(),
            _ => false,
        };
        assert!(marked);
        assert!(s.open_tabs[0].closing);
        // The poll issues the force stop once.
        assert!(s.poll_closes());
        let pane = match &s.open_tabs[0].layout {
            Layout::Pane(p) => p,
            _ => panic!("expected a pane"),
        };
        assert!(pane.stop_requested_at.is_some());
        assert!(s.close_inflight.contains(&key));
        assert!(s.pending.iter().any(|p| matches!(p, Pending::Stop { .. })));
        // A second poll does not re-issue while the stop is in flight.
        let pending_before = s.pending.len();
        assert!(!s.poll_closes());
        assert_eq!(s.pending.len(), pending_before);
    }

    #[test]
    fn an_exited_closing_session_is_deleted_and_the_pane_collapses() {
        let mut s = state();
        s.data.connected = true;
        let (a, _) = tabbed_session(&mut s, "first");
        let (b, mut info_b) = tabbed_session(&mut s, "second");
        // B's session already exited: its close goes straight to delete.
        info_b.state = DaemonState::Exited;
        s.upsert_session(info_b);
        s.begin_close_tab(1);
        assert!(s.poll_closes());
        assert!(
            s.pending
                .iter()
                .any(|p| matches!(p, Pending::Delete { key: k, .. } if *k == b))
        );
        // The delete reply lands: the tab and its pane are gone.
        let (reply_tx, reply_rx) = mpsc::channel();
        // The auto-issued pending resolves Err on a disconnected daemon;
        // swap in a resolvable one to drive the success path.
        s.pending.retain(|p| !matches!(p, Pending::Delete { .. }));
        s.pending.push(Pending::Delete {
            reply: reply_rx,
            key: b.clone(),
        });
        reply_tx.send(Ok(serde_json::json!({}))).unwrap();
        assert!(s.drain_pending());
        assert_eq!(s.open_tabs.len(), 1);
        assert!(!s.session_placed(&b));
        assert!(s.session_placed(&a));
        assert_eq!(s.selected_session.as_deref(), Some(a.as_str()));
    }

    #[test]
    fn a_delete_error_stays_on_the_pane_until_retry() {
        let mut s = state();
        s.data.connected = true;
        let (key, mut info) = tabbed_session(&mut s, "first");
        info.state = DaemonState::Exited;
        s.upsert_session(info);
        let tab = s.open_tabs[0].id.clone();
        let pane = pane_id(&key);
        s.begin_close_pane(&tab, &pane);
        assert!(s.poll_closes());
        // The daemon refuses the delete: the pane keeps the error.
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.retain(|p| !matches!(p, Pending::Delete { .. }));
        s.pending.push(Pending::Delete {
            reply: reply_rx,
            key: key.clone(),
        });
        reply_tx
            .send(Err(BridgeError::new(
                app_core::error::Code::Daemon(protocol::message::ErrorCode::Malformed),
                "cannot delete",
            )))
            .unwrap();
        assert!(s.drain_pending());
        let pane = match &s.open_tabs[0].layout {
            Layout::Pane(p) => p,
            _ => panic!("expected a pane"),
        };
        assert!(pane.close_error.is_some());
        // While the error stands the poll leaves the pane alone.
        let pending_before = s.pending.len();
        assert!(!s.poll_closes());
        assert_eq!(s.pending.len(), pending_before);
        // Retry clears it and the poll issues the delete again.
        s.retry_pane_close(&key);
        assert!(s.poll_closes());
        assert!(
            s.pending
                .iter()
                .any(|p| matches!(p, Pending::Delete { .. }))
        );
    }

    #[test]
    fn removing_a_session_everywhere_collapses_its_pane() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        // Split A's tab with a third session placed like a create reply.
        let info = daemon_session(DaemonState::Running);
        let c = crate::data::SessionInfo::key(info.id);
        s.upsert_session(info.clone());
        let tab = s.open_tabs[0].id.clone();
        let pane_a = pane_id(&a);
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Split {
                tab,
                pane: pane_a.clone(),
                direction: Direction::SideBySide,
            },
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info)).unwrap();
        s.drain_pending();
        assert!(matches!(s.open_tabs[0].layout, Layout::Split(_)));
        // Deleting C collapses the split back to A's single pane and the
        // selection lands on A — the pane that remains.
        s.remove_session_everywhere(&c);
        assert_eq!(s.open_tabs.len(), 1);
        assert!(matches!(s.open_tabs[0].layout, Layout::Pane(_)));
        assert_eq!(s.selected_session.as_deref(), Some(a.as_str()));
        assert!(!s.session_placed(&c));
    }

    #[test]
    fn the_daemon_list_reconcile_drops_orphaned_panes() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        // The daemon's list no longer knows the session: the pane goes.
        s.data.sessions.clear();
        s.reconcile_panes();
        assert!(s.open_tabs.is_empty());
        assert_eq!(s.selected_session, None);
        let _ = a;
    }

    #[test]
    fn a_new_attachment_starts_at_the_measured_pane_grid() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        s.data.connected = true;
        // The pane was measured before the attachment existed.
        s.pane_grids.insert(a.clone(), (90, 20));
        assert!(s.sync_terminals());
        let att = &s.attachments[&a];
        assert_eq!((att.cols, att.rows), (90, 20));
        assert_eq!(att.term.size(), (90, 20));
    }

    #[test]
    fn an_unmeasured_pane_does_not_attach_yet() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        s.data.connected = true;
        assert!(!s.sync_terminals());
        assert!(!s.sync_terminals());
        assert!(!s.attachments.contains_key(&a));
        // Nor does it subscribe: a subscription nobody keeps makes the daemon
        // replay the session's output into a dropped channel, every poll.
        assert_eq!(s.output_subscribes, 0);
        s.pane_grids.insert(a.clone(), (90, 20));
        assert!(s.sync_terminals());
        assert!(s.attachments.contains_key(&a));
        assert_eq!(s.output_subscribes, 1);
    }

    #[test]
    fn a_terminal_attaches_after_the_pty_was_sized_to_its_pane() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        s.data.connected = true;
        s.pane_grids.insert(a.clone(), (90, 20));
        assert!(s.sync_terminals());
        // The size went to the daemon ahead of the subscribe, so the first paint
        // is of the pane's size, and the next poll does not send it again.
        assert_eq!(s.attachments[&a].pty, (90, 20));
    }

    #[test]
    fn terminal_attachments_outlive_the_tab_and_the_view() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let (b, _) = tabbed_session(&mut s, "second");
        s.data.connected = true;
        s.pane_grids.insert(a.clone(), (90, 20));
        s.pane_grids.insert(b.clone(), (90, 20));
        // Every measured pane of every tab attaches, not only the active one.
        assert!(s.sync_terminals());
        assert!(s.attachments.contains_key(&a));
        assert!(s.attachments.contains_key(&b));
        // Switching tabs or leaving the Terminal view keeps the grids (and
        // their scrollback): nothing detaches, nothing re-attaches.
        s.activate_tab(0);
        s.view = crate::View::Editor;
        assert!(!s.sync_terminals());
        assert!(s.attachments.contains_key(&a));
        assert!(s.attachments.contains_key(&b));
        // A pane that left every tab detaches.
        s.remove_session_everywhere(&b);
        assert!(s.sync_terminals());
        assert!(!s.attachments.contains_key(&b));
    }

    #[test]
    fn attachments_render_their_own_output() {
        let mut s = state();
        let (key, info) = tabbed_session(&mut s, "first");
        let (tx_out, rx) = mpsc::channel();
        let (_ready_tx, ready_rx) = mpsc::channel();
        let mut terminal = term::Terminal::new(info.id, rx, ready_rx);
        tx_out
            .send(crate::daemon::Output {
                seq: 0,
                data: b"hello\r\n".to_vec(),
            })
            .unwrap();
        terminal.feed();
        s.attachments.insert(
            key.clone(),
            Attachment::new(terminal, term::TERM_COLS, term::TERM_ROWS),
        );
        // poll_terminals needs a Tx; drive it through a runtime update.
        let mut rt = rune::Runtime::new(
            s,
            |_: &State, _: &mut rune::Cx<State>| el(),
            (800.0, 600.0),
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, tx| {
            s.poll_terminals(tx);
        });
        rt.update(|s, _| {
            let att = s.attachments.get(&key).unwrap();
            assert!(!att.lines.is_empty());
            assert_eq!(att.lines[0].text().trim_end(), "hello");
        });
    }

    #[test]
    fn split_ratio_clamps_and_measured_bounds_apply() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let info = daemon_session(DaemonState::Running);
        let key = crate::data::SessionInfo::key(info.id);
        let tab = s.open_tabs[0].id.clone();
        let pane = pane_id(&a);
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Split {
                tab,
                pane,
                direction: Direction::SideBySide,
            },
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info)).unwrap();
        s.drain_pending();
        let split_id = match &s.open_tabs[0].layout {
            Layout::Split(split) => split.id.clone(),
            _ => panic!("expected a split"),
        };
        // Out-of-range stores clamp to 0.05..0.95.
        s.set_split_ratio(&split_id, 2.0);
        assert_eq!(s.split_ratio(&split_id), Some(0.95));
        s.set_split_ratio(&split_id, -1.0);
        assert_eq!(s.split_ratio(&split_id), Some(0.05));
        // Arrow keys step the ratio.
        s.set_split_ratio(&split_id, 0.5);
        s.adjust_split(&split_id, 1);
        assert!((s.split_ratio(&split_id).unwrap() - 0.525).abs() < 1e-6);
        s.adjust_split(&split_id, -2);
        assert!((s.split_ratio(&split_id).unwrap() - 0.475).abs() < 1e-6);
        // Home/End jump to the stored bounds before any layout.
        s.jump_split(&split_id, true);
        assert_eq!(s.split_ratio(&split_id), Some(0.95));
        s.jump_split(&split_id, false);
        assert_eq!(s.split_ratio(&split_id), Some(0.05));
        let _ = key;
    }

    #[test]
    fn removing_an_earlier_tab_keeps_the_active_one_selected() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        let (b, _) = tabbed_session(&mut s, "second");
        let (_c, _) = tabbed_session(&mut s, "third");
        s.activate_tab(1); // B
        assert_eq!(s.selected_session.as_deref(), Some(b.as_str()));
        // Deleting A drops its tab before B's: the index shifts, and the
        // selection must stay on B — the bug landed it on C.
        s.remove_session_everywhere(&a);
        assert_eq!(s.open_tabs.len(), 2);
        assert!(!s.session_placed(&a));
        assert_eq!(s.selected_session.as_deref(), Some(b.as_str()));
        // Keyboard input still targets B's session.
        assert_eq!(s.focused_terminal_session(), s.session_id(&b));
    }

    #[test]
    fn a_reconcile_that_drops_neighbours_keeps_the_active_tab() {
        let mut s = state();
        let (_a, _) = tabbed_session(&mut s, "first");
        let (b, _) = tabbed_session(&mut s, "second");
        let (_c, _) = tabbed_session(&mut s, "third");
        let (d, _) = tabbed_session(&mut s, "fourth");
        s.activate_tab(1); // B
        // The daemon's list lost A and C: their tabs drop from both sides
        // of B's, and B stays the selected tab — the bug left it on D.
        s.data
            .sessions
            .retain(|view| view.info.id == b || view.info.id == d);
        s.reconcile_panes();
        assert_eq!(s.open_tabs.len(), 2);
        assert!(s.session_placed(&b));
        assert!(s.session_placed(&d));
        assert_eq!(s.selected_session.as_deref(), Some(b.as_str()));
        assert_eq!(s.focused_terminal_session(), s.session_id(&b));
    }

    #[test]
    fn saved_tabs_come_back_as_the_same_split_layout() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "a");
        let (b, _) = tabbed_session(&mut s, "b");
        let (c, _) = tabbed_session(&mut s, "c");
        let (d, _) = tabbed_session(&mut s, "d");
        // Tab 0 holds a | (b over c); d stays a tab of its own.
        s.open_tabs.truncate(1);
        let tab = s.open_tabs[0].id.clone();
        s.open_tabs[0].layout = Layout::Pane(new_pane(&a));
        s.place_session(
            &b,
            "b",
            Placement::Split {
                tab: tab.clone(),
                pane: pane_id(&a),
                direction: Direction::SideBySide,
            },
        );
        s.place_session(
            &c,
            "c",
            Placement::Split {
                tab: tab.clone(),
                pane: pane_id(&b),
                direction: Direction::Stacked,
            },
        );
        s.place_session(&d, "d", Placement::Tab);
        let saved = s.tabs_snapshot();
        let shape = |s: &State| {
            s.open_tabs
                .iter()
                .map(|t| serde_json::to_string(&Shape::of(&t.layout)).unwrap())
                .collect::<Vec<_>>()
        };
        let before = shape(&s);

        // A restart: no tabs, the setting and the session list arrive.
        s.open_tabs.clear();
        s.tabs_saved = None;
        s.tabs_pending = Some(Some(saved.clone()));
        s.restore_tabs();
        assert!(s.open_tabs.is_empty(), "waits for the session list");
        s.sessions_loaded = true;
        s.restore_tabs();
        assert_eq!(shape(&s), before);
        assert_eq!(s.tabs_snapshot(), saved);

        // A session that is gone collapses its split onto the pane beside it.
        s.open_tabs.clear();
        s.tabs_saved = None;
        s.tabs_pending = Some(Some(saved));
        s.data.sessions.retain(|view| view.info.id != b);
        s.restore_tabs();
        let panes: Vec<&str> = collect_panes(&s.open_tabs[0].layout)
            .iter()
            .map(|p| p.session.as_str())
            .collect();
        assert_eq!(panes, [a.as_str(), c.as_str()]);
    }

    #[test]
    fn terminal_layout_save_retries_after_the_queue_refuses_it() {
        let mut s = state();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        tabbed_session(&mut s, "shell");
        s.save_tabs_if_changed();
        assert!(jobs.try_recv().is_err(), "startup must wait for restore");

        s.tabs_saved = Some("[]".into());
        while s.editor.backend.send(Job::project(Req::Agents)) {}

        s.save_tabs_if_changed();
        while jobs.try_recv().is_ok() {}
        s.save_tabs_if_changed();
        assert!(jobs.try_recv().is_err(), "queue retries are paced");
        s.clock += 2.0;
        s.save_tabs_if_changed();

        assert!(
            matches!(jobs.try_recv().map(|job| job.req),
                Ok(Req::SetSetting { key, value }) if key == TABS_KEY && value.contains("shell")
            ),
            "an unchanged layout must be queued once the worker has room"
        );
    }

    #[test]
    fn terminal_layout_save_retries_after_storage_fails() {
        let mut s = state();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        s.tabs_saved = Some("[]".into());
        tabbed_session(&mut s, "shell");
        s.save_tabs_if_changed();

        let write = jobs.try_recv().unwrap();
        let failed = backend::run_job(&None, &write);
        assert!(failed.result.is_err());
        s.apply_reply(failed);

        s.save_tabs_if_changed();
        assert!(jobs.try_recv().is_err(), "storage retries are paced");
        s.clock += 2.0;
        s.save_tabs_if_changed();
        let retry = jobs
            .try_recv()
            .expect("an unchanged layout must be retried");
        let dir = app_core::test_support::TempDir::new("terminal-layout-save");
        let storage = Some(app_core::store::Storage::open(dir.path()));
        let reply = backend::run_job(&storage, &retry);
        assert!(reply.result.is_ok());
        s.apply_reply(reply);

        let stored = app_core::store::Store::open(dir.path())
            .unwrap()
            .get_setting(TABS_KEY)
            .unwrap()
            .unwrap();
        assert!(stored.contains("shell"));
        s.save_tabs_if_changed();
        assert!(
            jobs.try_recv().is_err(),
            "a saved layout is not queued again"
        );
    }

    #[test]
    fn a_failed_layout_read_is_retried_and_nothing_is_saved_before_it_succeeds() {
        let mut s = state();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        s.sessions_loaded = true;
        let read = || {
            Job::project(Req::GetSetting {
                key: TABS_KEY.to_string(),
            })
        };
        let failed = backend::run_job(&None, &read());
        assert!(failed.result.is_err());
        s.apply_reply(failed);
        assert!(s.tabs_saved.is_none() && s.tabs_read_due);

        tabbed_session(&mut s, "shell");
        s.save_tabs_if_changed();
        assert!(
            jobs.try_recv().is_err(),
            "the retry is paced and nothing is written"
        );
        s.clock += 2.0;
        s.save_tabs_if_changed();
        let retry = jobs.try_recv().expect("the read is asked again");
        assert!(matches!(retry.req, Req::GetSetting { .. }));
        assert!(jobs.try_recv().is_err());
    }

    #[test]
    fn terminal_layout_save_queues_the_latest_order_before_quit() {
        let mut s = state();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        tabbed_session(&mut s, "first");
        tabbed_session(&mut s, "second");
        s.tabs_saved = Some(s.tabs_snapshot());

        s.move_tab(0, 1);
        s.save_tabs_if_changed();
        let first_write = jobs.try_recv().unwrap();
        s.move_tab(0, 1); // Back to the last saved order, but a different order is in flight.
        s.save_tabs_if_changed();
        assert!(jobs.try_recv().is_err(), "normal polls wait for the reply");
        s.queue_tabs_save();
        let quit_write = jobs.try_recv().expect("quit queues the latest order");

        let dir = app_core::test_support::TempDir::new("terminal-layout-quit");
        let storage = Some(app_core::store::Storage::open(dir.path()));
        for write in [first_write, quit_write] {
            assert!(backend::run_job(&storage, &write).result.is_ok());
        }
        let stored = app_core::store::Store::open(dir.path())
            .unwrap()
            .get_setting(TABS_KEY)
            .unwrap()
            .unwrap();
        let tabs: Vec<SavedTab> = serde_json::from_str(&stored).unwrap();
        let titles: Vec<_> = tabs.iter().map(|tab| tab.title.as_str()).collect();
        assert_eq!(titles, ["first", "second"]);
    }

    #[test]
    fn moving_a_tab_reorders_it_and_keeps_the_active_tab() {
        let mut s = state();
        for name in ["a", "b", "c"] {
            tabbed_session(&mut s, name);
        }
        let ids: Vec<String> = s.open_tabs.iter().map(|t| t.id.clone()).collect();
        s.activate_tab(1); // b
        s.move_tab(0, 2); // a goes last
        let order: Vec<&str> = s.open_tabs.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, [&ids[1], &ids[2], &ids[0]]);
        assert_eq!(s.open_tabs[s.active_tab].id, ids[1], "b is still active");
        s.move_tab(2, 0); // and back first
        assert_eq!(s.open_tabs[0].id, ids[0]);
        assert_eq!(s.open_tabs[s.active_tab].id, ids[1]);
        s.move_tab(0, 9); // out of range: nothing moves
        assert_eq!(s.open_tabs[0].id, ids[0]);
    }

    #[test]
    fn removing_the_active_tab_focuses_the_next_survivor() {
        let mut s = state();
        let (_a, _) = tabbed_session(&mut s, "first");
        let (b, _) = tabbed_session(&mut s, "second");
        let (c, _) = tabbed_session(&mut s, "third");
        s.activate_tab(1); // B
        // The active tab itself goes: the tab that slid into its slot
        // takes the focus — C here, like the desktop's neighbouring focus.
        s.remove_session_everywhere(&b);
        assert_eq!(s.open_tabs.len(), 2);
        assert_eq!(s.selected_session.as_deref(), Some(c.as_str()));
    }

    #[test]
    fn the_separator_drag_moves_only_along_the_splits_axis() {
        // A SideBySide split's separator drags horizontally (dx); a
        // Stacked one's vertically (dy). A diagonal drag's off-axis part
        // moves nothing.
        assert_eq!(axis_delta(120.0, -40.0, true), 120.0);
        assert_eq!(axis_delta(120.0, -40.0, false), -40.0);
        assert_eq!(axis_delta(0.0, 60.0, true), 0.0);
        assert_eq!(axis_delta(75.0, 0.0, false), 0.0);
    }

    #[test]
    fn keyboard_input_goes_to_the_focused_panes_session() {
        let mut s = state();
        let (a, _) = tabbed_session(&mut s, "first");
        // The focused pane's session is the keyboard target.
        assert_eq!(s.focused_terminal_session(), s.session_id(&a));
        // Focus the other pane after a split: the target follows.
        let info = daemon_session(DaemonState::Running);
        let key = crate::data::SessionInfo::key(info.id);
        let tab = s.open_tabs[0].id.clone();
        let pane = pane_id(&a);
        let (reply_tx, reply_rx) = mpsc::channel();
        s.pending.push(Pending::Create {
            reply: reply_rx,
            launch: SessionLaunch {
                argv: vec!["/bin/zsh".into()],
                cwd: "/work/repo".into(),
                project_id: None,
                agent: "shell".into(),
                title: String::new(),
            },
            placement: Placement::Split {
                tab,
                pane,
                direction: Direction::SideBySide,
            },
            workspace_id: None,
            handoff: None,
            show: false,
        });
        reply_tx.send(Ok(info)).unwrap();
        s.drain_pending();
        assert_eq!(s.focused_terminal_session(), s.session_id(&key));
        // Focus the first pane again: the target moves back.
        s.focus_pane(&s.open_tabs[0].id.clone(), &pane_id(&a));
        assert_eq!(s.focused_terminal_session(), s.session_id(&a));
        assert_eq!(s.selected_session.as_deref(), Some(a.as_str()));
    }
}
