//! Search across a checkout's files, and replace across them, with the same
//! matcher the find bars use ([`crate::text_search`]).
//!
//! A Git checkout searches its tracked files and the untracked ones Git does
//! not ignore; a plain folder searches what [`git_view::folder_file_list`]
//! lists. Binary files (a NUL in the first 8 KiB), symlinks and files over
//! [`FILE_SIZE_CAP`] are skipped. Each matching line becomes one result with
//! every match on it, and its preview is a window around the first match, so
//! a minified file's one long line costs one short preview and never crowds
//! out the other files' results.

use crate::error::BridgeError;
use crate::git_view::{self, GitViewSearch, GitViewSearchMatch, SEARCH_PREVIEW_CHARS};
use crate::text_search::{Matcher, SearchOptions};
use crate::worktrees;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// Result lines a search returns at most.
pub const LINE_CAP: usize = 2000;
/// Larger files are skipped.
pub const FILE_SIZE_CAP: u64 = 8 << 20;
/// Characters of context kept before the first match in a long line.
const LEAD_CHARS: usize = 40;
/// Files read per batch; each batch is split across threads.
const BATCH: usize = 256;

/// What to look for and where.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectQuery {
    pub query: String,
    #[serde(default)]
    pub options: SearchOptions,
    /// Comma-separated globs a path must match (all files when empty).
    #[serde(default)]
    pub include: String,
    /// Comma-separated globs that leave a path out.
    #[serde(default)]
    pub exclude: String,
}

impl From<&str> for ProjectQuery {
    /// A plain query with every toggle off and no path filters.
    fn from(query: &str) -> ProjectQuery {
        ProjectQuery {
            query: query.to_string(),
            ..ProjectQuery::default()
        }
    }
}

/// What a replace across files did.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct ReplaceOutcome {
    /// Files written, checkout-relative.
    pub files: Vec<String>,
    /// Matches replaced across them.
    pub replaced: usize,
    /// Files left alone (gone, binary, not UTF-8, too large).
    pub skipped: Vec<String>,
}

fn invalid(message: impl Into<String>) -> BridgeError {
    git_view::invalid(message)
}

fn matcher(query: &ProjectQuery) -> Result<Matcher, BridgeError> {
    if query.query.trim().is_empty() {
        return Err(invalid(
            "the search query must contain at least one character",
        ));
    }
    if query.query.contains('\0') {
        return Err(invalid("the search query cannot contain a NUL character"));
    }
    Matcher::new(&query.query, query.options)
        .map_err(invalid)?
        .ok_or_else(|| invalid("the search query must contain at least one character"))
}

/// Search `checkout` (a Git worktree, or a plain folder when `folder`).
pub fn search(
    checkout: &Path,
    folder: bool,
    query: &ProjectQuery,
) -> Result<GitViewSearch, BridgeError> {
    search_capped(checkout, folder, query, LINE_CAP)
}

/// [`search`] with an explicit cap on result lines.
pub fn search_capped(
    checkout: &Path,
    folder: bool,
    query: &ProjectQuery,
    cap: usize,
) -> Result<GitViewSearch, BridgeError> {
    let matcher = matcher(query)?;
    let filter = PathFilter::new(&query.include, &query.exclude).map_err(invalid)?;
    let (paths, listing_truncated) = list_files(checkout, folder)?;
    let paths: Vec<String> = paths.into_iter().filter(|p| filter.keeps(p)).collect();

    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(1, 8);
    let mut out = GitViewSearch {
        truncated: listing_truncated,
        ..GitViewSearch::default()
    };
    'batches: for batch in paths.chunks(BATCH) {
        let per = batch.len().div_ceil(workers);
        let results: Vec<Vec<FileHits>> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .chunks(per.max(1))
                .map(|chunk| {
                    let matcher = &matcher;
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .filter_map(|path| search_file(checkout, path, matcher))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });
        for hits in results.into_iter().flatten() {
            out.files += 1;
            for row in hits.rows {
                if out.matches.len() >= cap {
                    out.truncated = true;
                    break 'batches;
                }
                out.match_count += row.ranges.len().max(1);
                out.matches.push(row);
            }
        }
    }
    Ok(out)
}

/// Replace every match in `paths` (checkout-relative, as a search listed
/// them) and report what was written.
pub fn replace(
    checkout: &Path,
    query: &ProjectQuery,
    replacement: &str,
    paths: &[String],
) -> Result<ReplaceOutcome, BridgeError> {
    let matcher = matcher(query)?;
    let mut outcome = ReplaceOutcome::default();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Some(full) = inside(checkout, path) else {
            outcome.skipped.push(path.clone());
            continue;
        };
        let Some(text) = read_text(&full) else {
            outcome.skipped.push(path.clone());
            continue;
        };
        let Ok(text) = String::from_utf8(text) else {
            outcome.skipped.push(path.clone());
            continue;
        };
        let (new, n) = matcher.replace_all(&text, replacement);
        if n == 0 {
            continue;
        }
        std::fs::write(&full, new)
            .map_err(|error| invalid(format!("cannot write {path}: {error}")))?;
        outcome.files.push(path.clone());
        outcome.replaced += n;
    }
    Ok(outcome)
}

/// `checkout/path` when `path` is a plain relative path that stays inside.
fn inside(checkout: &Path, path: &str) -> Option<PathBuf> {
    let rel = Path::new(path);
    if path.is_empty()
        || rel.is_absolute()
        || !rel
            .components()
            .all(|c| matches!(c, Component::Normal(part) if part != ".git"))
    {
        return None;
    }
    Some(checkout.join(rel))
}

/// The bytes of a regular, non-binary file under the size cap.
fn read_text(full: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(full).ok()?;
    if !meta.is_file() || meta.len() > FILE_SIZE_CAP {
        return None;
    }
    let bytes = std::fs::read(full).ok()?;
    let head = &bytes[..bytes.len().min(8000)];
    if memchr::memchr(0, head).is_some() {
        return None;
    }
    Some(bytes)
}

fn list_files(checkout: &Path, folder: bool) -> Result<(Vec<String>, bool), BridgeError> {
    if folder {
        return git_view::folder_file_list(checkout);
    }
    let out = worktrees::git(
        checkout,
        &[
            "-c",
            "core.quotepath=off",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut paths: Vec<String> = out
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    paths.sort();
    paths.dedup();
    Ok((paths, false))
}

struct FileHits {
    rows: Vec<GitViewSearchMatch>,
}

fn search_file(checkout: &Path, path: &str, matcher: &Matcher) -> Option<FileHits> {
    let full = inside(checkout, path)?;
    let bytes = read_text(&full)?;
    let text = String::from_utf8_lossy(&bytes);
    let ranges = matcher.find_all(&text);
    if ranges.is_empty() {
        return None;
    }
    Some(FileHits {
        rows: rows(path, &text, &ranges),
    })
}

/// One result per line that holds a match.
fn rows(path: &str, text: &str, ranges: &[Range<usize>]) -> Vec<GitViewSearchMatch> {
    let bytes = text.as_bytes();
    let mut out: Vec<GitViewSearchMatch> = Vec::new();
    let mut line_no = 1u64;
    let mut counted_to = 0usize;
    let mut i = 0;
    while i < ranges.len() {
        let start = ranges[i].start;
        line_no += memchr::memchr_iter(b'\n', &bytes[counted_to..start]).count() as u64;
        counted_to = start;
        let line_start = memchr::memrchr(b'\n', &bytes[..start]).map_or(0, |p| p + 1);
        let line_end = memchr::memchr(b'\n', &bytes[start..]).map_or(bytes.len(), |p| start + p);
        let mut on_line = Vec::new();
        while i < ranges.len() && ranges[i].start < line_end.max(start + 1) {
            let r = &ranges[i];
            // A regex match across lines is shown up to the line end.
            on_line.push(r.start - line_start..r.end.min(line_end) - line_start);
            i += 1;
        }
        let mut line = &text[line_start..line_end];
        if let Some(stripped) = line.strip_suffix('\r') {
            line = stripped;
        }
        let (preview, shown) = preview(line, &on_line);
        let first = &on_line[0];
        out.push(GitViewSearchMatch {
            path: path.to_string(),
            line: line_no,
            text: preview,
            column: first.start as u32,
            len: (first.end - first.start) as u32,
            ranges: shown,
        });
    }
    out
}

/// A window of `line` around its first match: at most
/// [`SEARCH_PREVIEW_CHARS`] characters with `…` where it was cut, leading
/// indentation dropped, and the match ranges moved into it.
pub(crate) fn preview(line: &str, ranges: &[Range<usize>]) -> (String, Vec<(u32, u32)>) {
    let first = ranges.first().map_or(0, |r| r.start.min(line.len()));
    let total = line.chars().count();
    let (from, to) = if total > SEARCH_PREVIEW_CHARS {
        // Up to LEAD_CHARS characters before the match.
        let from = line[..first]
            .char_indices()
            .rev()
            .take(LEAD_CHARS)
            .last()
            .map_or(first, |(at, _)| at);
        let room = SEARCH_PREVIEW_CHARS - usize::from(from > 0) - 1;
        let to = line[from..]
            .char_indices()
            .nth(room)
            .map_or(line.len(), |(at, _)| from + at);
        (from, to)
    } else {
        let indent = line.len() - line.trim_start().len();
        (indent.min(first), line.len())
    };
    let mut text = String::new();
    let lead = if from > 0 && total > SEARCH_PREVIEW_CHARS {
        text.push('…');
        '…'.len_utf8()
    } else {
        0
    };
    text.push_str(&line[from..to]);
    if to < line.len() {
        text.push('…');
    }
    let shown = ranges
        .iter()
        .filter(|r| r.end > from && r.start < to)
        .map(|r| {
            let a = r.start.max(from) - from + lead;
            let b = r.end.min(to) - from + lead;
            (a as u32, b as u32)
        })
        .collect();
    (text, shown)
}

/// The include and exclude globs of a search.
pub struct PathFilter {
    include: Option<Regex>,
    exclude: Option<Regex>,
}

impl PathFilter {
    /// Comma-separated globs. A glob without `/` matches a name anywhere in
    /// the path (`*.rs`, `dist`); one with `/` matches from the root, as a
    /// file or a folder (`src/**/*.rs`, `crates/vt`).
    pub fn new(include: &str, exclude: &str) -> Result<PathFilter, String> {
        Ok(PathFilter {
            include: globs_regex(include)?,
            exclude: globs_regex(exclude)?,
        })
    }

    pub fn keeps(&self, path: &str) -> bool {
        self.include.as_ref().is_none_or(|r| r.is_match(path))
            && !self.exclude.as_ref().is_some_and(|r| r.is_match(path))
    }
}

fn globs_regex(list: &str) -> Result<Option<Regex>, String> {
    let parts: Vec<String> = split_globs(list)
        .into_iter()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty())
        .map(|g| {
            let g = g.trim_start_matches("./").trim_start_matches('/');
            let g = g.trim_end_matches('/');
            let body = glob_body(g);
            if g.contains('/') {
                format!("^{body}(?:/.*)?$")
            } else {
                format!("(?:^|/){body}(?:/.*)?$")
            }
        })
        .collect();
    if parts.is_empty() {
        return Ok(None);
    }
    RegexBuilder::new(&parts.join("|"))
        .case_insensitive(true)
        .build()
        .map(Some)
        .map_err(|_| format!("Invalid file pattern: {list}"))
}

/// Commas split globs, except inside `{…}`.
fn split_globs(list: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, c) in list.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            ',' if depth <= 0 => {
                out.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&list[start..]);
    out
}

fn glob_body(glob: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;
    let mut brace = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' if chars.get(i + 1) == Some(&'*') => {
                if chars.get(i + 2) == Some(&'/') {
                    out.push_str("(?:.*/)?");
                    i += 3;
                } else {
                    out.push_str(".*");
                    i += 2;
                }
                continue;
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            '{' => {
                brace += 1;
                out.push_str("(?:");
            }
            '}' if brace > 0 => {
                brace -= 1;
                out.push(')');
            }
            ',' if brace > 0 => out.push('|'),
            '[' => {
                if let Some(close) = chars[i + 1..].iter().position(|&c| c == ']') {
                    let inner: String = chars[i + 1..i + 1 + close].iter().collect();
                    let inner = inner
                        .strip_prefix('!')
                        .map_or(inner.clone(), |rest| format!("^{rest}"));
                    out.push('[');
                    out.push_str(&inner.replace('\\', "\\\\"));
                    out.push(']');
                    i += close + 2;
                    continue;
                }
                out.push_str("\\[");
            }
            _ => out.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    for _ in 0..brace {
        out.push(')');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo(label: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new(label);
        let root = dir.path().canonicalize().unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        (dir, root)
    }

    fn q(query: &str) -> ProjectQuery {
        ProjectQuery {
            query: query.into(),
            ..ProjectQuery::default()
        }
    }

    #[test]
    fn a_long_minified_line_does_not_hide_other_files() {
        let (_t, root) = repo("ps-long");
        fs::write(
            root.join("a.min.js"),
            format!("var needle=1;{}\n", "x=1;".repeat(80_000)),
        )
        .unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        let body: Vec<String> = (0..50).map(|i| format!("let needle_{i} = {i};")).collect();
        fs::write(root.join("src/main.rs"), body.join("\n")).unwrap();
        let found = search(&root, false, &q("needle")).unwrap();
        assert!(!found.truncated);
        assert_eq!(found.matches.len(), 51);
        assert_eq!(found.files, 2);
        let long = &found.matches[0];
        assert_eq!(long.path, "a.min.js");
        assert!(long.text.chars().count() <= SEARCH_PREVIEW_CHARS);
        let (a, b) = long.ranges[0];
        assert_eq!(&long.text[a as usize..b as usize], "needle");
    }

    #[test]
    fn plain_folders_are_searched_too() {
        let dir = TempDir::new("ps-folder");
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("notes.txt"), "hello world\n").unwrap();
        let found = search(&root, true, &q("world")).unwrap();
        assert_eq!(found.matches.len(), 1);
        assert_eq!(found.matches[0].column, 6);
    }

    #[test]
    fn ignored_and_binary_files_are_skipped() {
        let (_t, root) = repo("ps-scope");
        fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(root.join("ignored.txt"), "needle\n").unwrap();
        fs::write(root.join("bin.dat"), b"needle\0").unwrap();
        fs::write(root.join("kept.txt"), "needle\n").unwrap();
        let found = search(&root, false, &q("needle")).unwrap();
        let paths: Vec<_> = found.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, ["kept.txt"]);
    }

    #[test]
    fn one_row_per_line_with_every_match_on_it() {
        let (_t, root) = repo("ps-rows");
        fs::write(root.join("a.txt"), "    foo bar foo\nnone\nFOO\n").unwrap();
        let found = search(&root, false, &q("foo")).unwrap();
        assert_eq!(found.matches.len(), 2);
        assert_eq!(found.match_count, 3);
        let first = &found.matches[0];
        assert_eq!((first.line, first.column, first.len), (1, 4, 3));
        assert_eq!(first.text, "foo bar foo", "indentation is dropped");
        assert_eq!(first.ranges, vec![(0, 3), (8, 11)]);
        assert_eq!(found.matches[1].line, 3);
    }

    #[test]
    fn options_and_path_filters_apply() {
        let (_t, root) = repo("ps-opts");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::write(root.join("src/a.rs"), "row rows Row\n").unwrap();
        fs::write(root.join("dist/a.js"), "row\n").unwrap();
        let mut query = q("row");
        query.options.whole_word = true;
        query.options.case_sensitive = true;
        query.exclude = "dist".into();
        let found = search(&root, false, &query).unwrap();
        assert_eq!(found.matches.len(), 1);
        assert_eq!(found.matches[0].ranges, vec![(0, 3)]);
        query.exclude.clear();
        query.include = "*.js".into();
        let found = search(&root, false, &query).unwrap();
        assert_eq!(found.matches[0].path, "dist/a.js");
        query.options.regex = true;
        query.query = "(".into();
        assert!(search(&root, false, &query).is_err());
    }

    #[test]
    fn globs() {
        let f = PathFilter::new("src/**/*.rs, *.{md,txt}", "target,*.min.js").unwrap();
        assert!(f.keeps("src/a/b.rs"));
        assert!(f.keeps("src/b.rs"));
        assert!(f.keeps("docs/README.md"));
        assert!(!f.keeps("lib/b.rs"));
        assert!(!f.keeps("target/x.md"));
        let f = PathFilter::new("", "*.min.js").unwrap();
        assert!(!f.keeps("web/app.min.js"));
        assert!(f.keeps("web/app.js"));
        let f = PathFilter::new("crates/vt", "").unwrap();
        assert!(f.keeps("crates/vt/build.rs"));
        assert!(!f.keeps("crates/vtx/build.rs"));
    }

    #[test]
    fn replace_writes_only_matching_files() {
        let (_t, root) = repo("ps-replace");
        fs::write(root.join("a.txt"), "user_id\npost_id\n").unwrap();
        fs::write(root.join("b.txt"), "nothing\n").unwrap();
        let mut query = q(r"(\w+)_id");
        query.options.regex = true;
        let out = replace(
            &root,
            &query,
            "${1}Id",
            &["a.txt".into(), "b.txt".into(), "../x".into()],
        )
        .unwrap();
        assert_eq!(out.files, ["a.txt"]);
        assert_eq!(out.replaced, 2);
        assert_eq!(out.skipped, ["../x"]);
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "userId\npostId\n"
        );
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "nothing\n");
    }

    #[test]
    fn vietnamese_search_ignores_case_and_follows_accents() {
        let dir = TempDir::new("ps-vi");
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("vi.txt"), "Tiếng Việt\nTIẾNG VIỆT\nTieng Viet\n").unwrap();
        assert_eq!(search(&root, true, &q("việt")).unwrap().matches.len(), 2);
        assert_eq!(search(&root, true, &q("viet")).unwrap().matches.len(), 3);
    }

    #[test]
    fn caps_lines() {
        let (_t, root) = repo("ps-cap");
        let lines = vec!["needle"; 30].join("\n");
        fs::write(root.join("many.txt"), lines).unwrap();
        let found = search_capped(&root, false, &q("needle"), 10).unwrap();
        assert_eq!(found.matches.len(), 10);
        assert!(found.truncated);
    }
}
