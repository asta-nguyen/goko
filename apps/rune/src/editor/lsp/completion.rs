//! Completion items from a language server: parsing a
//! `textDocument/completion` reply, ranking items against the typed prefix,
//! and where the word being completed starts. Pure data — no I/O or UI.

use serde_json::Value;

/// One completion item, reduced to what the list shows and what Accept
/// inserts. Snippets are off in the client capabilities, so `insert` is
/// plain text.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub detail: Option<String>,
    /// LSP `CompletionItemKind` (1–25), 0 when the server gave none.
    pub kind: u8,
    pub insert: String,
    /// The text ranking matches the prefix against (`filterText`, else the
    /// label).
    pub filter: String,
    pub sort: String,
    /// The `textEdit` range as `(line, character)` pairs in UTF-16, when the
    /// server says exactly what the insert replaces.
    pub edit: Option<((u32, u32), (u32, u32))>,
}

/// Items in a completion reply: an array, a `CompletionList`, or nothing.
/// At most `cap` items are kept (servers can send thousands).
pub fn parse(result: &Value, cap: usize) -> Vec<Item> {
    let items = match result {
        Value::Array(items) => items.as_slice(),
        Value::Object(list) => match list.get("items") {
            Some(Value::Array(items)) => items.as_slice(),
            _ => &[],
        },
        _ => &[],
    };
    items.iter().take(cap).filter_map(item).collect()
}

fn item(v: &Value) -> Option<Item> {
    let label = v.get("label")?.as_str()?.to_string();
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let (edit, edit_text) = match v.get("textEdit") {
        Some(te) => {
            // `TextEdit` has `range`; `InsertReplaceEdit` has `insert` and
            // `replace`: inserting keeps the text after the caret.
            let range = te.get("range").or_else(|| te.get("insert"));
            (
                range.and_then(range_of),
                te.get("newText").and_then(Value::as_str),
            )
        }
        None => (None, None),
    };
    let insert = edit_text
        .map(str::to_string)
        .or_else(|| text("insertText"))
        .unwrap_or_else(|| label.clone());
    Some(Item {
        filter: text("filterText").unwrap_or_else(|| label.clone()),
        sort: text("sortText").unwrap_or_else(|| label.clone()),
        detail: text("detail").filter(|d| !d.trim().is_empty()),
        kind: v.get("kind").and_then(Value::as_u64).unwrap_or(0).min(255) as u8,
        insert,
        edit,
        label,
    })
}

fn range_of(r: &Value) -> Option<((u32, u32), (u32, u32))> {
    let p = |k: &str| -> Option<(u32, u32)> {
        let at = r.get(k)?;
        Some((
            at.get("line")?.as_u64()? as u32,
            at.get("character")?.as_u64()? as u32,
        ))
    };
    Some((p("start")?, p("end")?))
}

/// Whether `c` continues an identifier the list completes.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The byte where the word ending at `caret` starts.
pub fn word_start(text: &str, caret: usize) -> usize {
    let caret = caret.min(text.len());
    text[..caret]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(caret, |(i, _)| i)
}

/// Whether the character just typed before `caret` asks the server for a
/// list on its own: `.`, `::`, `->`, or a word character.
pub fn triggers(text: &str, caret: usize) -> bool {
    let before = &text[..caret.min(text.len())];
    let mut rev = before.chars().rev();
    match (rev.next(), rev.next()) {
        (Some('.'), _) => true,
        (Some(':'), Some(':')) => true,
        (Some('>'), Some('-')) => true,
        (Some(c), _) => is_word(c),
        _ => false,
    }
}

/// Indexes of the items that match `prefix`, best first: a match at the
/// start of the name, then a case-sensitive one, then the server's order.
/// Matching is a case-insensitive subsequence, as editors do.
pub fn rank(items: &[Item], prefix: &str, cap: usize) -> Vec<usize> {
    let p: Vec<char> = prefix.chars().flat_map(char::to_lowercase).collect();
    let mut hits: Vec<(u8, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let f = &item.filter;
            if p.is_empty() {
                return Some((2, i));
            }
            let lower: Vec<char> = f.chars().flat_map(char::to_lowercase).collect();
            if !subsequence(&p, &lower) {
                return None;
            }
            let score = if f.starts_with(prefix) {
                0
            } else if lower.starts_with(&p) {
                1
            } else {
                2
            };
            Some((score, i))
        })
        .collect();
    hits.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| items[a.1].sort.cmp(&items[b.1].sort))
            .then_with(|| items[a.1].label.len().cmp(&items[b.1].label.len()))
    });
    hits.truncate(cap);
    hits.into_iter().map(|(_, i)| i).collect()
}

fn subsequence(needle: &[char], hay: &[char]) -> bool {
    let mut it = hay.iter();
    needle.iter().all(|c| it.any(|h| h == c))
}

/// A one-letter mark for the item's kind, shown before its label.
pub fn kind_mark(kind: u8) -> &'static str {
    match kind {
        2..=4 => "ƒ",
        5 | 10 => "▪",
        6 | 21 => "x",
        7 | 8 | 22 | 25 => "T",
        9 => "{}",
        13 | 20 => "E",
        14 => "k",
        15 => "⋯",
        17 | 19 => "▤",
        _ => "·",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_reads_arrays_lists_and_text_edits() {
        let list = json!({ "isIncomplete": false, "items": [
            { "label": "push", "kind": 2, "detail": "fn(&mut self, T)", "sortText": "1" },
            { "label": "len", "insertText": "len()", "filterText": "len" },
            { "label": "iter", "textEdit": { "newText": "iter()", "range": {
                "start": { "line": 3, "character": 4 }, "end": { "line": 3, "character": 6 } } } },
            { "label": "new", "textEdit": { "newText": "new", "insert": {
                "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 2 } },
                "replace": { "start": { "line": 0, "character": 1 }, "end": { "line": 0, "character": 5 } } } },
            { "nolabel": true }
        ]});
        let items = parse(&list, 100);
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].kind, 2);
        assert_eq!(items[0].detail.as_deref(), Some("fn(&mut self, T)"));
        assert_eq!(items[1].insert, "len()");
        assert_eq!(items[2].insert, "iter()");
        assert_eq!(items[2].edit, Some(((3, 4), (3, 6))));
        assert_eq!(
            items[3].edit,
            Some(((0, 1), (0, 2))),
            "insert range, not replace"
        );
        assert_eq!(parse(&json!([{ "label": "a" }]), 100).len(), 1);
        assert!(parse(&Value::Null, 100).is_empty());
        assert_eq!(parse(&list, 2).len(), 2);
    }

    fn named(names: &[&str]) -> Vec<Item> {
        names
            .iter()
            .map(|n| Item {
                label: n.to_string(),
                detail: None,
                kind: 0,
                insert: n.to_string(),
                filter: n.to_string(),
                sort: n.to_string(),
                edit: None,
            })
            .collect()
    }

    #[test]
    fn rank_prefers_a_start_match_then_case_then_order() {
        let items = named(&["to_string", "String", "push_str", "string_view", "len"]);
        let ranked: Vec<&str> = rank(&items, "str", 10)
            .into_iter()
            .map(|i| items[i].label.as_str())
            .collect();
        assert_eq!(ranked, ["string_view", "String", "push_str", "to_string"]);
        assert!(rank(&items, "zz", 10).is_empty());
        assert_eq!(rank(&items, "", 10).len(), 5);
    }

    #[test]
    fn word_start_and_triggers() {
        assert_eq!(word_start("let foo_bar", 11), 4);
        assert_eq!(word_start("a.b", 2), 2);
        assert_eq!(word_start("ça", 3), 0);
        assert!(triggers("x.", 2));
        assert!(triggers("Vec::", 5));
        assert!(triggers("p->", 3));
        assert!(triggers("ab", 2));
        assert!(!triggers("a ", 2));
        assert!(!triggers("a:", 2));
        assert!(!triggers("", 0));
    }
}
