//! Cmd/Ctrl-P quick file picker: a modal palette over the cached
//! `files.paths` list (the same `Req::FileList` reply the Files tree uses —
//! no UI-thread reads, no new backend path).
//!
//! Opening routes every selection through `navigation::navigate` with
//! `PendingNav::OpenDoc`, so a dirty draft raises the existing
//! Save/Discard/Cancel guard. Matches are tagged with the checkout key they
//! were built from; a checkout switch or a refreshed path list invalidates
//! them instead of opening a stale path.

use rune::edit::TextEdit;
use rune::{El, Key, KeyEvent, Tx, col, el, row};

use crate::editor::files;
use crate::editor::navigation::{self, PendingNav};
use crate::editor::state::EditorState;
use crate::theme::{self, Ink};
use crate::{State, View};

/// Rows painted at once; the selection window scrolls inside the cap.
const MAX_VISIBLE: usize = 12;
/// Page Up/Down step, in rows.
const PAGE: isize = 8;
/// Stored match cap — the visible window is 12, this bounds sort cost on
/// very large trees without truncating what the user can realistically see.
const MAX_MATCHES: usize = 1000;

/// Palette state owned by `EditorState` (one per app, like the guard).
#[derive(Default)]
pub struct QuickOpenState {
    pub open: bool,
    /// Query draft; `focused` is set on open so the field owns typing.
    pub query: TextEdit,
    /// Index into `matches`.
    pub index: usize,
    /// Fuzzy-ranked checkout-relative paths for `query`.
    pub matches: Vec<String>,
    /// For each of `matches`, the char indices of the path the query hit.
    pub hits: Vec<Vec<usize>>,
    /// A `:line` or `:line:col` typed after the name.
    pub goto: GoTo,
    /// Files opened from the palette, most recent first.
    pub history: Vec<String>,
    /// `files.paths.len()` the matches were built from.
    pub matched_len: usize,
    /// Checkout key the matches belong to.
    pub matched_checkout: Option<String>,
}

/// Open the palette: fresh query, focus inside the modal, matches for the
/// current (possibly empty) path cache. A missing cache asks the backend
/// for the file list through the normal Files refresh path.
pub fn open(s: &mut State) {
    if s.editor.quick_open.open {
        return;
    }
    crate::editor::keyboard::clear_edit_focuses(s);
    let qo = &mut s.editor.quick_open;
    qo.open = true;
    qo.query = TextEdit::new("");
    qo.query.focused = true;
    qo.index = 0;
    refresh_matches(&mut s.editor);
    // Cached paths may not have landed yet (fresh checkout): request the
    // list once through the existing backend read; `poll` rebuilds matches
    // when it arrives. Never fabricate an empty success.
    if s.editor.files.paths.is_empty() && s.editor.checkout_key.is_some() && !s.editor.files.loading
    {
        files::refresh_files(s);
    }
}

/// Close and reset; focus returns to whatever the section had (nothing is
/// re-focused — the next click/Tab owns it, same as the guard dialog).
pub fn close(s: &mut State) {
    let history = std::mem::take(&mut s.editor.quick_open.history);
    s.editor.quick_open = QuickOpenState {
        history,
        ..QuickOpenState::default()
    };
}

/// ⌘P / Ctrl-P toggle, called from `keyboard::on_key` while the palette is
/// closed. Returns `true` when the chord was ours.
pub fn chord(s: &mut State, ev: &KeyEvent) -> bool {
    if s.view != View::Editor || !ev.is_command('p') {
        return false;
    }
    if s.editor.quick_open.open {
        close(s);
    } else {
        open(s);
    }
    true
}

/// Key handling while the palette is open. The query `TextInput` sees keys
/// first through [`input_key`]; this is the app-level fallback for anything
/// the field declines (chords, function keys) plus the modal's own Escape.
/// Every key is consumed — the palette is modal.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.editor.quick_open.open {
        return false;
    }
    match &ev.key {
        Key::Escape => {
            close(s);
            true
        }
        Key::Up => {
            move_index(s, -1);
            true
        }
        Key::Down => {
            move_index(s, 1);
            true
        }
        Key::Home => {
            s.editor.quick_open.index = 0;
            true
        }
        Key::End => {
            let n = s.editor.quick_open.matches.len();
            s.editor.quick_open.index = n.saturating_sub(1);
            true
        }
        Key::PageUp => {
            move_index(s, -PAGE);
            true
        }
        Key::PageDown => {
            move_index(s, PAGE);
            true
        }
        Key::Enter => {
            activate_index(s, s.editor.quick_open.index, tx);
            true
        }
        _ => chord(s, ev),
    }
}

/// The query field's own `on_key`: same navigation as [`key`], but text
/// keys return `false` so `TextEdit` inserts them. Runs before the app-level
/// handler, so arrows/Enter/Escape are consumed here first.
pub fn input_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    key(s, ev, tx)
}

/// Rebuild `matches` when the path cache or checkout changed while open.
/// Called from `AppSpec::poll`; returns `true` when state changed.
pub fn poll(s: &mut State) -> bool {
    if !s.editor.quick_open.open {
        return false;
    }
    let qo = &s.editor.quick_open;
    let stale = qo.matched_checkout != s.editor.checkout_key
        || qo.matched_len != s.editor.files.paths.len();
    if stale {
        refresh_matches(&mut s.editor);
        return true;
    }
    false
}

fn move_index(s: &mut State, delta: isize) {
    let n = s.editor.quick_open.matches.len();
    if n == 0 {
        return;
    }
    let i = s.editor.quick_open.index as isize;
    s.editor.quick_open.index = (i + delta).clamp(0, n as isize - 1) as usize;
}

/// Open the match at `index` through the draft-guarded navigation path.
/// The palette closes first so the guard dialog (when it raises) is the
/// only modal on screen.
fn activate_index(s: &mut State, index: usize, tx: &mut Tx) {
    let Some(path) = s.editor.quick_open.matches.get(index).cloned() else {
        return;
    };
    let goto = s.editor.quick_open.goto;
    let history = &mut s.editor.quick_open.history;
    history.retain(|p| *p != path);
    history.insert(0, path.clone());
    history.truncate(50);
    close(s);
    let line = goto.map(|(line, _)| line.max(1));
    if let Some((line, Some(col))) = goto {
        s.editor.reveal_match = Some((path.clone(), line.max(1), col.saturating_sub(1) as u32, 0));
    }
    navigation::navigate(s, PendingNav::OpenDoc { path, line }, tx);
}

/// A `:line` or `:line:col` after a quick-open name.
type GoTo = Option<(u64, Option<u64>)>;

/// The query's words and a trailing `:line` or `:line:col`.
fn parse_query(query: &str) -> (Vec<Vec<char>>, GoTo) {
    let mut text = query.trim();
    let mut goto = None;
    let mut parts = text.rsplitn(3, ':').collect::<Vec<_>>();
    parts.reverse();
    let num = |p: &str| p.trim().parse::<u64>().ok();
    match parts.as_slice() {
        [name, line, col] if num(line).is_some() && num(col).is_some() => {
            goto = Some((num(line).unwrap_or(1), num(col)));
            text = name;
        }
        [.., line] if parts.len() >= 2 && num(line).is_some() => {
            let cut = text.rfind(':').unwrap_or(text.len());
            goto = Some((num(line).unwrap_or(1), None));
            text = &text[..cut];
        }
        _ => {}
    }
    let terms = text
        .split_whitespace()
        .map(|t| {
            t.chars()
                .flat_map(char::to_lowercase)
                .collect::<Vec<char>>()
        })
        .filter(|t| !t.is_empty())
        .collect();
    (terms, goto)
}

/// Score `query` against `path`: a case-insensitive subsequence match.
/// `None` when the query isn't a subsequence.
#[cfg(test)]
fn score(query: &str, path: &str) -> Option<u32> {
    let q: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let p: Vec<char> = path.chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return Some(0);
    }
    align(&q, &p, path).map(|(score, _)| score.max(0) as u32)
}

/// The best alignment of the lowered `q` in the lowered `p` (`raw` is the
/// path as written, for word starts): each character scores, more at the
/// start of a word or the file name and in an unbroken run, gaps cost a
/// little. Returns the score and the matched char indices.
fn align(q: &[char], p: &[char], raw: &str) -> Option<(i32, Vec<usize>)> {
    let (m, n) = (q.len(), p.len());
    if m == 0 {
        return Some((0, Vec::new()));
    }
    if m > n {
        return None;
    }
    // Quick subsequence check.
    let mut qi = 0;
    for c in p {
        if qi < m && *c == q[qi] {
            qi += 1;
        }
    }
    if qi < m {
        return None;
    }
    let raw: Vec<char> = raw.chars().collect();
    let base = p.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
    let bonus: Vec<i32> = (0..n)
        .map(|j| {
            let start = if j == 0 {
                10
            } else {
                let prev = p[j - 1];
                if prev == '/' {
                    10
                } else if matches!(prev, '.' | '_' | '-' | ' ') {
                    8
                } else if raw.get(j).is_some_and(|c| c.is_uppercase())
                    && raw.get(j - 1).is_some_and(|c| c.is_lowercase())
                {
                    7
                } else {
                    0
                }
            };
            start + if j >= base { 6 } else { 0 }
        })
        .collect();
    const NONE: i32 = i32::MIN / 4;
    // score[i][j]: best with q[i] on p[j]; from[i][j]: where q[i-1] sat.
    let mut score = vec![NONE; m * n];
    let mut from = vec![usize::MAX; m * n];
    for i in 0..m {
        // Best of row i-1 up to j-2, carried with its gap cost.
        let mut carry = NONE;
        let mut carry_at = usize::MAX;
        for j in i..n {
            if i > 0 && j >= 2 {
                let k = j - 2;
                let prev = score[(i - 1) * n + k];
                // Extending the carried gap costs 1; a new gap starts at -3.
                if carry > NONE {
                    carry -= 1;
                }
                if prev > NONE && prev - 3 >= carry {
                    carry = prev - 3;
                    carry_at = k;
                }
            }
            if p[j] != q[i] {
                continue;
            }
            let here = 16 + bonus[j];
            if i == 0 {
                score[j] = here;
                continue;
            }
            let mut best = NONE;
            let mut best_at = usize::MAX;
            let adjacent = score[(i - 1) * n + j - 1];
            if j >= 1 && adjacent > NONE {
                best = adjacent + here + 12;
                best_at = j - 1;
            }
            if carry > NONE && carry + here > best {
                best = carry + here;
                best_at = carry_at;
            }
            score[i * n + j] = best;
            from[i * n + j] = best_at;
        }
    }
    let (mut j, mut best) = (usize::MAX, NONE);
    for k in m - 1..n {
        let v = score[(m - 1) * n + k];
        if v > best {
            best = v;
            j = k;
        }
    }
    if best <= NONE {
        return None;
    }
    let mut hits = vec![0; m];
    for i in (0..m).rev() {
        hits[i] = j;
        if i > 0 {
            j = from[i * n + j];
        }
    }
    Some((best, hits))
}

/// Rank `path` for the query's words: every word must match; a file name
/// that is the query, or starts with it, comes first; shorter paths win
/// ties.
fn rank(terms: &[Vec<char>], path: &str) -> Option<(i32, Vec<usize>)> {
    let lower: Vec<char> = path.chars().flat_map(char::to_lowercase).collect();
    if lower.len() != path.chars().count() {
        // A character that lowercases to several: fall back to plain order.
        return rank_plain(terms, path);
    }
    let mut total = 0;
    let mut hits = Vec::new();
    for term in terms {
        let (score, at) = align(term, &lower, path)?;
        total += score;
        hits.extend(at);
    }
    let base = lower.iter().rposition(|c| *c == '/').map_or(0, |i| i + 1);
    let name: String = lower[base..].iter().collect();
    let stem = name.split('.').next().unwrap_or(&name).to_string();
    let joined: String = terms
        .iter()
        .map(|t| t.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    if name == joined || stem == joined {
        total += 200;
    } else if name.starts_with(&joined) {
        total += 60;
    }
    total -= lower.len() as i32 / 6;
    hits.sort_unstable();
    hits.dedup();
    Some((total, hits))
}

fn rank_plain(terms: &[Vec<char>], path: &str) -> Option<(i32, Vec<usize>)> {
    let lower = path.to_lowercase();
    terms
        .iter()
        .all(|t| lower.contains(&t.iter().collect::<String>()))
        .then(|| (0, Vec::new()))
}

/// Recompute `matches` from `files.paths` + `query`, best first. Takes the
/// editor state directly so the FileList reply arm can refresh an open
/// palette on a same-count path swap that `poll`'s len/checkout check
/// cannot see.
pub fn refresh_matches(e: &mut EditorState) {
    let qo = &mut e.quick_open;
    qo.matched_checkout = e.checkout_key.clone();
    qo.matched_len = e.files.paths.len();
    let (terms, goto) = parse_query(&qo.query.text);
    qo.goto = goto;
    let (matches, hits): (Vec<String>, Vec<Vec<usize>>) = if terms.is_empty() {
        // Recently used first: open tabs, then files opened from here,
        // then everything else in its listed order.
        let active = e.doc.as_ref().map(|d| d.path.as_str());
        let known: std::collections::HashSet<&str> =
            e.files.paths.iter().map(String::as_str).collect();
        let mut first: Vec<String> = Vec::new();
        for p in e
            .tabs
            .recent
            .iter()
            .filter(|p| Some(p.as_str()) != active)
            .chain(qo.history.iter())
            .chain(active.map(str::to_string).iter())
        {
            if known.contains(p.as_str()) && !first.contains(p) {
                first.push(p.clone());
            }
        }
        let seen: std::collections::HashSet<String> = first.iter().cloned().collect();
        let rest = e.files.paths.iter().filter(|p| !seen.contains(*p)).cloned();
        let all: Vec<String> = first.into_iter().chain(rest).take(MAX_MATCHES).collect();
        let n = all.len();
        (all, vec![Vec::new(); n])
    } else {
        let mut scored: Vec<(i32, &String, Vec<usize>)> = e
            .files
            .paths
            .iter()
            .filter_map(|p| rank(&terms, p).map(|(sc, at)| (sc, p, at)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        scored
            .into_iter()
            .take(MAX_MATCHES)
            .map(|(_, p, at)| (p.clone(), at))
            .unzip()
    };
    qo.matches = matches;
    qo.hits = hits;
    qo.index = qo.index.min(qo.matches.len().saturating_sub(1));
}

/// A result's file name, then its folder, with the characters the query
/// hit marked in the accent.
fn path_row(path: &str, hits: &[usize], selected: bool, ink: &Ink) -> Vec<El> {
    let split = path.rfind('/').map_or(0, |i| i + 1);
    let base_chars = path[..split].chars().count();
    let spans_for = |text: &str, char_from: usize| -> Vec<rune::Span> {
        let mut spans = Vec::new();
        for (ci, (bi, c)) in text.char_indices().enumerate() {
            if hits.binary_search(&(ci + char_from)).is_ok() {
                let mut span = rune::Span::new(bi, bi + c.len_utf8());
                span.color = Some(ink.accent);
                spans.push(span);
            }
        }
        spans
    };
    let name = &path[split..];
    let dir = path[..split].trim_end_matches('/');
    let mut out = vec![
        theme::txt(
            name,
            theme::T12M,
            if selected { ink.text } else { ink.muted },
        )
        .spans(spans_for(name, base_chars))
        .shrink(),
    ];
    if !dir.is_empty() {
        out.push(
            theme::txt(dir, theme::T11, ink.muted)
                .spans(spans_for(dir, 0))
                .min_w(0.0)
                .grow(1.0)
                .truncate_middle()
                .help_when_truncated(path.to_string()),
        );
    }
    out
}

/// Scrim + top-anchored layer, mirroring `rune_kit::Dialog::build`'s pair but
/// aligned to the top edge like a command palette. Mount as the last
/// children of the workspace root so they paint above everything.
pub fn layers(s: &State, ink: &Ink, k: &rune_kit::Kit) -> Vec<El> {
    if !s.editor.quick_open.open {
        return Vec::new();
    }
    let qo = &s.editor.quick_open;
    let scrim = el()
        .key("goko-quick-open-scrim")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(ink.bg.alpha(0.55))
        .a11y_hidden();

    let input = rune_kit::TextInput::new(&qo.query)
        .placeholder("Go to file… (name:line to jump)")
        .width(None)
        .on_edit(|st: &mut State| -> &mut TextEdit { &mut st.editor.quick_open.query })
        .on_key(input_key)
        .on_change(|st: &mut State, _tx: &mut Tx| {
            st.editor.quick_open.index = 0;
            refresh_matches(&mut st.editor);
        })
        .build(k);

    // Status line: honest about missing checkout / loading / errors — never
    // a fake "no results" while the path cache is still empty.
    let (status, tone) = if s.editor.checkout_key.is_none() {
        ("Select a project and checkout first".to_string(), ink.muted)
    } else if s.editor.files.error.is_some() {
        (s.editor.files.error.clone().unwrap_or_default(), ink.danger)
    } else if s.editor.files.paths.is_empty() {
        (
            if s.editor.files.loading {
                "Loading files…".to_string()
            } else {
                "No files".to_string()
            },
            ink.muted,
        )
    } else if qo.matches.is_empty() {
        ("No matching files".to_string(), ink.muted)
    } else {
        (
            format!(
                "{} file{}",
                qo.matches.len(),
                if qo.matches.len() == 1 { "" } else { "s" }
            ),
            ink.muted,
        )
    };

    // Visible window around the selection.
    let len = qo.matches.len();
    let start = if len <= MAX_VISIBLE || qo.index < MAX_VISIBLE / 2 {
        0
    } else if qo.index + MAX_VISIBLE / 2 >= len {
        len - MAX_VISIBLE
    } else {
        qo.index - MAX_VISIBLE / 2
    };
    let end = (start + MAX_VISIBLE).min(len);

    let mut results = col()
        .key("goko-quick-open-results")
        .role("listbox")
        .label("Matching files")
        .w_full()
        .gap(2.0);
    for (i, path) in qo.matches[start..end].iter().enumerate() {
        let idx = start + i;
        let selected = idx == qo.index;
        let row_key = format!("goko-quick-open-row:{path}");
        let mut r = row()
            .key(row_key.clone())
            .role("option")
            .label(path.clone())
            .w_full()
            .h(26.0)
            .px(10.0)
            .items_center()
            .gap(8.0)
            .radius(4.0)
            .hover(ink.text.alpha(0.06))
            .on_press(move |st: &mut State, tx: &mut Tx| {
                st.editor.quick_open.index = idx;
                activate_index(st, idx, tx);
            })
            .children(path_row(
                path,
                qo.hits.get(idx).map_or(&[][..], Vec::as_slice),
                selected,
                ink,
            ));
        if selected {
            r = r.fill(ink.text.alpha(0.10));
        }
        results = results.child(r);
    }

    let card = col()
        .key("goko-quick-open-card")
        .role("dialog")
        .label("Quick open")
        .w(560.0)
        .max_h(420.0)
        .fill(ink.panel)
        .border_sides([1.0, 1.0, 1.0, 1.0], ink.border)
        .radius(8.0)
        .padding(8.0)
        .gap(6.0)
        .child(input)
        .child(theme::txt(&status, theme::T11, tone).px(4.0))
        .child(results)
        .child(theme::txt("↑↓ select · ↵ open · esc close", theme::T11, ink.muted).px(4.0))
        .modal(true, close)
        .modal_click_outside(true);
    let card = if len > 0 {
        card.active_descendant(format!(
            "goko-quick-open-row:{}",
            qo.matches[qo.index.min(len - 1)]
        ))
    } else {
        card
    };

    let layer = col()
        .key("goko-quick-open-layer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_center()
        .pt(48.0)
        .child(card);
    vec![scrim, layer]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, El, Env, Mods, Runtime, col};

    /// Mirrors `main.rs::on_key`'s palette routing for these tests.
    fn test_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if s.editor.quick_open.open {
            key(s, ev, tx)
        } else {
            chord(s, ev)
        }
    }

    fn scene() -> State {
        let mut s = State::new(crate::test_handle());
        s.view = View::Editor;
        s.editor.project_id = Some("p1".into());
        let co = std::path::PathBuf::from("/tmp/goko-quickopen-qa");
        s.editor.checkout = Some(co.clone());
        s.editor.checkout_key = Some(crate::editor::state::checkout_key("p1", &co));
        s
    }

    fn runtime() -> Runtime<State> {
        let mut rt = Runtime::new(scene(), view, (900.0, 700.0), Env::new(true, 2.0));
        rt.on_key = Some(test_key);
        rt
    }

    fn view(s: &State, _cx: &mut Cx<State>) -> El {
        let mut root = col().grow(1.0).h_full();
        for l in layers(s, &s.ink, &s.editor.kit) {
            root = root.child(l);
        }
        root
    }

    fn text_key(t: &str) -> KeyEvent {
        KeyEvent {
            key: Key::Text(t.to_string()),
            mods: Mods::default(),
        }
    }

    fn cmd_key(c: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        }
    }

    #[test]
    fn score_ranks_filename_and_boundary_hits() {
        assert!(score("main", "src/main.rs").is_some());
        assert!(score("mnr", "src/main.rs").is_some(), "subsequence matches");
        assert!(score("zzz", "src/main.rs").is_none());
        assert!(score("", "anything").is_some());
        // Boundary/consecutive/basename hits outrank scattered non-boundary
        // matches.
        let strong = score("mod", "src/models/mod.rs").unwrap();
        let weak = score("mod", "src/xmxoxd.rs").unwrap();
        assert!(strong > weak, "{strong} vs {weak}");
    }

    fn ranked(query: &str, paths: &[&str]) -> Vec<String> {
        let (terms, _) = parse_query(query);
        let mut v: Vec<(i32, &str)> = paths
            .iter()
            .filter_map(|p| rank(&terms, p).map(|(s, _)| (s, *p)))
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        v.into_iter().map(|(_, p)| p.to_string()).collect()
    }

    #[test]
    fn ranking_prefers_the_file_name_and_unbroken_runs() {
        let paths = [
            "crates/app-core/src/session_debug.rs",
            "crates/app-core/src/usage_collect/devin.rs",
            "crates/bots/src/acp_driver.rs",
            "apps/rune/src/editor/code.rs",
            ".agents/skills/brand/references/approval-checklist.md",
            ".agents/skills/design-system/references/token-architecture.md",
            "apps/rune/src/editor/search.rs",
            "CHANGELOG.md",
            "apps/rune/src/editor/history_graph.rs",
        ];
        assert_eq!(ranked("code.rs", &paths)[0], "apps/rune/src/editor/code.rs");
        assert_eq!(
            ranked("search", &paths)[0],
            "apps/rune/src/editor/search.rs"
        );
        assert_eq!(
            ranked("editor code", &paths),
            ["apps/rune/src/editor/code.rs"]
        );
        assert_eq!(ranked("chg", &paths)[0], "CHANGELOG.md");
    }

    #[test]
    fn a_line_and_column_ride_after_the_name() {
        let (terms, goto) = parse_query("main.rs:42:7");
        assert_eq!(terms, vec!["main.rs".chars().collect::<Vec<_>>()]);
        assert_eq!(goto, Some((42, Some(7))));
        assert_eq!(parse_query("main.rs:12").1, Some((12, None)));
        assert_eq!(parse_query("main.rs").1, None);
    }

    #[test]
    fn hits_mark_the_matched_characters() {
        let (terms, _) = parse_query("cod");
        let (_, at) = rank(&terms, "src/code.rs").unwrap();
        assert_eq!(at, vec![4, 5, 6]);
    }

    #[test]
    fn ranking_twenty_thousand_paths_is_quick() {
        let paths: Vec<String> = (0..20_000)
            .map(|i| {
                format!(
                    "crates/module_{}/src/sub_{}/file_name_{i}.rs",
                    i % 37,
                    i % 101
                )
            })
            .collect();
        let (terms, _) = parse_query("modfile12");
        let t = std::time::Instant::now();
        let n = paths.iter().filter(|p| rank(&terms, p).is_some()).count();
        assert!(n > 0);
        assert!(t.elapsed().as_secs_f64() < 3.0, "{:?}", t.elapsed());
    }

    #[test]
    fn score_handles_unicode() {
        assert!(score("héllo", "src/héllo.rs").is_some());
        assert!(score("", "docs/.md").is_some());
        assert!(score("zzz", "docs/english.md").is_none());
        // Case folding across scripts.
        assert!(score("ÄFFÄR", "src/äffär.rs").is_some());
    }

    #[test]
    fn chord_opens_and_closes_palette() {
        let mut rt = runtime();
        rt.frame(0.0);
        assert!(!rt.state.editor.quick_open.open);
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        assert!(rt.state.editor.quick_open.open);
        assert!(rt.state.editor.quick_open.query.focused);
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        assert!(!rt.state.editor.quick_open.open);
    }

    #[test]
    fn typing_query_filters_matches() {
        let mut rt = runtime();
        rt.state.editor.files.paths = vec![
            "src/main.rs".into(),
            "src/lib.rs".into(),
            "docs/guide.md".into(),
        ];
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        for ch in "main".chars() {
            rt.key(text_key(&ch.to_string()));
        }
        rt.frame(0.0);
        assert_eq!(rt.state.editor.quick_open.matches, vec!["src/main.rs"]);
        assert_eq!(rt.state.editor.quick_open.index, 0);
    }

    #[test]
    fn arrows_move_selection_and_enter_activates() {
        let mut rt = runtime();
        rt.state.editor.files.paths = vec!["a.rs".into(), "b.rs".into(), "c.rs".into()];
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.editor.quick_open.index, 1);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.editor.quick_open.open, "palette closed on open");
    }

    #[test]
    fn escape_closes_without_navigating() {
        let mut rt = runtime();
        rt.state.editor.files.paths = vec!["a.rs".into()];
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.editor.quick_open.open);
    }

    #[test]
    fn empty_path_cache_shows_no_fake_results() {
        let mut rt = runtime();
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        assert!(rt.state.editor.quick_open.matches.is_empty());
    }

    #[test]
    fn enter_with_dirty_doc_opens_without_a_guard() {
        use crate::editor::draft::OpenDoc;
        let mut rt = runtime();
        // Dirty doc on disk-different text: opening another file in the
        // same checkout parks the draft in its tab instead of prompting.
        let file = app_core::git_view::GitViewFile {
            path: "src/keep.rs".into(),
            kind: "text",
            text: Some("fn keep() {}\n".into()),
            truncated: false,
            size: 13,
        };
        let mut doc = OpenDoc::new("src/keep.rs", &file);
        doc.code.edit.text.push_str("// unsaved\n");
        assert!(doc.dirty());
        rt.state.editor.doc = Some(doc);
        rt.state.editor.files.paths = vec!["a.rs".into(), "b.rs".into()];
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.editor.quick_open.open, "palette closed");
        assert!(
            rt.state.editor.guard.is_none(),
            "in-checkout opens never prompt"
        );
        assert!(
            rt.state.editor.doc_load.is_some(),
            "the file load was armed"
        );
    }

    #[test]
    fn checkout_change_invalidates_matches() {
        let mut rt = runtime();
        rt.state.editor.files.paths = vec!["a.rs".into()];
        rt.key(cmd_key('p'));
        rt.frame(0.0);
        assert_eq!(rt.state.editor.quick_open.matches.len(), 1);
        // A checkout switch clears the path cache (select_checkout); the
        // palette must not keep offering the old checkout's files.
        rt.state.editor.checkout_key = Some("other".into());
        rt.state.editor.files.paths.clear();
        assert!(poll(&mut rt.state), "poll detects stale matches");
        assert!(rt.state.editor.quick_open.matches.is_empty());
        assert_eq!(
            rt.state.editor.quick_open.matched_checkout.as_deref(),
            Some("other")
        );
    }
}
