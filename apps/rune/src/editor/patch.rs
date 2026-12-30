//! Shared patch pane: one renderer for the Changes per-file diff, the
//! History commit diff and the Stashes stash diff. It binds the real
//! `rune_kit::diff::DiffState`/`DiffView` (unified/split, folding, keyboard
//! navigation, selection, syntax highlighting) — never a custom diff
//! renderer — and layers the binary/truncated/empty notices plus the
//! changed-file name list on top, matching the desktop `DiffPatch`.
//!
//! The `DiffState` for each pane lives in `EditorState`
//! (`changes.diff` / `history.diff` / `stashes.diff`); the backend parses
//! `patch.raw` into it via `diff::parse` + `set_files` when the matching
//! reply lands. This module only reads it.

use std::borrow::Cow;

use app_core::git_view::StatusEntry;
use rune::{El, Tx, col, el, row};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FindMark, LineRef, Side};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar};

use crate::State;
use crate::editor::state::Patch;
use crate::theme::{self, Ink, STATE_SPRING, T11M_LH, T12, T12M, T12TN};

/// Which section's diff the pane renders.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Pane {
    Changes,
    History,
    Stashes,
}

impl Pane {
    pub fn label(self) -> &'static str {
        match self {
            Pane::Changes => "changes",
            Pane::History => "history",
            Pane::Stashes => "stashes",
        }
    }
    /// Empty-state hint when nothing is selected/loaded yet.
    fn empty_hint(self) -> &'static str {
        match self {
            Pane::Changes => "Select a changed file to see its diff",
            Pane::History => "Select a commit to see its diff",
            Pane::Stashes => "Select a stash to see its diff",
        }
    }
    fn loading_label(self) -> &'static str {
        match self {
            Pane::Changes => "Loading diff…",
            Pane::History => "Loading commit…",
            Pane::Stashes => "Loading stash…",
        }
    }
}

// ---------------------------------------------------------------------------
// State accessors (seam: `*.diff` DiffState fields are added to EditorState
// by the integrator; backends fill them with `set_files(parse(&patch.raw))`)
// ---------------------------------------------------------------------------

fn diff_state(s: &State, pane: Pane) -> &DiffState {
    match pane {
        Pane::Changes => &s.editor.changes.diff,
        Pane::History => &s.editor.history.diff,
        Pane::Stashes => &s.editor.stashes.diff,
    }
}

fn diff_state_mut(s: &mut State, pane: Pane) -> &mut DiffState {
    pane_diff_mut(&mut s.editor, pane)
}

fn pane_diff_mut(e: &mut crate::editor::state::EditorState, pane: Pane) -> &mut DiffState {
    match pane {
        Pane::Changes => &mut e.changes.diff,
        Pane::History => &mut e.history.diff,
        Pane::Stashes => &mut e.stashes.diff,
    }
}

// ---------------------------------------------------------------------------
// Find in a diff (⌘F while a diff shows)
// ---------------------------------------------------------------------------

/// Marks drawn at most; navigation still covers every match.
const MAX_DIFF_MARKS: usize = 5000;

/// The find bar over one pane's diff: the query and its matches over the
/// diff's lines joined into one text.
#[derive(Default)]
pub struct DiffFind {
    /// The pane the bar shows on; `None` while closed.
    pub pane: Option<Pane>,
    pub find: crate::editor::find::FindState,
    text: String,
    /// Per line: file, side, number, and where its text starts in `text`.
    rows: Vec<(usize, Side, u32, usize)>,
}

impl DiffFind {
    /// Rebuild the text from `diff`'s lines, find the query in it, and mark
    /// the matches. `near` lands on the first match from the visible file;
    /// otherwise the current match is kept when it still exists.
    fn rebuild(&mut self, diff: &mut DiffState, near: bool) {
        self.text.clear();
        self.rows.clear();
        let visible = diff.visible_file();
        let mut origin = None;
        for (file, side, line, text) in diff.lines() {
            if origin.is_none() && file >= visible {
                origin = Some(self.text.len());
            }
            self.rows.push((file, side, line, self.text.len()));
            self.text.push_str(text);
            self.text.push('\n');
        }
        if near {
            self.find.origin = origin.unwrap_or(0);
            self.find.refresh_near(&self.text);
        } else {
            self.find.refresh(&self.text);
        }
        self.mark(diff);
    }

    /// Where a match of `text` sits: its line, and its range in that line's
    /// text (a match across lines is cut at the line's end).
    fn locate(
        &self,
        range: &std::ops::Range<usize>,
    ) -> Option<(usize, Side, u32, std::ops::Range<usize>)> {
        let i = self
            .rows
            .partition_point(|r| r.3 <= range.start)
            .checked_sub(1)?;
        let (file, side, line, start) = self.rows[i];
        let end = self.rows.get(i + 1).map_or(self.text.len(), |r| r.3 - 1);
        Some((
            file,
            side,
            line,
            range.start - start..range.end.min(end) - start,
        ))
    }

    fn mark(&self, diff: &mut DiffState) {
        let active = self.find.active;
        let mut marks = Vec::new();
        for (i, r) in self.find.matches.iter().enumerate() {
            if marks.len() >= MAX_DIFF_MARKS && Some(i) != active {
                continue;
            }
            if let Some((file, side, line, range)) = self.locate(r) {
                marks.push(FindMark {
                    file,
                    side,
                    line,
                    range,
                    current: Some(i) == active,
                });
            }
        }
        diff.set_find_marks(marks);
    }

    /// Scroll the current match into view.
    fn reveal(&self, diff: &mut DiffState, tx: &mut Tx) {
        if let Some((file, side, line, _)) = self.find.active_range().and_then(|r| self.locate(&r))
        {
            diff.scroll_to_line(file, LineRef::new(side, line), tx);
        }
    }
}

/// ⌘F over a pane's diff: open its find bar (seeded from a selected line's
/// text is left to the user) and focus the query.
pub fn open_find(s: &mut State, pane: Pane) {
    let e = &mut s.editor;
    if e.diff_find.pane != Some(pane) {
        if let Some(old) = e.diff_find.pane {
            pane_diff_mut(e, old).set_find_marks(Vec::new());
        }
        e.diff_find.pane = Some(pane);
    }
    e.diff_find.find.open_panel();
    e.diff_find.find.query.focused = true;
    let n = e.diff_find.find.query.text.len();
    e.diff_find.find.query.set_selection(0, n);
    let mut find = std::mem::take(&mut *e.diff_find);
    find.rebuild(pane_diff_mut(e, pane), true);
    *e.diff_find = find;
}

/// Close the bar and clear its marks; the query stays for the next ⌘F.
pub fn close_find(s: &mut State) {
    let e = &mut s.editor;
    if let Some(pane) = e.diff_find.pane.take() {
        pane_diff_mut(e, pane).set_find_marks(Vec::new());
    }
    e.diff_find.find.close();
    e.diff_find.find.query.focused = false;
}

/// The diff a pane shows changed (another file or commit): find again.
pub fn refind(e: &mut crate::editor::state::EditorState, pane: Pane) {
    if e.diff_find.pane != Some(pane) {
        return;
    }
    let mut find = std::mem::take(&mut *e.diff_find);
    find.rebuild(pane_diff_mut(e, pane), true);
    *e.diff_find = find;
}

fn find_changed(s: &mut State, pane: Pane, tx: &mut Tx) {
    let e = &mut s.editor;
    let mut find = std::mem::take(&mut *e.diff_find);
    let diff = pane_diff_mut(e, pane);
    find.rebuild(diff, true);
    find.reveal(diff, tx);
    *e.diff_find = find;
}

fn find_step(s: &mut State, pane: Pane, forward: bool, tx: &mut Tx) {
    let e = &mut s.editor;
    let mut find = std::mem::take(&mut *e.diff_find);
    let diff = pane_diff_mut(e, pane);
    if forward {
        find.find.next();
    } else {
        find.find.prev();
    }
    find.mark(diff);
    find.reveal(diff, tx);
    *e.diff_find = find;
}

fn find_bar(s: &State, pane: Pane, ink: &Ink) -> El {
    let find = &s.editor.diff_find.find;
    let mut bar = row()
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .fill(ink.panel)
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border);
    bar = bar.child(
        rune::text_input(&find.query, crate::editor::code::QUERY_STYLE)
            .label("Find in diff")
            .single_line()
            .placeholder("Find in diff", ink.muted)
            .w(200.0)
            .color(ink.text)
            .caret(ink.text, ink.accent.alpha(0.3))
            .on_edit(|st: &mut State| -> &mut rune::TextEdit {
                &mut st.editor.diff_find.find.query
            })
            .on_input_change(move |st: &mut State, tx: &mut Tx| find_changed(st, pane, tx))
            .on_input_key(
                move |st: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| -> bool {
                    match ev.key {
                        rune::Key::Escape => {
                            close_find(st);
                            tx.blur();
                            true
                        }
                        rune::Key::Enter => {
                            find_step(st, pane, !ev.mods.shift, tx);
                            true
                        }
                        _ => match crate::editor::code::find_option_letter(ev) {
                            Some(letter @ ('c' | 'w' | 'r')) => {
                                flip(&mut st.editor.diff_find.find.options, letter);
                                find_changed(st, pane, tx);
                                true
                            }
                            _ => false,
                        },
                    }
                },
            ),
    );
    bar = bar.child(theme::txt(&find.count_label(), T12, ink.muted).min_w(58.0));
    for (glyph, name, letter, on) in [
        ("Aa", "Match case", 'c', find.options.case_sensitive),
        ("ab", "Match whole word", 'w', find.options.whole_word),
        (".*", "Use regular expression", 'r', find.options.regex),
    ] {
        bar = bar.child(
            theme::search_toggle(
                glyph,
                name,
                &crate::editor::code::find_option_chord_label(letter),
                on,
                ink,
            )
            .on_press(move |st: &mut State, tx: &mut Tx| {
                flip(&mut st.editor.diff_find.find.options, letter);
                find_changed(st, pane, tx);
            }),
        );
    }
    bar.child(
        theme::btn_sm("↑", None, false, ink)
            .label("Previous match (Shift+Enter)")
            .on_press(move |st: &mut State, tx: &mut Tx| find_step(st, pane, false, tx)),
    )
    .child(
        theme::btn_sm("↓", None, false, ink)
            .label("Next match (Enter)")
            .on_press(move |st: &mut State, tx: &mut Tx| find_step(st, pane, true, tx)),
    )
    .child(
        theme::btn_sm("Close", None, false, ink).on_press(move |st: &mut State, tx: &mut Tx| {
            close_find(st);
            tx.blur();
        }),
    )
}

fn flip(options: &mut app_core::text_search::SearchOptions, letter: char) {
    let flag = match letter {
        'c' => &mut options.case_sensitive,
        'w' => &mut options.whole_word,
        _ => &mut options.regex,
    };
    *flag = !*flag;
}

/// A patch only renders while it belongs to the current checkout: the
/// backend stamps `Patch.checkout` with the checkout key that produced it,
/// so a reply landing after a checkout switch (or any stale slot) shows the
/// empty state instead of another checkout's diff.
fn patch_fresh(patch: &Patch, checkout_key: Option<&str>) -> bool {
    checkout_key == Some(patch.checkout.as_str())
}

fn patch_for(s: &State, pane: Pane) -> Option<&Patch> {
    let key = s.editor.checkout_key.as_deref();
    match pane {
        Pane::Changes => s
            .editor
            .changes
            .patch
            .as_ref()
            .filter(|p| patch_fresh(p, key)),
        Pane::History => s
            .editor
            .history
            .detail
            .as_ref()
            .filter(|p| patch_fresh(p, key)),
        Pane::Stashes => s
            .editor
            .stashes
            .detail
            .as_ref()
            .filter(|p| patch_fresh(p, key)),
    }
}

fn patch_loading(s: &State, pane: Pane) -> bool {
    match pane {
        Pane::Changes => s.editor.changes.patch_loading,
        Pane::History => s.editor.history.detail_loading,
        Pane::Stashes => s.editor.stashes.detail_loading,
    }
}

/// Title shown at the left of the toolbar: the selected file/commit/stash.
fn title_for(s: &State, pane: Pane) -> String {
    match pane {
        Pane::Changes => s
            .editor
            .changes
            .patch_path
            .clone()
            .or_else(|| s.editor.changes.selected.clone())
            .unwrap_or_default(),
        Pane::History => s
            .editor
            .history
            .selected
            .clone()
            .map(|id| id.chars().take(10).collect())
            .unwrap_or_default(),
        Pane::Stashes => s.editor.stashes.selected.clone().unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------
// Pure notice helpers (unit-tested below)
// ---------------------------------------------------------------------------

/// Banner kinds the pane can show, in render order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    Binary,
    Truncated,
}

/// Which notice banners apply to a loaded patch.
pub fn notices(patch: &Patch) -> Vec<Notice> {
    let mut out = Vec::new();
    if patch.binary {
        out.push(Notice::Binary);
    }
    if patch.truncated {
        out.push(Notice::Truncated);
    }
    out
}

/// Whether the changed-file name list should render instead of the diff:
/// the parsed `DiffState` is empty but the patch still names files (binary
/// diffs, merge commits, or content the parser can't represent).
pub fn show_file_names(diff_files: usize, patch_files: usize) -> bool {
    diff_files == 0 && patch_files > 0
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// The reusable patch pane for `pane`. Renders its own toolbar (title +
/// diff label + unified/split control), the binary/truncated banners, then
/// the real `DiffView` — or the loading/empty/changed-names fallbacks.
pub fn view(s: &State, pane: Pane) -> El {
    let ink = Ink::new();
    let k = &s.editor.kit;
    let mut root = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).w_full();
    root = root.child(toolbar(s, pane, &ink, k));
    if s.editor.diff_find.pane == Some(pane) && s.editor.diff_find.find.open {
        root = root.child(find_bar(s, pane, &ink));
    }
    if let Some(patch) = patch_for(s, pane) {
        for notice in notices(patch) {
            root = root.child(notice_bar(notice, &ink));
        }
    }
    // `DiffView` renders but does not bind keys itself (the kit example
    // routes them); scope `DiffState::key` to the body so diff navigation
    // (j/k, hunk expand, mode keys) works without touching the toolbar.
    let body_el = body(s, pane, &ink, k).grow(1.0).min_h(0.0).on_key(
        move |st: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
            diff_state_mut(st, pane).key(ev, tx)
        },
    );
    root.child(body_el)
}

fn toolbar(s: &State, pane: Pane, ink: &Ink, _k: &Kit) -> El {
    let title = title_for(s, pane);
    let label = patch_for(s, pane)
        .map(|p| p.label.clone())
        .unwrap_or_default();
    let mode = diff_state(s, pane).mode();
    let wrap = diff_state(s, pane).wrap();
    row()
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
        .child({
            theme::txt(&title, T12M, ink.text)
                .min_w(0.0)
                .grow(1.0)
                .truncate_middle()
                .help_when_truncated(title)
        })
        // `min_w(0)` lets the label compress to nothing before the fixed
        // mode control is pushed out of a narrow patch pane.
        .child(
            theme::txt(&label, T11M_LH, ink.muted)
                .min_w(0.0)
                .max_w(160.0)
                .truncate_middle(),
        )
        .child(wrap_button(pane, wrap, ink))
        .child(diff_mode_switch(pane, mode, ink))
}

/// Toggle button to break long lines (wrap) or keep them single-line (horizontal scroll).
fn wrap_button(pane: Pane, wrap: bool, ink: &Ink) -> El {
    let tone = if wrap { ink.text } else { ink.muted };
    let bg = if wrap { ink.text.alpha(0.10) } else { ink.bg };
    row()
        .key(format!("diff-wrap-btn:{}", pane.label()))
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .justify_center()
        .radius(6.0)
        .border(1.0, if wrap { ink.accent } else { ink.border })
        .fill(bg)
        .hover_group()
        .hover(ink.text.alpha(0.06))
        .press_scale(0.96)
        .motion(STATE_SPRING)
        .role("button")
        .label(if wrap {
            "Break lines enabled"
        } else {
            "Break lines disabled"
        })
        .help(if wrap {
            "Break lines (wrapping active)"
        } else {
            "Break lines (scroll horizontal)"
        })
        .child(
            theme::ic(&theme::WRAP_TEXT, 14.0, tone)
                .key("icon")
                .group_color(ink.text),
        )
        .child(
            theme::txt("Break lines", T11M_LH, tone)
                .key("label")
                .group_color(ink.text),
        )
        .on_press(move |st: &mut State, _tx: &mut Tx| {
            let next = !diff_state(st, pane).wrap();
            diff_state_mut(st, pane).set_wrap(next);
        })
}

/// Unified / Split segmented control matching the top chrome's `view_switch` design.
fn diff_mode_switch(pane: Pane, mode: DiffMode, ink: &Ink) -> El {
    row()
        .key(format!("diff-mode-switch:{}", pane.label()))
        .role("segmented")
        .label("Diff view mode")
        .focus_group()
        .focus_follows()
        .h(24.0)
        .gap(2.0)
        .items_center()
        .padding(2.0)
        .radius(6.0)
        .border(1.0, ink.border)
        .fill(ink.bg)
        .child(diff_mode_item(
            "Unified",
            DiffMode::Unified,
            mode == DiffMode::Unified,
            pane,
            ink,
        ))
        .child(diff_mode_item(
            "Split",
            DiffMode::Split,
            mode == DiffMode::Split,
            pane,
            ink,
        ))
}

fn diff_mode_item(
    label: &'static str,
    target: DiffMode,
    active: bool,
    pane: Pane,
    ink: &Ink,
) -> El {
    let tone = if active { ink.text } else { ink.muted };
    let hover_tone = ink.text;
    let mut b = row()
        .key(format!("diff-mode:{}:{}", pane.label(), label))
        .h(20.0)
        .px(8.0)
        .items_center()
        .justify_center()
        .radius(4.0)
        .hover_group()
        .press_scale(0.96)
        .motion(STATE_SPRING)
        .role("segment")
        .label(label)
        .checked(active)
        .focusable(true)
        .focus_selected(active)
        .focus_ring(2.0, 1.0, ink.accent);
    if active {
        b = b.child(
            el().key("thumb")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .radius(4.0)
                .fill(ink.text.alpha(0.10))
                .matched(format!("diff-mode-thumb:{}", pane.label())),
        );
    }
    b.child(
        theme::txt(label, T11M_LH, tone)
            .key("label")
            .group_color(hover_tone),
    )
    .on_press(move |st: &mut State, _tx: &mut Tx| {
        diff_state_mut(st, pane).set_mode(target);
    })
}

fn notice_bar(notice: Notice, ink: &Ink) -> El {
    let (text, color) = match notice {
        Notice::Binary => ("Binary file — no textual diff", ink.warning),
        Notice::Truncated => ("Diff truncated at the 1 MiB cap", ink.warning),
    };
    row()
        .w_full()
        .px(10.0)
        .py(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
        .child(theme::msg(text, T11M_LH, color))
}

fn body(s: &State, pane: Pane, ink: &Ink, k: &Kit) -> El {
    if patch_loading(s, pane) && patch_for(s, pane).is_none() {
        return col()
            .grow(1.0)
            .w_full()
            .items_center()
            .justify_center()
            .gap(8.0)
            .child(rune_kit::Spinner::new().color(ink.muted).build(k))
            .child(theme::txt(pane.loading_label(), T12, ink.muted));
    }
    let Some(patch) = patch_for(s, pane) else {
        return centered(ink, pane.empty_hint());
    };
    let files = pane_files(s, pane, patch);
    let files_in_diff = diff_state(s, pane).files().len();
    if show_file_names(files_in_diff, files.len()) {
        return file_names(&files, ink, k);
    }
    if files_in_diff == 0 {
        return centered(ink, "No diff to show");
    }
    diff_view(s, pane, k)
}

fn centered(ink: &Ink, label: &str) -> El {
    col()
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .items_center()
        .justify_center()
        .child(theme::msg_center(label, T12, ink.muted))
}

/// The changed files a pane lists: History's file scope narrows to the scoped
/// path unless the detail shows the whole commit.
fn pane_files<'a>(s: &State, pane: Pane, patch: &'a Patch) -> Cow<'a, [StatusEntry]> {
    if pane == Pane::History {
        crate::editor::history::scoped_entries(s, &patch.files)
    } else {
        Cow::Borrowed(&patch.files)
    }
}

/// Changed-file names for diffs the parser can't render (binary, merges).
fn file_names(files: &[StatusEntry], ink: &Ink, k: &Kit) -> El {
    let mut list = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(2.0);
    list = list.child(theme::txt(
        &format!(
            "{} changed file{}",
            files.len(),
            if files.len() == 1 { "" } else { "s" }
        ),
        T11M_LH,
        ink.muted,
    ));
    for f in files.iter().take(500) {
        let name = match &f.orig_path {
            Some(orig) => format!("{orig} → {}", f.path),
            None => f.path.clone(),
        };
        list = list.child(
            row()
                .w_full()
                .px(6.0)
                .py(2.0)
                .gap(8.0)
                .items_center()
                .child(
                    theme::txt(&name, T12, ink.text)
                        .min_w(0.0)
                        .grow(1.0)
                        .truncate_middle()
                        .help_when_truncated(name),
                )
                .child(theme::txt(f.status, T12TN, ink.muted)),
        );
    }
    col()
        .child(list)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll_bar(k)
}

/// The real `DiffView`, keyed per pane, with `DiffState::key` wired for
/// hunk/file navigation (j/k, ]/[, expand, mode keys) like the kit example.
/// Every file header also gets an "Open file" control that navigates to the
/// file's working-tree version through `files::open_doc`.
fn diff_view(s: &State, pane: Pane, k: &Kit) -> El {
    DiffView::new(
        move |st: &State| diff_state(st, pane),
        move |st: &mut State| diff_state_mut(st, pane),
    )
    .key(format!("patch:{}", pane.label()))
    .header_actions(move |st: &State, idx: usize| open_file_action(st, pane, idx))
    .build(s, k)
}

/// The per-file open control in a diff header. `open_doc` opens the
/// working-tree version — the same navigation the file tree uses
/// (draft-guarded, switches to the Files section).
fn open_file_action(s: &State, pane: Pane, idx: usize) -> El {
    let Some(path) = diff_state(s, pane)
        .files()
        .get(idx)
        .map(|f| f.path().to_string())
    else {
        return el();
    };
    IconButton::new(&theme::OPEN_FILE)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(format!("Open file {path}"))
        .help("Open file")
        .on_press(move |st: &mut State, tx: &mut Tx| {
            crate::editor::files::open_doc(st, &path, None, tx);
        })
        .build(&s.editor.kit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::git_view::StatusEntry;

    const RAW: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n fn keep() {}\n-let old_name = 1;\n+let new_name = 1;\n fn tail() { new_name }\n";

    #[test]
    fn find_in_a_diff_marks_lines_on_their_own_side() {
        let mut diff = DiffState::new(rune_kit::diff::parse(RAW));
        let mut df = DiffFind::default();
        df.find.set_query("name");
        df.rebuild(&mut diff, true);
        assert_eq!(df.find.matches.len(), 3);
        let at: Vec<_> = df
            .find
            .matches
            .iter()
            .filter_map(|r| df.locate(r))
            .collect();
        assert_eq!(at[0], (0, Side::Old, 2, 8..12));
        assert_eq!(at[1], (0, Side::New, 2, 8..12));
        assert_eq!(at[2].2, 3);
        df.find.options.whole_word = true;
        df.find.set_query("new_name");
        df.rebuild(&mut diff, true);
        assert_eq!(df.find.matches.len(), 2);
        assert_eq!(df.find.count_label(), "1 of 2");
    }

    fn patch(binary: bool, truncated: bool, files: usize) -> Patch {
        Patch {
            label: "test".into(),
            raw: String::new(),
            truncated,
            binary,
            files: (0..files)
                .map(|i| StatusEntry {
                    path: format!("f{i}"),
                    orig_path: None,
                    status: "modified",
                    added: None,
                    removed: None,
                })
                .collect(),
            detail: None,
            checkout: "ck".into(),
        }
    }

    #[test]
    fn notices_order_binary_then_truncated() {
        assert_eq!(
            notices(&patch(true, true, 1)),
            vec![Notice::Binary, Notice::Truncated]
        );
        assert_eq!(notices(&patch(false, true, 1)), vec![Notice::Truncated]);
        assert!(notices(&patch(false, false, 1)).is_empty());
    }

    #[test]
    fn file_names_only_when_diff_empty_but_files_known() {
        assert!(show_file_names(0, 3));
        assert!(!show_file_names(0, 0));
        assert!(!show_file_names(2, 3));
    }

    #[test]
    fn pane_labels_and_hints() {
        assert_eq!(Pane::Changes.label(), "changes");
        assert_eq!(
            Pane::History.empty_hint(),
            "Select a commit to see its diff"
        );
        assert_eq!(Pane::Stashes.loading_label(), "Loading stash…");
    }

    // -- provenance: a patch only renders for the checkout that fetched it --

    use std::path::PathBuf;

    /// Restores `GOKO_HOME` on drop (same guard the other editor tests use).
    struct HomeGuard(Option<std::ffi::OsString>);

    impl HomeGuard {
        fn set(path: &std::path::Path) -> Self {
            let prev = std::env::var_os("GOKO_HOME");
            // SAFETY: test-only; the pointed-at directory outlives the test.
            unsafe { std::env::set_var("GOKO_HOME", path) };
            Self(prev)
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            // SAFETY: same test-only env window as `set`.
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("GOKO_HOME", v),
                    None => std::env::remove_var("GOKO_HOME"),
                }
            }
        }
    }

    /// Wrong-checkout regression: `patch_for` must hide a stored patch whose
    /// `checkout` key is not the editor's current one, for every pane.
    #[test]
    fn patch_for_hides_patches_from_other_checkouts() {
        let home = app_core::test_support::TempDir::new("patch-prov");
        let _guard = HomeGuard::set(home.path());
        let mut s = State::new(crate::test_handle());
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/tmp/co-a"));
        s.editor.checkout_key = Some(crate::editor::state::checkout_key(
            "p1",
            &PathBuf::from("/tmp/co-a"),
        ));

        let mut foreign = patch(false, false, 1);
        foreign.checkout = "other-checkout-key".into();
        s.editor.changes.patch = Some(foreign.clone());
        s.editor.history.detail = Some(foreign.clone());
        s.editor.stashes.detail = Some(foreign);

        assert!(patch_for(&s, Pane::Changes).is_none(), "changes");
        assert!(patch_for(&s, Pane::History).is_none(), "history");
        assert!(patch_for(&s, Pane::Stashes).is_none(), "stashes");

        // Same patch re-stamped with the current key renders again.
        for p in [
            &mut s.editor.changes.patch,
            &mut s.editor.history.detail,
            &mut s.editor.stashes.detail,
        ] {
            if let Some(p) = p.as_mut() {
                p.checkout = s.editor.checkout_key.clone().unwrap();
            }
        }
        assert!(patch_for(&s, Pane::Changes).is_some());
        assert!(patch_for(&s, Pane::History).is_some());
        assert!(patch_for(&s, Pane::Stashes).is_some());

        // No checkout at all hides even an otherwise matching patch.
        s.editor.checkout_key = None;
        assert!(patch_for(&s, Pane::Changes).is_none());
    }
}
