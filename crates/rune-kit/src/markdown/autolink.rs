//! Bare web and local-file links found in inline text.

use super::*;
use std::ops::Range;

/// Byte ranges of local-file URLs in plain text, for views that do not render Markdown.
pub fn file_uris(text: &str) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    scan_bare_urls(text, 0, text.len(), &mut found);
    found
        .into_iter()
        .filter(|(_, _, dest)| dest.starts_with("file:///"))
        .map(|(start, end, dest)| (start..end, dest))
        .collect()
}

/// Scans outside inline code and existing links for bare web and local-file URLs.
pub(super) fn autolink_inline(inl: &mut Inline, image_ranges: &[(usize, usize)]) {
    if !inl.text.contains("://") && !inl.text.contains("www.") {
        return;
    }
    let mut excluded: Vec<(usize, usize)> = inl
        .spans
        .iter()
        .filter(|(_, _, st)| matches!(st, Style::Code | Style::CodePad | Style::Link))
        .map(|&(a, b, _)| (a, b))
        .chain(image_ranges.iter().copied())
        .collect();
    excluded.sort_unstable_by_key(|&(a, _)| a);

    let mut found: Vec<(usize, usize, String)> = Vec::new();
    let mut cursor = 0;
    for (ex_a, ex_b) in excluded {
        if cursor < ex_a {
            scan_bare_urls(&inl.text, cursor, ex_a, &mut found);
        }
        cursor = cursor.max(ex_b);
    }
    if cursor < inl.text.len() {
        scan_bare_urls(&inl.text, cursor, inl.text.len(), &mut found);
    }
    if found.is_empty() {
        return;
    }
    let had_links = !inl.links.is_empty();
    for (start, end, dest) in found {
        inl.links.push((start, end, dest));
        inl.spans.push((start, end, Style::Link));
    }
    if had_links {
        inl.links.sort_by_key(|l| l.0);
        // Keep `Style::Link` spans in `inl.spans` ordered by start byte to match `inl.links`.
        let mut link_ranges: Vec<(usize, usize)> = inl.links.iter().map(|&(a, b, _)| (a, b)).collect();
        let mut k = 0;
        for sp in &mut inl.spans {
            if matches!(sp.2, Style::Link) {
                (sp.0, sp.1) = link_ranges[k];
                k += 1;
            }
        }
        let _ = &mut link_ranges;
    }
}

fn scan_bare_urls(text: &str, seg_start: usize, seg_end: usize, out: &mut Vec<(usize, usize, String)>) {
    let bytes = text.as_bytes();
    let mut i = seg_start;
    while i < seg_end {
        let rest = &text[i..seg_end];
        let (prefix_len, is_www, is_file) = if rest.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) {
            (8, false, false)
        } else if rest.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://")) {
            (7, false, false)
        } else if rest.starts_with("file:///") {
            (8, false, true)
        } else if rest.starts_with("www.") {
            (4, true, false)
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let valid_prev = i == 0
            || matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'*' | b'_' | b'~' | b'[')
            || (bytes[i - 1] == b'(' && (i < 2 || bytes[i - 2] != b']'));
        if !valid_prev {
            i += prefix_len;
            continue;
        }
        let raw_len =
            rest.find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>')).unwrap_or(rest.len());
        let mut end = i + raw_len;
        let mut dest = text[i..end].to_owned();
        if is_file {
            // Markdown collapses a soft line break to a space. A path wrapped
            // just after `/` is one link, without that space in its destination.
            while dest.ends_with('/') {
                let tail = &text[end..seg_end];
                let skip = tail.find(|c: char| !c.is_whitespace()).unwrap_or(tail.len());
                if skip == 0 {
                    break;
                }
                let next = &tail[skip..];
                let part_len = next
                    .find(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>'))
                    .unwrap_or(next.len());
                let part = &next[..part_len];
                if !part.chars().next().is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-'))
                    || !(part.contains('/') || part.contains('.'))
                {
                    break;
                }
                dest.push_str(part);
                end += skip + part_len;
            }
        }
        let before_trim = end;
        trim_gfm_autolink(text, i, prefix_len, &mut end);
        dest.truncate(dest.len() - (before_trim - end));
        if (is_file && !dest[prefix_len..].is_empty())
            || (!is_file && valid_autolink_domain(&dest[prefix_len..], is_www))
        {
            let dest = if is_www { format!("http://{dest}") } else { dest };
            out.push((i, end, dest));
            i = end;
        } else {
            i += prefix_len;
        }
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn file_uris_are_local_and_skip_surrounding_punctuation() {
        let source = "See (file:///tmp/a%20b.md), file://remote/share and `file:///tmp/code`.";
        let links = file_uris(source);
        assert_eq!(links.iter().map(|(range, _)| &source[range.clone()]).collect::<Vec<_>>(), ["file:///tmp/a%20b.md"]);
        assert!(links.iter().all(|(_, dest)| dest.starts_with("file:///")));
    }

    #[test]
    fn markdown_file_links_skip_inline_code_and_explicit_links() {
        let blocks = parse("file:///tmp/a.md `file:///tmp/b.md` [x](file:///tmp/c.md)");
        let Block::Para(inline) = &blocks[0] else { panic!("expected paragraph") };
        assert_eq!(inline.links.len(), 2);
        assert_eq!(inline.links[0].2, "file:///tmp/a.md");
        assert_eq!(inline.links[1].2, "file:///tmp/c.md");
    }

    #[test]
    fn a_wrapped_file_uri_keeps_its_destination() {
        let blocks = parse("See (file:///tmp/\n  docs/tasks.md).");
        let Block::Para(inline) = &blocks[0] else { panic!("expected paragraph") };
        assert_eq!(
            inline.links.first().map(|(_, _, url)| url.as_str()),
            Some("file:///tmp/docs/tasks.md"),
            "{inline:?}"
        );
    }
}

/// GFM 6.9 extended autolink path trailing-punctuation trimming.
fn trim_gfm_autolink(text: &str, start: usize, prefix_len: usize, end: &mut usize) {
    loop {
        let slice = &text[start..*end];
        if slice.len() <= prefix_len {
            break;
        }
        let Some(last) = slice.chars().next_back() else { break };
        if matches!(last, '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"') {
            *end -= last.len_utf8();
            continue;
        }
        if last == ')' {
            let body = &slice[prefix_len..];
            let opens = body.bytes().filter(|&b| b == b'(').count();
            let closes = body.bytes().filter(|&b| b == b')').count();
            if closes > opens {
                *end -= 1;
                continue;
            }
            break;
        }
        if last == ']' {
            let body = &slice[prefix_len..];
            let opens = body.bytes().filter(|&b| b == b'[').count();
            let closes = body.bytes().filter(|&b| b == b']').count();
            if closes > opens {
                *end -= 1;
                continue;
            }
            break;
        }
        if last == ';' {
            let before_semi = &slice[..slice.len() - 1];
            if let Some(amp) = before_semi.rfind('&') {
                let entity = &before_semi[amp + 1..];
                if !entity.is_empty() && entity.bytes().all(|b| b.is_ascii_alphanumeric()) && amp >= prefix_len {
                    *end = start + amp;
                    continue;
                }
            }
            *end -= 1;
            continue;
        }
        break;
    }
}

/// Validates the authority/domain portion of a bare URL after `https://`, `http://`, or `www.`.
fn valid_autolink_domain(after_prefix: &str, is_www: bool) -> bool {
    let host_end = after_prefix.find(['/', '?', '#']).unwrap_or(after_prefix.len());
    let mut host = &after_prefix[..host_end];
    if let Some((h, port)) = host.rsplit_once(':')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        host = h;
    }
    if host.is_empty()
        || !host.as_bytes()[0].is_ascii_alphanumeric()
        || host.ends_with('.')
        || host.ends_with('-')
        || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return false;
    }
    if is_www && !host.contains('.') {
        return false;
    }
    let segments: Vec<&str> = host.split('.').collect();
    if segments.iter().any(|s| s.is_empty()) {
        return false;
    }
    // GFM 6.9: the last two domain segments must not contain underscores.
    if segments.len() >= 2 && segments[segments.len() - 2..].iter().any(|s| s.contains('_')) {
        return false;
    }
    true
}
