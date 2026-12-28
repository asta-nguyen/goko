//! Everyday editing commands for the code field, as pure plans over the
//! document text: bracket and quote pairs, moving and duplicating lines, the
//! caret's line and column, and the byte a "go to line" lands on.
//!
//! Each plan is an [`IndentEdit`] (replace `start..end` with `text`, then
//! select `anchor..focus`), the same shape `indent::plan_indent` returns, so
//! `code.rs` applies every one as a single undo step.

use crate::editor::indent::IndentEdit;

/// The closing character for an opener the field pairs, or `None`.
pub fn closer_for(open: char) -> Option<char> {
    Some(match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '"' => '"',
        '\'' => '\'',
        '`' => '`',
        _ => return None,
    })
}

fn is_closer(c: char) -> bool {
    matches!(c, ')' | ']' | '}' | '"' | '\'' | '`')
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

/// What typing `typed` should do around the selection `sel_start..sel_end`,
/// or `None` to let the field insert it as usual.
///
/// - An opener over a selection wraps it (`(sel)`) and keeps it selected.
/// - An opener at a caret inserts the pair with the caret between, when the
///   next character is the end of the line, whitespace or a closer, and (for
///   quotes) the previous character is not a word character or a quote.
/// - A closer or quote typed in front of the same character steps over it.
pub fn plan_type(doc: &str, sel_start: usize, sel_end: usize, typed: char) -> Option<IndentEdit> {
    let (a, b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    let next = doc[b..].chars().next();
    let prev = doc[..a].chars().next_back();
    if a != b {
        let close = closer_for(typed)?;
        let inner = &doc[a..b];
        // A selection that spans lines is wrapped too: quoting or bracketing
        // a block is as common as a word.
        let text = format!("{typed}{inner}{close}");
        let open_len = typed.len_utf8();
        return Some(IndentEdit {
            start: a,
            end: b,
            text,
            anchor: a + open_len,
            focus: a + open_len + inner.len(),
        });
    }
    if is_closer(typed) && next == Some(typed) {
        let at = b + typed.len_utf8();
        return Some(IndentEdit {
            start: a,
            end: a,
            text: String::new(),
            anchor: at,
            focus: at,
        });
    }
    let close = closer_for(typed)?;
    let next_ok = match next {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, ')' | ']' | '}' | ',' | ';' | ':'),
    };
    if !next_ok {
        return None;
    }
    if is_quote(typed) && prev.is_some_and(|p| p.is_alphanumeric() || p == '_' || is_quote(p)) {
        return None;
    }
    let at = a + typed.len_utf8();
    Some(IndentEdit {
        start: a,
        end: a,
        text: format!("{typed}{close}"),
        anchor: at,
        focus: at,
    })
}

/// Backspace at a caret between an empty pair (`(|)`) deletes both halves.
pub fn plan_backspace(doc: &str, sel_start: usize, sel_end: usize) -> Option<IndentEdit> {
    if sel_start != sel_end {
        return None;
    }
    let at = sel_start;
    let prev = doc[..at].chars().next_back()?;
    let next = doc[at..].chars().next()?;
    if closer_for(prev) != Some(next) {
        return None;
    }
    let start = at - prev.len_utf8();
    Some(IndentEdit {
        start,
        end: at + next.len_utf8(),
        text: String::new(),
        anchor: start,
        focus: start,
    })
}

/// Byte range of the whole lines the selection touches, each with its line
/// break. A selection that ends at the start of a line leaves that line out,
/// as editors do for a selection made by dragging down whole lines.
fn line_block(doc: &str, sel_start: usize, sel_end: usize) -> (usize, usize) {
    let (a, mut b) = (sel_start.min(sel_end), sel_start.max(sel_end));
    if b > a && doc[..b].ends_with('\n') {
        b -= 1;
    }
    let start = doc[..a].rfind('\n').map_or(0, |i| i + 1);
    let end = doc[b..].find('\n').map_or(doc.len(), |i| b + i + 1);
    (start, end)
}

/// The text of `start..end` with exactly one trailing line break — the
/// document's last line has none of its own.
fn with_break(doc: &str, start: usize, end: usize, nl: &str) -> String {
    let s = &doc[start..end];
    if s.ends_with('\n') {
        s.to_string()
    } else {
        format!("{s}{nl}")
    }
}

/// The line break the document uses: `\r\n` when its first break is one.
fn newline(doc: &str) -> &'static str {
    match doc.find('\n') {
        Some(i) if i > 0 && doc.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

/// ⌥↑ / ⌥↓: swap the lines the selection touches with the line above or
/// below; the selection moves with them. `None` at the top or bottom.
pub fn plan_move_lines(
    doc: &str,
    sel_start: usize,
    sel_end: usize,
    down: bool,
) -> Option<IndentEdit> {
    let (start, end) = line_block(doc, sel_start, sel_end);
    let nl = newline(doc);
    if down {
        if end >= doc.len() {
            return None;
        }
        let next_end = doc[end..].find('\n').map_or(doc.len(), |i| end + i + 1);
        let block = with_break(doc, start, end, nl);
        let below = with_break(doc, end, next_end, nl);
        let mut text = format!("{below}{block}");
        // The swapped pair keeps the document's ending: no break is added
        // when the line moved past was the last one without its own.
        if next_end == doc.len() && !doc.ends_with('\n') {
            text.truncate(text.len() - nl.len());
        }
        let shift = below.len();
        Some(IndentEdit {
            start,
            end: next_end,
            text,
            anchor: sel_start + shift,
            focus: sel_end + shift,
        })
    } else {
        if start == 0 {
            return None;
        }
        let prev_start = doc[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        let above = with_break(doc, prev_start, start, nl);
        let block = with_break(doc, start, end, nl);
        let mut text = format!("{block}{above}");
        if end == doc.len() && !doc.ends_with('\n') {
            text.truncate(text.len() - nl.len());
        }
        let shift = start - prev_start;
        Some(IndentEdit {
            start: prev_start,
            end,
            text,
            anchor: sel_start - shift,
            focus: sel_end - shift,
        })
    }
}

/// ⇧⌥↓ / ⇧⌥↑: copy the lines the selection touches below (the selection
/// follows the copy) or above (the selection stays on the original).
pub fn plan_duplicate_lines(doc: &str, sel_start: usize, sel_end: usize, down: bool) -> IndentEdit {
    let (start, end) = line_block(doc, sel_start, sel_end);
    let nl = newline(doc);
    let block = &doc[start..end];
    let ends = block.ends_with('\n');
    let copy_len = block.len() + if ends { 0 } else { nl.len() };
    let text = if ends {
        format!("{block}{block}")
    } else {
        format!("{block}{nl}{block}")
    };
    let shift = if down { copy_len } else { 0 };
    IndentEdit {
        start,
        end,
        text,
        anchor: sel_start + shift,
        focus: sel_end + shift,
    }
}

/// The byte where 1-based `line` (and optional 1-based `col`) starts, both
/// clamped to the document.
pub fn line_byte(doc: &str, line: usize, col: Option<usize>) -> usize {
    let mut start = 0;
    for _ in 1..line.max(1) {
        match doc[start..].find('\n') {
            Some(i) => start += i + 1,
            None => break,
        }
    }
    let line_end = doc[start..].find('\n').map_or(doc.len(), |i| start + i);
    let line_text = doc[start..line_end].trim_end_matches('\r');
    let col = col.unwrap_or(1).max(1) - 1;
    start
        + line_text
            .char_indices()
            .nth(col)
            .map_or(line_text.len(), |(i, _)| i)
}

/// Parse a "go to line" entry: `42`, `42:7` or `42,7`.
pub fn parse_line_target(input: &str) -> Option<(usize, Option<usize>)> {
    let input = input.trim().trim_start_matches(':');
    let (line, col) = match input.split_once([':', ',']) {
        Some((l, c)) => (l, Some(c.trim())),
        None => (input, None),
    };
    let line = line.trim().parse::<usize>().ok().filter(|n| *n > 0)?;
    let col = match col {
        Some(c) if !c.is_empty() => Some(c.parse::<usize>().ok().filter(|n| *n > 0)?),
        _ => None,
    };
    Some((line, col))
}

/// The line break style the status line names.
pub fn line_ending_label(doc: &str) -> &'static str {
    if newline(doc) == "\r\n" { "CRLF" } else { "LF" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(doc: &str, e: &IndentEdit) -> (String, usize, usize) {
        let mut out = doc.to_string();
        out.replace_range(e.start..e.end, &e.text);
        (out, e.anchor, e.focus)
    }

    #[test]
    fn an_opener_at_a_caret_inserts_the_pair_and_sits_between() {
        let e = plan_type("f", 1, 1, '(').unwrap();
        assert_eq!(apply("f", &e), ("f()".into(), 2, 2));
        let e = plan_type("a  b", 2, 2, '[').unwrap();
        assert_eq!(apply("a  b", &e), ("a [] b".into(), 3, 3));
    }

    #[test]
    fn an_opener_before_a_word_inserts_alone() {
        assert!(plan_type("abc", 0, 0, '(').is_none());
    }

    #[test]
    fn quotes_after_a_word_character_insert_alone() {
        assert!(plan_type("don", 3, 3, '\'').is_none());
        assert!(plan_type("x", 1, 1, '"').is_none());
        let e = plan_type("x = ", 4, 4, '"').unwrap();
        assert_eq!(apply("x = ", &e).0, "x = \"\"");
    }

    #[test]
    fn a_selection_is_wrapped_and_stays_selected() {
        let e = plan_type("let a = b;", 8, 9, '(').unwrap();
        assert_eq!(apply("let a = b;", &e), ("let a = (b);".into(), 9, 10));
        let e = plan_type("hi", 0, 2, '"').unwrap();
        assert_eq!(apply("hi", &e), ("\"hi\"".into(), 1, 3));
    }

    #[test]
    fn a_closer_in_front_of_the_same_closer_steps_over_it() {
        let e = plan_type("f()", 2, 2, ')').unwrap();
        assert_eq!(apply("f()", &e), ("f()".into(), 3, 3));
        let e = plan_type("\"\"", 1, 1, '"').unwrap();
        assert_eq!(apply("\"\"", &e), ("\"\"".into(), 2, 2));
        assert!(plan_type("f(", 2, 2, ')').is_none());
    }

    #[test]
    fn backspace_inside_an_empty_pair_deletes_both() {
        let e = plan_backspace("f()", 2, 2).unwrap();
        assert_eq!(apply("f()", &e), ("f".into(), 1, 1));
        assert!(plan_backspace("f(x)", 2, 2).is_none());
        assert!(plan_backspace("()", 0, 2).is_none());
    }

    #[test]
    fn move_lines_swaps_with_the_neighbour_and_keeps_the_selection_on_the_text() {
        let doc = "a\nbb\nc\n";
        let e = plan_move_lines(doc, 3, 3, true).unwrap();
        let (out, a, f) = apply(doc, &e);
        assert_eq!(out, "a\nc\nbb\n");
        assert_eq!(&out[a - 1..a + 1], "bb");
        assert_eq!(a, f);
        let e = plan_move_lines(doc, 3, 3, false).unwrap();
        let (out, a, _) = apply(doc, &e);
        assert_eq!(out, "bb\na\nc\n");
        assert_eq!(a, 1);
        assert!(plan_move_lines(doc, 0, 0, false).is_none());
        assert!(plan_move_lines(doc, 6, 6, true).is_none());
    }

    #[test]
    fn move_lines_keeps_a_last_line_without_a_break() {
        let doc = "a\nb";
        let (out, a, _) = apply(doc, &plan_move_lines(doc, 0, 0, true).unwrap());
        assert_eq!(out, "b\na");
        assert_eq!(a, 2);
        let (out, a, _) = apply(doc, &plan_move_lines(doc, 2, 3, false).unwrap());
        assert_eq!(out, "b\na");
        assert_eq!(a, 0);
    }

    #[test]
    fn move_lines_keeps_crlf() {
        let doc = "a\r\nb\r\n";
        let (out, _, _) = apply(doc, &plan_move_lines(doc, 0, 0, true).unwrap());
        assert_eq!(out, "b\r\na\r\n");
    }

    #[test]
    fn a_multi_line_selection_moves_as_one_block() {
        let doc = "1\n2\n3\n4\n";
        let (out, a, f) = apply(doc, &plan_move_lines(doc, 2, 5, true).unwrap());
        assert_eq!(out, "1\n4\n2\n3\n");
        assert_eq!((a, f), (4, 7));
    }

    #[test]
    fn duplicate_copies_the_lines_and_moves_the_selection_with_the_copy() {
        let doc = "a\nb\n";
        let (out, a, _) = apply(doc, &plan_duplicate_lines(doc, 2, 2, true));
        assert_eq!(out, "a\nb\nb\n");
        assert_eq!(a, 4);
        let (out, a, _) = apply(doc, &plan_duplicate_lines(doc, 2, 2, false));
        assert_eq!(out, "a\nb\nb\n");
        assert_eq!(a, 2);
        let (out, _, _) = apply("x", &plan_duplicate_lines("x", 1, 1, true));
        assert_eq!(out, "x\nx");
    }

    #[test]
    fn line_byte_clamps_lines_and_columns() {
        let doc = "ab\nçd\n\nz";
        assert_eq!(line_byte(doc, 2, Some(2)), 5);
        assert_eq!(line_byte(doc, 99, None), 8);
        assert_eq!(line_byte(doc, 1, Some(99)), 2);
    }

    #[test]
    fn line_targets_parse() {
        assert_eq!(parse_line_target("42"), Some((42, None)));
        assert_eq!(parse_line_target(":42:7"), Some((42, Some(7))));
        assert_eq!(parse_line_target("3,2"), Some((3, Some(2))));
        assert_eq!(parse_line_target("0"), None);
        assert_eq!(parse_line_target("x"), None);
    }
}
