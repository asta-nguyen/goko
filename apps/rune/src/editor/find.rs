//! In-file find for the native code surface, the terminal and the diff:
//! query state, matches from the shared matcher
//! ([`app_core::text_search`]), previous/next navigation and the
//! match-count label. Pure data plus a [`TextEdit`] for the query field —
//! no layout or I/O.

use app_core::text_search::{Matcher, SearchOptions};
use rune::TextEdit;
use std::ops::Range;

/// Find-panel state owned by [`crate::editor::code::CodeState`] (and a
/// terminal pane). The query is a real single-line [`TextEdit`] so IME and
/// selection behave natively.
#[derive(Debug)]
pub struct FindState {
    /// Whether the panel is showing.
    pub open: bool,
    /// The query draft.
    pub query: TextEdit,
    /// Byte ranges of every match in the document, document order. Complete
    /// — the 1 MiB file limit bounds the count; rendering stays capped in the
    /// view, navigation is not.
    pub matches: Vec<Range<usize>>,
    /// Index into `matches` of the current match; `None` when there are none.
    pub active: Option<usize>,
    /// `Aa`, `ab` and `.*`.
    pub options: SearchOptions,
    /// Why the query matches nothing on its own terms (a bad regex).
    pub error: Option<String>,
    /// Find in selection: matches are kept inside this byte range.
    pub scope: Option<Range<usize>>,
    /// Where the search started (the caret when the bar opened, then the
    /// match last shown): a new query lands on the first match from here,
    /// not at the top of the file.
    pub origin: usize,
    /// The text changed while the panel was closed; the matches are
    /// recomputed before they are next used.
    pub stale: bool,
    /// Whether the replace row shows under the find row.
    pub replace_open: bool,
    /// The replacement draft.
    pub replacement: TextEdit,
    /// The compiled query, for regex replacements.
    matcher: Option<Matcher>,
}

impl Default for FindState {
    fn default() -> Self {
        Self::new()
    }
}

impl FindState {
    pub fn new() -> FindState {
        FindState {
            open: false,
            query: TextEdit::new(""),
            matches: Vec::new(),
            active: None,
            options: SearchOptions::default(),
            error: None,
            scope: None,
            origin: 0,
            stale: false,
            replace_open: false,
            replacement: TextEdit::new(""),
            matcher: None,
        }
    }

    /// Show the panel, keeping the last query and matches for reopening.
    pub fn open_panel(&mut self) {
        self.open = true;
    }

    /// Hide the panel; query, matches and the active match survive a reopen.
    pub fn close(&mut self) {
        self.open = false;
        self.replace_open = false;
        self.scope = None;
    }

    /// Replace the query text (seeding from a selection, say) and recompute.
    pub fn set_query(&mut self, text: &str) {
        self.query.replace_text(text);
        self.query.set_caret(self.query.text.len());
    }

    /// Show the panel and refresh matches without moving the caret or
    /// selecting a match — Vim's `/` and `?` wait for Enter.
    pub fn open_at(&mut self, text: &str) {
        self.open_panel();
        self.recompute(text);
        self.active = None;
    }

    /// Compile the query and find its matches in `text` (inside `scope`).
    fn recompute(&mut self, text: &str) {
        self.stale = false;
        self.matches.clear();
        self.error = None;
        self.matcher = match Matcher::new(&self.query.text, self.options) {
            Ok(m) => m,
            Err(e) => {
                self.error = Some(e);
                None
            }
        };
        let Some(m) = &self.matcher else {
            return;
        };
        match self.scope.clone() {
            Some(scope) => {
                let start = floor_boundary(text, scope.start);
                let end = floor_boundary(text, scope.end).max(start);
                self.matches = m
                    .find_all(&text[start..end])
                    .into_iter()
                    .map(|r| r.start + start..r.end + start)
                    .collect();
            }
            None => self.matches = m.find_all(text),
        }
    }

    /// What the match `range` becomes on replace: the replacement as typed,
    /// with `$1`-style groups expanded for a regex.
    pub fn replacement_for(&self, text: &str, range: Range<usize>) -> String {
        match &self.matcher {
            Some(m) => m.replacement_for(text, range, &self.replacement.text),
            None => self.replacement.text.clone(),
        }
    }

    /// The first match strictly after `from` (forward) or the last one ending
    /// at or before it (backward), wrapping; sets `active`.
    pub fn next_after(&mut self, from: usize, forward: bool) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            self.active = None;
            return None;
        }
        let index = if forward {
            self.matches
                .iter()
                .position(|r| r.start > from)
                .unwrap_or(0)
        } else {
            self.matches
                .iter()
                .rposition(|r| r.end <= from)
                .unwrap_or(self.matches.len() - 1)
        };
        self.active = Some(index);
        self.matches.get(index).cloned()
    }

    /// Recompute `matches` against `text`, keeping `active` on the same range
    /// when it still exists, else moving to the first match.
    pub fn refresh(&mut self, text: &str) {
        let previous = self.active.and_then(|i| self.matches.get(i).cloned());
        self.recompute(text);
        self.active = if self.matches.is_empty() {
            None
        } else {
            Some(
                previous
                    .and_then(|r| self.matches.iter().position(|m| *m == r))
                    .unwrap_or(0),
            )
        };
    }

    /// Recompute against `text` and make the first match at or after
    /// `origin` active (wrapping) — what typing a query does.
    pub fn refresh_near(&mut self, text: &str) -> Option<Range<usize>> {
        self.recompute(text);
        let origin = self.origin;
        self.first_from(origin)
    }

    /// Recompute against `text` and make the last match starting before
    /// `before` active, else the last one — a terminal searches up from
    /// its newest output.
    pub fn refresh_newest(&mut self, text: &str, before: usize) -> Option<Range<usize>> {
        self.recompute(text);
        if self.matches.is_empty() {
            self.active = None;
            return None;
        }
        let index = self
            .matches
            .iter()
            .rposition(|r| r.start < before)
            .unwrap_or(self.matches.len() - 1);
        self.active = Some(index);
        self.matches.get(index).cloned()
    }

    /// Make the first match starting at or after `pos` active (wrapping to
    /// the first match); `None` when there are none.
    pub fn first_from(&mut self, pos: usize) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            self.active = None;
            return None;
        }
        let index = self
            .matches
            .iter()
            .position(|r| r.start >= pos)
            .unwrap_or(0);
        self.active = Some(index);
        self.matches.get(index).cloned()
    }

    /// The active match's byte range, if any.
    pub fn active_range(&self) -> Option<Range<usize>> {
        self.active.and_then(|i| self.matches.get(i).cloned())
    }

    /// Advance to the next match, wrapping; `None` when there are none.
    pub fn next(&mut self) -> Option<Range<usize>> {
        self.step(1)
    }

    /// Go to the previous match, wrapping; `None` when there are none.
    pub fn prev(&mut self) -> Option<Range<usize>> {
        self.step(-1)
    }

    fn step(&mut self, delta: isize) -> Option<Range<usize>> {
        if self.matches.is_empty() {
            self.active = None;
            return None;
        }
        let len = self.matches.len() as isize;
        let current = self
            .active
            .map(|i| i as isize)
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        let next = (current + delta).rem_euclid(len) as usize;
        self.active = Some(next);
        self.matches.get(next).cloned()
    }

    /// `"3 of 42"`, `"42 matches"`, `"No results"`, `"Invalid regex"` or
    /// `""` for an empty query.
    pub fn count_label(&self) -> String {
        if self.query.text.is_empty() {
            return String::new();
        }
        if self.error.is_some() {
            return "Invalid regex".to_string();
        }
        let n = self.matches.len();
        if n == 0 {
            return "No results".to_string();
        }
        match self.active {
            Some(i) => format!("{} of {n}", i + 1),
            None => format!("{n} matches"),
        }
    }
}

fn floor_boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The match ranges of `query` in `text` with `options`; nothing for an
/// empty or invalid query.
#[cfg(test)]
fn search_with(text: &str, query: &str, options: SearchOptions) -> Vec<Range<usize>> {
    Matcher::new(query, options)
        .ok()
        .flatten()
        .map(|m| m.find_all(text))
        .unwrap_or_default()
}

/// Case-sensitive convenience for tests.
#[cfg(test)]
pub fn search(text: &str, query: &str) -> Vec<Range<usize>> {
    search_with(
        text,
        query,
        SearchOptions {
            case_sensitive: true,
            ..SearchOptions::default()
        },
    )
}

#[cfg(test)]
fn search_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    search_with(
        text,
        query,
        SearchOptions {
            case_sensitive,
            ..SearchOptions::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_finds_byte_ranges() {
        let text = "fn main() { println!(\"hi\"); }";
        assert_eq!(search(text, "println"), vec![12..19]);
        assert_eq!(search(text, "n"), vec![1..2, 6..7, 15..16, 18..19]);
        assert!(search(text, "").is_empty());
        assert!(search(text, "missing").is_empty());
    }

    #[test]
    fn search_is_unicode_correct() {
        // 'é' is two bytes; matches must start and end on char boundaries.
        let text = "café naïve café";
        let ranges = search(text, "café");
        assert_eq!(ranges.len(), 2);
        for r in &ranges {
            assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
            assert_eq!(&text[r.clone()], "café");
        }
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges[1].start, text.rfind("café").unwrap());
        // Multibyte query against multibyte text.
        let text = "のテキストと";
        let ranges = search(text, "テキ");
        assert_eq!(ranges, vec![3..9]);
        assert!(
            ranges
                .iter()
                .all(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        );
        // A query ending mid-grapheme still lands on scalar boundaries.
        let ranges = search("áb", "b");
        assert_eq!(ranges, vec![3..4]);
    }

    #[test]
    fn search_case_insensitive_and_sensitive() {
        let text = "Foo foo FOO bar";
        assert_eq!(search_matches(text, "foo", false).len(), 3);
        assert_eq!(search_matches(text, "foo", true).len(), 1);
        assert_eq!(search_matches("Émile éMILE", "émile", false).len(), 2);
        // Per-char `eq_ignore_case`: 'ß' does not fold to "ss".
        assert_eq!(search_matches("Straße STRASSE", "strasse", false).len(), 1);
    }

    #[test]
    fn search_does_not_overlap() {
        assert_eq!(search("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(search("aaa", "aa"), vec![0..2]);
    }

    #[test]
    fn find_state_navigation_wraps() {
        let mut f = FindState::new();
        f.set_query("a");
        f.refresh("a b a c a");
        assert_eq!(f.matches, vec![0..1, 4..5, 8..9]);
        assert_eq!(f.active, Some(0));
        assert_eq!(f.active_range(), Some(0..1));
        assert_eq!(f.next(), Some(4..5));
        assert_eq!(f.next(), Some(8..9));
        assert_eq!(f.next(), Some(0..1), "wraps to first");
        assert_eq!(f.prev(), Some(8..9), "wraps to last");
        assert_eq!(f.count_label(), "3 of 3");
    }

    #[test]
    fn find_state_refresh_preserves_active_range() {
        let mut f = FindState::new();
        f.set_query("ab");
        f.refresh("ab x ab y ab");
        f.next(); // active = second 'ab' at 5..7
        assert_eq!(f.active_range(), Some(5..7));
        f.refresh("ab x ab y ab z");
        assert_eq!(f.active_range(), Some(5..7), "same range keeps its index");
        f.refresh("ab x ab"); // third match gone
        assert_eq!(f.active, Some(1), "falls back to first remaining");
        f.refresh("nothing here");
        assert_eq!(f.active, None);
        assert_eq!(f.count_label(), "No results");
    }

    #[test]
    fn find_state_empty_query_and_close() {
        let mut f = FindState::new();
        f.open_panel();
        assert!(f.open);
        f.set_query("");
        f.refresh("text");
        assert!(f.matches.is_empty());
        assert_eq!(f.count_label(), "");
        f.close();
        assert!(!f.open);
        assert!(f.query.text.is_empty());
    }

    #[test]
    fn open_at_does_not_move_the_active_match() {
        let mut f = FindState::new();
        f.set_query("foo");
        f.open_at("foo bar foo");
        assert!(f.open);
        assert_eq!(f.matches.len(), 2);
        assert!(f.active.is_none(), "Vim waits for Enter");
        assert!(f.active_range().is_none());
    }

    #[test]
    fn next_after_walks_from_a_byte_and_wraps() {
        let mut f = FindState::new();
        f.set_query("foo");
        f.open_at("foo bar foo foo");
        // Matches at 0, 8, 12.
        assert_eq!(f.next_after(0, true), Some(8..11));
        assert_eq!(f.next_after(8, true), Some(12..15));
        assert_eq!(f.next_after(12, true), Some(0..3), "wraps forward");
        assert_eq!(f.next_after(12, false), Some(8..11));
        assert_eq!(f.next_after(0, false), Some(12..15), "wraps backward");
        f.set_query("zzz");
        f.open_at("foo bar");
        assert_eq!(f.next_after(0, true), None);
        assert!(f.active.is_none());
    }

    #[test]
    fn find_state_steps_on_empty_matches() {
        let mut f = FindState::new();
        f.set_query("zzz");
        f.refresh("abc");
        assert_eq!(f.next(), None);
        assert_eq!(f.prev(), None);
        assert_eq!(f.active, None);
    }

    #[test]
    fn find_state_stores_and_navigates_all_matches() {
        // No hidden result cutoff: every match in the (1 MiB-bounded)
        // document is stored and reachable by next/prev.
        let text = "hit\n".repeat(5000);
        let mut f = FindState::new();
        f.set_query("hit");
        f.refresh(&text);
        assert_eq!(f.matches.len(), 5000, "all matches stored, no cutoff");
        assert_eq!(f.count_label(), "1 of 5000");
        for _ in 0..4999 {
            assert!(f.next().is_some());
        }
        assert_eq!(f.active, Some(4999));
        assert_eq!(f.active_range(), Some(19996..19999));
        assert_eq!(f.count_label(), "5000 of 5000");
        assert_eq!(f.prev(), Some(19992..19995), "steps back off the end");
    }

    #[test]
    fn typing_lands_on_the_first_match_from_the_origin() {
        let mut f = FindState::new();
        f.set_query("x");
        f.origin = 5;
        assert_eq!(f.refresh_near("x x x x"), Some(6..7));
        f.origin = 7;
        assert_eq!(f.refresh_near("x x x x"), Some(0..1), "wraps");
    }

    #[test]
    fn a_terminal_starts_from_the_newest_match() {
        let mut f = FindState::new();
        f.set_query("err");
        let text = "err 1\nok\nerr 2\nok\nerr 3\n";
        assert_eq!(f.refresh_newest(text, text.len()), Some(18..21));
        assert_eq!(f.count_label(), "3 of 3");
        assert_eq!(f.refresh_newest(text, 18), Some(9..12), "above the view");
    }

    #[test]
    fn options_scope_and_errors() {
        let mut f = FindState::new();
        f.set_query("row");
        f.options.whole_word = true;
        f.refresh("row rows row");
        assert_eq!(f.matches, vec![0..3, 9..12]);
        f.scope = Some(4..12);
        f.refresh("row rows row");
        assert_eq!(f.matches, vec![9..12], "only inside the selection");
        f.scope = None;
        f.options = SearchOptions {
            regex: true,
            ..SearchOptions::default()
        };
        f.set_query("(");
        f.refresh("abc");
        assert!(f.matches.is_empty());
        assert_eq!(f.count_label(), "Invalid regex");
        f.set_query(r"(\w)(\d)");
        f.replacement.replace_text("$2$1");
        f.refresh("a1 b2");
        let r = f.active_range().unwrap();
        assert_eq!(f.replacement_for("a1 b2", r), "1a");
    }

    #[test]
    fn vietnamese_without_marks_finds_marked_text() {
        assert_eq!(search_matches("Việt viet VIỆT", "viet", false).len(), 3);
        assert_eq!(search_matches("Việt viet VIỆT", "việt", false).len(), 2);
    }
}
