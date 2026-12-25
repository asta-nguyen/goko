//! The one text matcher behind every search box: find in a file, find in a
//! terminal, find in a diff and search across a project.
//!
//! A query is matched as typed, or as a regular expression, optionally as a
//! whole word, with or without case. Accents follow the query: a query
//! written without accent marks matches accented text too (`viet` finds
//! `Việt`, `duong` finds `Đường`), and a query with marks matches those marks
//! only. Text is compared in canonical form either way, so `Việt` typed as
//! one character per letter matches `Việt` stored as letters plus combining
//! marks. Every range returned is a byte range of the original text on
//! character boundaries.

use memchr::memmem;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use unicode_normalization::char::{decompose_canonical, is_combining_mark};
use unicode_normalization::UnicodeNormalization;

/// The toggles a search box shows.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct SearchOptions {
    /// `Aa`: letters must match case.
    #[serde(default)]
    pub case_sensitive: bool,
    /// `ab|`: a match may not continue a word on either side.
    #[serde(default)]
    pub whole_word: bool,
    /// `.*`: the query is a regular expression.
    #[serde(default)]
    pub regex: bool,
}

/// How text is reduced before a literal query is looked for in it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Fold {
    lower: bool,
    accents: bool,
}

#[derive(Debug)]
enum Kind {
    /// The query reduced by `fold`.
    Literal {
        needle: String,
        fold: Fold,
    },
    Regex(Regex),
}

/// A compiled query.
#[derive(Debug)]
pub struct Matcher {
    kind: Kind,
    whole_word: bool,
}

/// A text reduced for a literal query, with the way back to the original
/// bytes. ASCII text needs no map.
struct Folded<'a> {
    key: std::borrow::Cow<'a, str>,
    /// `(key byte, original byte)` at the start of every original cluster,
    /// plus a final `(key.len(), text.len())`; empty when the key and the text
    /// share offsets.
    map: Vec<(u32, u32)>,
}

impl Matcher {
    /// Compile `query`. `Ok(None)` for an empty query, `Err` with a short
    /// reason for a regular expression that does not compile.
    pub fn new(query: &str, options: SearchOptions) -> Result<Option<Matcher>, String> {
        if query.is_empty() {
            return Ok(None);
        }
        if options.regex {
            let pattern = if options.whole_word {
                format!(r"\b(?:{query})\b")
            } else {
                query.to_string()
            };
            let regex = RegexBuilder::new(&pattern)
                .case_insensitive(!options.case_sensitive)
                .multi_line(true)
                .size_limit(1 << 22)
                .build()
                .map_err(|error| regex_error(&error))?;
            return Ok(Some(Matcher {
                kind: Kind::Regex(regex),
                whole_word: false,
            }));
        }
        let query: String = query.nfc().collect();
        let fold = Fold {
            lower: !options.case_sensitive,
            accents: !has_accents(&query),
        };
        let needle = fold_str(&query, fold);
        if needle.is_empty() {
            return Ok(None);
        }
        Ok(Some(Matcher {
            kind: Kind::Literal { needle, fold },
            whole_word: options.whole_word,
        }))
    }

    /// Whether the query is a regular expression.
    pub fn is_regex(&self) -> bool {
        matches!(self.kind, Kind::Regex(_))
    }

    /// Every non-overlapping match in `text`, in order.
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        self.find_capped(text, usize::MAX)
    }

    /// At most `cap` matches, in order.
    pub fn find_capped(&self, text: &str, cap: usize) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        if cap == 0 {
            return out;
        }
        match &self.kind {
            Kind::Regex(regex) => {
                for m in regex.find_iter(text) {
                    if m.start() == m.end() {
                        continue;
                    }
                    out.push(m.range());
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            Kind::Literal { needle, fold } => {
                if needle.is_ascii() || !text.is_ascii() {
                    let folded = fold_text(text, *fold);
                    let finder = memmem::Finder::new(needle.as_bytes());
                    let key = folded.key.as_bytes();
                    let mut from = 0;
                    while from <= key.len() {
                        let Some(at) = finder.find(&key[from..]) else {
                            break;
                        };
                        let start = from + at;
                        let end = start + needle.len();
                        let range = folded.original(start, end);
                        match range {
                            Some(range) if !self.whole_word || is_whole_word(text, &range) => {
                                out.push(range);
                                if out.len() >= cap {
                                    break;
                                }
                                from = end;
                            }
                            _ => {
                                from = start + 1;
                                while from < key.len() && !folded.key.is_char_boundary(from) {
                                    from += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Whether `text` holds a match.
    pub fn is_match(&self, text: &str) -> bool {
        !self.find_capped(text, 1).is_empty()
    }

    /// What the match `range` of `text` becomes: `replacement` as written, or
    /// with `$1`, `${name}` and `$$` expanded for a regular expression.
    pub fn replacement_for(&self, text: &str, range: Range<usize>, replacement: &str) -> String {
        match &self.kind {
            Kind::Regex(regex) => {
                let Some(caps) = regex.captures_at(text, range.start) else {
                    return replacement.to_string();
                };
                let mut out = String::new();
                caps.expand(replacement, &mut out);
                out
            }
            Kind::Literal { .. } => replacement.to_string(),
        }
    }

    /// `text` with every match replaced, and how many there were.
    pub fn replace_all(&self, text: &str, replacement: &str) -> (String, usize) {
        let ranges = self.find_all(text);
        if ranges.is_empty() {
            return (text.to_string(), 0);
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for range in &ranges {
            out.push_str(&text[last..range.start]);
            out.push_str(&self.replacement_for(text, range.clone(), replacement));
            last = range.end;
        }
        out.push_str(&text[last..]);
        (out, ranges.len())
    }
}

/// The first line of a regex compile error, which names what is wrong.
fn regex_error(error: &regex::Error) -> String {
    let text = error.to_string();
    let reason = text
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("error:"))
        .map(|line| {
            line.trim_start()
                .trim_start_matches("error:")
                .trim()
                .to_string()
        });
    match reason {
        Some(reason) if !reason.is_empty() => format!("Invalid regular expression: {reason}"),
        _ => "Invalid regular expression".to_string(),
    }
}

/// Whether `query` carries an accent mark or a letter that only differs from
/// a plain one by its mark (`đ`), so its marks must match exactly.
fn has_accents(query: &str) -> bool {
    query.chars().any(|c| {
        if matches!(c, 'đ' | 'Đ') || is_combining_mark(c) {
            return true;
        }
        let mut marked = false;
        decompose_canonical(c, |d| marked |= is_combining_mark(d));
        marked
    })
}

/// A word character for whole-word matching: a letter, a digit, `_`, or a
/// mark that belongs to the letter before it.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_combining_mark(c)
}

fn is_whole_word(text: &str, range: &Range<usize>) -> bool {
    let before = text[..range.start].chars().next_back();
    let after = text[range.end..].chars().next();
    let first = text[range.clone()].chars().next();
    let last = text[range.clone()].chars().next_back();
    let left_ok = !(before.is_some_and(is_word_char) && first.is_some_and(is_word_char));
    let right_ok = !(after.is_some_and(is_word_char) && last.is_some_and(is_word_char));
    left_ok && right_ok
}

/// One cluster (a character and the marks after it) reduced by `fold`.
fn fold_cluster(cluster: &str, fold: Fold, out: &mut String) {
    let push = |c: char, out: &mut String| {
        if fold.lower {
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    };
    if fold.accents {
        for c in cluster.chars() {
            match c {
                'đ' => push('d', out),
                'Đ' => push('D', out),
                _ => decompose_canonical(c, |d| {
                    if !is_combining_mark(d) {
                        push(d, out);
                    }
                }),
            }
        }
    } else if cluster.len() == 1 || cluster.chars().nth(1).is_none() {
        for c in cluster.chars() {
            push(c, out);
        }
    } else {
        for c in cluster.nfc() {
            push(c, out);
        }
    }
}

fn fold_str(text: &str, fold: Fold) -> String {
    let mut out = String::with_capacity(text.len());
    for (start, end) in clusters(text) {
        fold_cluster(&text[start..end], fold, &mut out);
    }
    out
}

/// Byte ranges of each character together with the combining marks that
/// follow it.
fn clusters(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, c) = chars.next()?;
        let mut end = start + c.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !is_combining_mark(next) {
                break;
            }
            end = at + next.len_utf8();
            chars.next();
        }
        Some((start, end))
    })
}

fn fold_text(text: &str, fold: Fold) -> Folded<'_> {
    if text.is_ascii() {
        let key = if fold.lower && text.bytes().any(|b| b.is_ascii_uppercase()) {
            std::borrow::Cow::Owned(text.to_ascii_lowercase())
        } else {
            std::borrow::Cow::Borrowed(text)
        };
        return Folded {
            key,
            map: Vec::new(),
        };
    }
    let mut key = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len() / 2);
    for (start, end) in clusters(text) {
        map.push((key.len() as u32, start as u32));
        fold_cluster(&text[start..end], fold, &mut key);
    }
    map.push((key.len() as u32, text.len() as u32));
    Folded {
        key: std::borrow::Cow::Owned(key),
        map,
    }
}

impl Folded<'_> {
    /// The original byte range of key bytes `start..end`, when both ends fall
    /// on cluster boundaries (a match inside a cluster's reduction is none).
    fn original(&self, start: usize, end: usize) -> Option<Range<usize>> {
        if self.map.is_empty() {
            return Some(start..end);
        }
        let first = |at: usize| self.map.partition_point(|&(k, _)| (k as usize) < at);
        let mut i = first(start);
        if self.map.get(i)?.0 as usize != start {
            return None;
        }
        // A cluster that reduces to nothing shares its key offset with the
        // next one; start at the last of them, the one with content.
        while i + 1 < self.map.len() && self.map[i + 1].0 as usize == start {
            i += 1;
        }
        let a = self.map[i].1 as usize;
        let j = first(end);
        let &(k, b) = self.map.get(j)?;
        if k as usize != end {
            return None;
        }
        let b = b as usize;
        (a < b).then_some(a..b)
    }
}

/// A list filter: every whitespace-separated term of `query` appears in
/// `text`, ignoring case and, for terms written without marks, accents.
pub fn filter_matches(text: &str, query: &str) -> bool {
    let terms: Vec<&str> = query.split_whitespace().collect();
    if terms.is_empty() {
        return true;
    }
    terms.iter().all(|term| {
        Matcher::new(term, SearchOptions::default())
            .ok()
            .flatten()
            .is_some_and(|m| m.is_match(text))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, query: &str, options: SearchOptions) -> Vec<&'static str> {
        let m = Matcher::new(query, options).unwrap().unwrap();
        m.find_all(text)
            .into_iter()
            .map(|r| &*Box::leak(text[r].to_string().into_boxed_str()))
            .collect()
    }

    fn plain() -> SearchOptions {
        SearchOptions::default()
    }

    #[test]
    fn literal_ignores_case_unless_asked() {
        assert_eq!(find("Foo foo FOO", "foo", plain()).len(), 3);
        let cs = SearchOptions {
            case_sensitive: true,
            ..plain()
        };
        assert_eq!(find("Foo foo FOO", "foo", cs), vec!["foo"]);
    }

    #[test]
    fn matches_do_not_overlap_and_sit_on_char_boundaries() {
        let m = Matcher::new("aa", plain()).unwrap().unwrap();
        assert_eq!(m.find_all("aaaa"), vec![0..2, 2..4]);
        let text = "café naïve café";
        let m = Matcher::new("café", plain()).unwrap().unwrap();
        for r in m.find_all(text) {
            assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
            assert_eq!(&text[r], "café");
        }
    }

    #[test]
    fn vietnamese_case_and_accents() {
        let text = "Tiếng Việt\nTIẾNG VIỆT\ntiếng việt\nĐường đường DUONG";
        // A query with marks matches those marks, any case.
        assert_eq!(find(text, "việt", plain()), vec!["Việt", "VIỆT", "việt"]);
        assert_eq!(find(text, "đường", plain()), vec!["Đường", "đường"]);
        // A query without marks matches every accented form too.
        assert_eq!(find(text, "viet", plain()), vec!["Việt", "VIỆT", "việt"]);
        assert_eq!(
            find(text, "duong", plain()),
            vec!["Đường", "đường", "DUONG"]
        );
        // A marked query does not match other marks.
        assert!(find("Viet Viết", "việt", plain()).is_empty());
    }

    #[test]
    fn composed_and_decomposed_text_match_each_other() {
        let decomposed = "Vie\u{0323}\u{0302}t Nam";
        let composed = "Việt";
        let m = Matcher::new(composed, plain()).unwrap().unwrap();
        assert_eq!(m.find_all(decomposed), vec![0..8]);
        let m = Matcher::new("vie\u{0323}\u{0302}t", plain())
            .unwrap()
            .unwrap();
        assert_eq!(m.find_all("Việt").len(), 1);
    }

    #[test]
    fn sharp_s_does_not_fold_to_ss() {
        assert_eq!(find("Straße STRASSE", "strasse", plain()), vec!["STRASSE"]);
    }

    #[test]
    fn whole_word() {
        let ww = SearchOptions {
            whole_word: true,
            ..plain()
        };
        let text = "render_row(r); render_row_cached(r); prerender_row";
        let m = Matcher::new("render_row", ww).unwrap().unwrap();
        assert_eq!(m.find_all(text), vec![0..10]);
        // A query that ends in punctuation needs no boundary there.
        let m = Matcher::new("row(", ww).unwrap().unwrap();
        assert!(m.find_all(text).is_empty());
        let m = Matcher::new("(r)", ww).unwrap().unwrap();
        assert_eq!(m.find_all(text).len(), 2);
        // Vietnamese words.
        assert_eq!(find("việt việtnam việt", "việt", ww), vec!["việt", "việt"]);
    }

    #[test]
    fn regex_with_captures_and_errors() {
        let re = SearchOptions {
            regex: true,
            ..plain()
        };
        assert_eq!(find("a1 b22 c", r"\d+", re), vec!["1", "22"]);
        let m = Matcher::new(r"(\w+)_id", re).unwrap().unwrap();
        let (out, n) = m.replace_all("user_id post_id", "${1}Id");
        assert_eq!((out.as_str(), n), ("userId postId", 2));
        let err = Matcher::new("(", re).unwrap_err();
        assert!(err.starts_with("Invalid regular expression"), "{err}");
        // Empty matches are skipped.
        assert!(find("abc", "x*", re).is_empty());
        let ww = SearchOptions {
            regex: true,
            whole_word: true,
            ..plain()
        };
        assert_eq!(find("row rows", "rows?", ww), vec!["row", "rows"]);
    }

    #[test]
    fn literal_replace_keeps_dollars() {
        let m = Matcher::new("cat", plain()).unwrap().unwrap();
        assert_eq!(m.replace_all("Cat cat", "$1").0, "$1 $1");
    }

    #[test]
    fn empty_queries_match_nothing() {
        assert!(Matcher::new("", plain()).unwrap().is_none());
    }

    #[test]
    fn filter_needs_every_term() {
        assert!(filter_matches("src/editor/Code.rs", "code src"));
        assert!(!filter_matches("src/editor/Code.rs", "code lib"));
        assert!(filter_matches("Tiếng Việt", "viet"));
        assert!(filter_matches("anything", "  "));
    }

    #[test]
    fn capped_results_stop_early() {
        let m = Matcher::new("a", plain()).unwrap().unwrap();
        assert_eq!(m.find_capped("aaaa", 2).len(), 2);
    }

    #[test]
    fn a_megabyte_is_searched_quickly() {
        let text = "fn main() { let việt = 1; }\n".repeat(40_000);
        let m = Matcher::new("viet", plain()).unwrap().unwrap();
        let t = std::time::Instant::now();
        assert_eq!(m.find_all(&text).len(), 40_000);
        let ascii = "fn main() { let value = 1; }\n".repeat(40_000);
        let m = Matcher::new("VALUE", plain()).unwrap().unwrap();
        assert_eq!(m.find_all(&ascii).len(), 40_000);
        // Generous bound for debug builds on slow machines.
        assert!(t.elapsed().as_secs_f64() < 5.0);
    }
}
