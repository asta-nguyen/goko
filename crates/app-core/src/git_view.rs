//! Git inspection and bounded file editing for the workspace Editor. Public
//! functions receive a checkout that `projects::git_checkout` already
//! validated: registered project, root-or-listed-worktree path, real non-bare
//! Git worktree root. Git calls use separate argv; file saves only replace a
//! validated working-tree file and never mutate the index, refs, or stash.
//! The one thing a read writes is Git's own commit-graph cache, for a
//! repository whose history is slow to page without it (see `history`).

use crate::error::{BridgeError, Code};
use crate::worktrees;
use protocol::message::ErrorCode;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Diffs, text reads, and file saves are capped at 1 MiB.
const CAP: usize = 1024 * 1024;
/// `git blame --porcelain` repeats the file's whole text plus a metadata
/// block per commit, so its output is several times the file's size.
const BLAME_CAP: usize = 8 * 1024 * 1024;
const SEARCH_OUTPUT_CAP: usize = 256 * 1024;
const SEARCH_MATCH_CAP: usize = 500;
pub(crate) const SEARCH_PREVIEW_CHARS: usize = 300;
static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);
/// Commits per History page.
const HISTORY_PAGE: u64 = 100;
/// Deepest file-history row the prefix paging reads. `--follow` ignores
/// `--skip`, so a page re-reads the prefix and slices it; past this depth the
/// list stops instead of walking an ever-growing prefix.
// shortcut: file history stops at 1000 commits, raise when a real file needs more.
const FILE_HISTORY_MAX: u64 = 1000;
/// A History page slower than this makes Goko look for a commit-graph and
/// write one when the repository has none.
const SLOW_HISTORY_PAGE: Duration = Duration::from_millis(300);
/// Repositories whose commit-graph is being written, or could not be: one
/// attempt per repository per run.
static COMMIT_GRAPH_TRIED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct StatusEntry {
    /// Checkout-relative path. For a rename this is the destination.
    pub path: String,
    /// Rename or copy source path, when Git reported one.
    pub orig_path: Option<String>,
    /// `modified`, `added`, `deleted`, `renamed`, `copied`, `typechange`,
    /// `untracked`, or a conflict kind: `both-modified`, `both-added`,
    /// `deleted-by-us`, `deleted-by-them`, `both-deleted`, `added-by-us`,
    /// `added-by-them`.
    pub status: &'static str,
    /// Lines added, from `git diff --numstat`; `None` for untracked and
    /// conflicted rows, for binary files, and in the plain `status` read.
    pub added: Option<u64>,
    /// Lines removed, from `git diff --numstat`; `None` for untracked and
    /// conflicted rows, for binary files, and in the plain `status` read.
    pub removed: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewChanges {
    /// Symbolic branch name; `None` on a detached HEAD.
    pub branch: Option<String>,
    /// Abbreviated HEAD oid; empty on an unborn branch.
    pub head: String,
    pub conflicts: Vec<StatusEntry>,
    pub staged: Vec<StatusEntry>,
    pub unstaged: Vec<StatusEntry>,
    pub untracked: Vec<StatusEntry>,
    /// Commits on HEAD not yet on its upstream; `None` without an upstream
    /// or before the first commit.
    pub ahead: Option<u32>,
    /// In-progress Git operation: `merge`, `rebase`, `cherry-pick`,
    /// `revert`, or `None`.
    pub operation: Option<&'static str>,
    /// `MERGE_MSG` without comment lines; `Some` only while `operation`
    /// is `merge`.
    pub merge_message: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewDiff {
    /// Human-readable diff layer label (e.g. `HEAD → index`, `stash@{2}`).
    pub label: String,
    pub patch: String,
    /// `true` when the unified diff exceeded 1 MiB and was cut.
    pub truncated: bool,
    /// Changed files for commit and stash layers; empty for per-file layers.
    pub files: Vec<StatusEntry>,
    /// Commit identity and message body; `Some` only for `layer = commit`.
    pub detail: Option<GitViewCommitDetail>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewCommitDetail {
    /// Author email address.
    pub author_email: String,
    /// Committer display name; shown only when it differs from the author.
    pub committer: String,
    /// Committer email address.
    pub committer_email: String,
    /// Message body (`%b`), without the subject line.
    pub body: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewCommit {
    /// Full commit oid (immutable identity).
    pub id: String,
    pub parents: Vec<String>,
    /// Local branches, `remotes/`-style remote-tracking refs, and `tag:` names.
    pub refs: Vec<String>,
    /// `true` when this commit is the checkout's HEAD.
    pub head: bool,
    pub author: String,
    /// Commit time, epoch milliseconds.
    pub time: u64,
    pub subject: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewHistory {
    pub commits: Vec<GitViewCommit>,
    /// Skip offset for the next page; `None` at the end.
    pub next_skip: Option<u64>,
    /// `true` when HEAD is unborn: the repository has no commit at all.
    pub empty_repo: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewBranch {
    /// Full ref (`refs/heads/…` or `refs/remotes/…`) — the value `history`
    /// accepts as its branch filter.
    pub ref_name: String,
    /// Short display name (`main`, `origin/main`).
    pub name: String,
    /// `true` for remote-tracking refs under `refs/remotes/`.
    pub remote: bool,
    /// `true` for the branch this checkout has checked out.
    pub current: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewTreeEntry {
    /// Checkout-relative path.
    pub path: String,
    /// Last path component, used as the display name.
    pub name: String,
    /// `dir` or `file`.
    pub kind: &'static str,
    /// Matched by a Git ignore rule; shown dimmed rather than hidden.
    pub ignored: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewTree {
    /// One directory level: subdirectories first, then files.
    pub entries: Vec<GitViewTreeEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewFile {
    pub path: String,
    /// `text`, `binary`, `nonutf8`, `missing`, or `unreadable`.
    pub kind: &'static str,
    /// Present only for text files; read responses may be truncated.
    pub text: Option<String>,
    /// `true` when the file exceeded 1 MiB and the preview was cut.
    pub truncated: bool,
    /// File size in bytes.
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewSearchMatch {
    pub path: String,
    pub line: u64,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewSearch {
    pub matches: Vec<GitViewSearchMatch>,
    pub truncated: bool,
}

/// One source line's blame: who last touched it, when, and in which commit.
///
/// Lines are indexed by their 1-based line number in the blamed file, so
/// `lines[i]` describes line `i + 1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewBlameLine {
    /// 1-based line number in the blamed file.
    pub line: u64,
    /// Author name of the commit that last touched the line.
    pub author: String,
    /// Commit time, epoch milliseconds.
    pub time: u64,
    /// Full commit oid the line was last touched in.
    pub commit: String,
    /// `true` for lines the working tree changed but never committed — Git
    /// attributes them to the uncommitted state, not to an author.
    pub uncommitted: bool,
}

/// Per-line blame for one file in the checkout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewBlame {
    /// Checkout-relative path.
    pub path: String,
    /// One entry per blamed line, in file order.
    pub lines: Vec<GitViewBlameLine>,
}

/// One changed span of a file's working tree against `HEAD`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewLineChange {
    /// 1-based first line of the span in the working-tree file. For a
    /// `deleted` span, the line the removed text used to sit above.
    pub start: u64,
    /// Lines in the span; `0` for a `deleted` span.
    pub count: u64,
    /// `added`, `modified`, or `deleted`.
    pub kind: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewStash {
    /// `stash@{N}` position.
    pub index: usize,
    /// Full stash commit oid — immutable identity for detail requests.
    pub id: String,
    /// Stash message (`WIP on …`/`On …:` suffix when Git recorded one).
    pub message: String,
    /// Branch hint parsed from the message, when present.
    pub branch: Option<String>,
    /// Stash commit time, epoch milliseconds.
    pub time: u64,
}

/// The checkout must itself be a non-bare Git worktree root. A plain
/// directory, a repository subdirectory, or a bare repo rejects before any
/// inspection runs.
pub fn repo_checkout(checkout: &Path) -> Result<(), BridgeError> {
    let top = worktrees::run(checkout, &["rev-parse", "--show-toplevel"], None)?;
    if !top.status.success() {
        return Err(invalid("the checkout is not a Git worktree"));
    }
    let canonical_top = std::fs::canonicalize(trim_str(&top.stdout))
        .map_err(|_| invalid("the checkout is not a Git worktree"))?;
    if canonical_top != checkout {
        return Err(invalid("the checkout is not the root of its Git worktree"));
    }
    let bare = worktrees::run(checkout, &["rev-parse", "--is-bare-repository"], None)?;
    if !bare.status.success() || trim_str(&bare.stdout) != "false" {
        return Err(invalid("the checkout is not a Git worktree"));
    }
    Ok(())
}

/// The one `git status` argument list: `--no-optional-locks` keeps a status
/// read from taking `index.lock`, which a `git add` or `git commit` by the
/// user or an agent in the same checkout may need.
pub(crate) const STATUS_ARGS: [&str; 5] = [
    "--no-optional-locks",
    "status",
    "--porcelain=v1",
    "-z",
    "--untracked-files=all",
];

/// `git status` grouped into conflicts / staged / unstaged / untracked,
/// without the branch, head, ahead, and operation lookups `changes` adds.
pub(crate) fn status(checkout: &Path) -> Result<GitViewChanges, BridgeError> {
    let out = worktrees::git(checkout, &STATUS_ARGS)?;
    Ok(parse_status(&out))
}

/// `git status` plus the branch, head, ahead, and operation-state lookups.
pub fn changes(checkout: &Path) -> Result<GitViewChanges, BridgeError> {
    let mut view = status(checkout)?;
    fill_counts(checkout, &mut view);
    let branch = worktrees::run(
        checkout,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        None,
    )?;
    if branch.status.success() {
        view.branch = Some(trim_str(&branch.stdout).to_owned());
    }
    let head = worktrees::run(checkout, &["rev-parse", "--short=8", "HEAD"], None)?;
    if head.status.success() {
        view.head = trim_str(&head.stdout).to_owned();
    }
    let ahead = worktrees::run(checkout, &["rev-list", "--count", "@{u}..HEAD"], None)?;
    if ahead.status.success() {
        view.ahead = trim_str(&ahead.stdout).parse::<u32>().ok();
    }
    let state = git_state(checkout)?;
    view.operation = state.operation;
    if state.operation == Some("merge") {
        view.merge_message = std::fs::read_to_string(&state.merge_msg)
            .ok()
            .and_then(|raw| clean_merge_message(&raw));
    }
    Ok(view)
}

/// `+N −N` for the staged and unstaged rows, from `git diff --numstat`.
/// Decoration only: a failed read leaves the counts `None` and the list
/// still loads. Like `STATUS_ARGS`, `--no-optional-locks` keeps the poll
/// from taking `index.lock` while the user or an agent runs `git add`.
fn fill_counts(checkout: &Path, view: &mut GitViewChanges) {
    let layers: [(&[&str], &mut Vec<StatusEntry>); 2] = [
        (
            &["--no-optional-locks", "diff", "--cached", "--numstat", "-z"],
            &mut view.staged,
        ),
        (
            &["--no-optional-locks", "diff", "--numstat", "-z"],
            &mut view.unstaged,
        ),
    ];
    for (args, entries) in layers {
        let Ok(out) = worktrees::git(checkout, args) else {
            continue;
        };
        let counts = parse_numstat(&out);
        for entry in entries {
            if let Some(&(added, removed)) = counts.get(entry.path.as_str()) {
                entry.added = added;
                entry.removed = removed;
            }
        }
    }
}

/// The checkout's in-progress operation and the path of its `MERGE_MSG`,
/// probed with a single `rev-parse --git-path` run so a linked worktree
/// resolves against its own administrative directory.
struct GitState {
    operation: Option<&'static str>,
    merge_msg: PathBuf,
}

fn git_state(checkout: &Path) -> Result<GitState, BridgeError> {
    let out = worktrees::git(
        checkout,
        &[
            "rev-parse",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "rebase-apply",
            "--git-path",
            "CHERRY_PICK_HEAD",
            "--git-path",
            "REVERT_HEAD",
            "--git-path",
            "MERGE_MSG",
        ],
    )?;
    // One path per `--git-path`, in argv order: relative to the checkout in
    // a plain worktree, absolute in a linked one (joining an absolute path
    // yields it back). An empty line maps to a path that never exists.
    let mut lines = out.split(|b| *b == b'\n');
    let git_path = |line: Option<&[u8]>| match line {
        Some(line) if !line.is_empty() => checkout.join(lossy(line)),
        _ => PathBuf::new(),
    };
    let merge_head = git_path(lines.next());
    let rebase_merge = git_path(lines.next());
    let rebase_apply = git_path(lines.next());
    let cherry_pick_head = git_path(lines.next());
    let revert_head = git_path(lines.next());
    let merge_msg = git_path(lines.next());
    // A rebase keeps its own directory even after saving MERGE_HEAD or
    // replaying a pick, so it wins when several state paths exist.
    let operation = if rebase_merge.exists() || rebase_apply.exists() {
        Some("rebase")
    } else if merge_head.exists() {
        Some("merge")
    } else if cherry_pick_head.exists() {
        Some("cherry-pick")
    } else if revert_head.exists() {
        Some("revert")
    } else {
        None
    };
    Ok(GitState {
        operation,
        merge_msg,
    })
}

/// The in-progress `merge`/`rebase`/`cherry-pick`/`revert`, for callers
/// that need no `MERGE_MSG`.
pub(crate) fn operation_of(checkout: &Path) -> Result<Option<&'static str>, BridgeError> {
    Ok(git_state(checkout)?.operation)
}

/// `MERGE_MSG` without the `#` comment block Git appends or trailing blank
/// lines; `None` when nothing is left.
fn clean_merge_message(raw: &str) -> Option<String> {
    let text = raw
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    match text.trim_end() {
        "" => None,
        text => Some(text.to_owned()),
    }
}

/// Unified diff for one layer: `staged`, `unstaged`, `untracked`, `conflict`
/// (file layers), or `commit` (whole-commit patch with a changed-file list).
pub fn commit_range_diff(
    checkout: &Path,
    base: &str,
    candidate: &str,
) -> Result<GitViewDiff, BridgeError> {
    let base = object_id(base)?;
    let candidate = object_id(candidate)?;
    let (patch, truncated) = worktrees::git_bounded(
        checkout,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            base,
            candidate,
            "--",
        ],
        128 * 1024,
    )?;
    Ok(GitViewDiff {
        label: format!("{base}..{candidate}"),
        patch: String::from_utf8_lossy(&patch).into_owned(),
        truncated,
        files: Vec::new(),
        detail: None,
    })
}

pub fn diff(
    checkout: &Path,
    layer: &str,
    path: Option<&str>,
    commit: Option<&str>,
) -> Result<GitViewDiff, BridgeError> {
    match layer {
        "staged" | "unstaged" | "conflict" => {
            let rel = required_path(path)?;
            let rel = rel_str(&rel)?;
            let label = match layer {
                "staged" => "HEAD → index",
                "conflict" => "conflict",
                _ => "index → working tree",
            };
            let base: &[&str] = if layer == "staged" {
                &["diff", "--cached", "--"]
            } else {
                &["diff", "--"]
            };
            let (patch, truncated) =
                worktrees::git_bounded(checkout, [base, &[rel]].concat().as_slice(), CAP)?;
            Ok(GitViewDiff {
                label: label.to_owned(),
                patch: String::from_utf8_lossy(&patch).into_owned(),
                truncated,
                files: Vec::new(),
                detail: None,
            })
        }
        "untracked" => {
            let rel = required_path(path)?;
            // `--no-index` reads filesystem paths directly, so resolve the
            // target first and reject symlink escapes before Git touches it.
            let target = std::fs::canonicalize(checkout.join(&rel))
                .map_err(|_| invalid("the untracked file is not accessible"))?;
            if !target.starts_with(checkout) {
                return Err(invalid("the path resolves outside the checkout"));
            }
            let out = worktrees::run_bounded(
                checkout,
                &["diff", "--no-index", "--", "/dev/null", rel_str(&rel)?],
                CAP,
            )?;
            // Exit 1 means "differences found"; stdout-empty with stderr is an
            // error such as an unreadable file.
            if !out.truncated {
                match out.status.code() {
                    Some(0) | Some(1) if !out.stdout.is_empty() || out.stderr.is_empty() => {}
                    _ => return Err(worktrees::git_error(&out.stderr)),
                }
            }
            let patch = String::from_utf8_lossy(&out.stdout).into_owned();
            Ok(GitViewDiff {
                label: "new untracked file".to_owned(),
                patch,
                truncated: out.truncated,
                files: Vec::new(),
                detail: None,
            })
        }
        "commit" => {
            let oid = object_id(commit.ok_or_else(|| invalid("a commit id is required"))?)?;
            let path = path.map(validate_history_path).transpose()?;
            commit_diff(checkout, oid, path)
        }
        _ => Err(invalid("unsupported diff layer")),
    }
}

/// `args` with `--literal-pathspecs` and a trailing `-- <path>` when `path`
/// scopes the read, so a scoped commit diff never carries another file's patch.
fn scoped_args<'a>(args: &[&'a str], path: Option<&'a str>) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(args.len() + 3);
    if path.is_some() {
        out.push("--literal-pathspecs");
    }
    out.extend_from_slice(args);
    if let Some(path) = path {
        out.push("--");
        out.push(path);
    }
    out
}

fn commit_diff(checkout: &Path, oid: &str, path: Option<&str>) -> Result<GitViewDiff, BridgeError> {
    let exists = worktrees::run(
        checkout,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{oid}^{{commit}}"),
        ],
        None,
    )?;
    if !exists.status.success() {
        return Err(not_found(format!("no commit '{oid}' exists")));
    }
    let parent = format!("{oid}^");
    let has_parent = worktrees::run(
        checkout,
        &["rev-parse", "--verify", "--quiet", &parent],
        None,
    )?
    .status
    .success();
    let (names, numstat, patch, mut truncated) = if has_parent {
        let names = worktrees::git(
            checkout,
            &scoped_args(&["diff", "--name-status", "-z", &parent, oid], path),
        )?;
        let numstat = worktrees::git(
            checkout,
            &scoped_args(&["diff", "--numstat", "-z", &parent, oid], path),
        )?;
        let (patch, truncated) =
            worktrees::git_bounded(checkout, &scoped_args(&["diff", &parent, oid], path), CAP)?;
        (names, numstat, patch, truncated)
    } else {
        let names = worktrees::git(
            checkout,
            &scoped_args(
                &[
                    "diff-tree",
                    "--root",
                    "-r",
                    "-z",
                    "--name-status",
                    "--no-commit-id",
                    oid,
                ],
                path,
            ),
        )?;
        let numstat = worktrees::git(
            checkout,
            &scoped_args(
                &[
                    "diff-tree",
                    "--root",
                    "-r",
                    "--numstat",
                    "-z",
                    "--no-commit-id",
                    oid,
                ],
                path,
            ),
        )?;
        let (patch, truncated) = worktrees::git_bounded(
            checkout,
            &scoped_args(
                &["diff-tree", "--root", "-r", "-p", "--no-commit-id", oid],
                path,
            ),
            CAP,
        )?;
        (names, numstat, patch, truncated)
    };
    let (patch, combined_truncated) = bounded(patch);
    truncated |= combined_truncated;
    let mut files = parse_name_status(&names);
    let counts = parse_numstat(&numstat);
    for file in &mut files {
        if let Some(&(added, removed)) = counts.get(file.path.as_str()) {
            file.added = added;
            file.removed = removed;
        }
    }
    Ok(GitViewDiff {
        label: format!("commit {}", &oid[..8]),
        patch,
        truncated,
        files,
        detail: Some(commit_detail(checkout, oid)?),
    })
}

/// Author email, committer identity, and message body for one commit.
fn commit_detail(checkout: &Path, oid: &str) -> Result<GitViewCommitDetail, BridgeError> {
    let out = worktrees::git(
        checkout,
        &["log", "-1", "--format=%ae%x00%cn%x00%ce%x00%b", oid],
    )?;
    let mut fields = out.splitn(4, |b| *b == 0);
    let field = |bytes: Option<&[u8]>| bytes.map(lossy).unwrap_or_default();
    let author_email = field(fields.next());
    let committer = field(fields.next());
    let committer_email = field(fields.next());
    let body = fields
        .next()
        .map(|body| lossy(body).trim_end_matches(['\r', '\n']).to_owned())
        .unwrap_or_default();
    Ok(GitViewCommitDetail {
        author_email,
        committer,
        committer_email,
        body,
    })
}

/// One page of commits. `branch: None` walks local branches, remote-tracking
/// refs, and tags — never stash or other internal refs. `Some` must be a full
/// `refs/heads/` or `refs/remotes/` ref that resolves to a commit, and walks
/// only the commits reachable from it.
///
/// `path` scopes the page to one checkout-relative file and follows renames.
/// It walks one tip — `branch`, or HEAD when `None` — because `--follow`
/// cannot follow different renames across diverging refs. `--follow` also
/// ignores `--skip`, so a file page re-reads the prefix and slices it.
///
/// `--topo-order` makes Git walk every commit before it prints the first one
/// unless the repository has a commit-graph, and it walks again for every
/// page. A fresh clone has none, so a slow page starts writing one in the
/// background (`git commit-graph write --reachable`, the file `git gc` also
/// writes); later pages then cost about a tenth.
pub fn history(
    checkout: &Path,
    skip: u64,
    branch: Option<&str>,
    path: Option<&str>,
) -> Result<GitViewHistory, BridgeError> {
    history_window(checkout, skip, HISTORY_PAGE, branch, path)
}

/// [`history`] with the page size chosen by the caller: a refresh re-reads
/// every row the list already shows (`count` = rows loaded) so reloading
/// page one never drops the pages loaded after it.
/// `count` is clamped to at least one page.
pub fn history_window(
    checkout: &Path,
    skip: u64,
    count: u64,
    branch: Option<&str>,
    path: Option<&str>,
) -> Result<GitViewHistory, BridgeError> {
    let count = count.max(HISTORY_PAGE);
    let path = path.map(validate_history_path).transpose()?;
    let head_oid = head_oid(checkout)?;
    if path.is_some() && head_oid.is_empty() {
        return Ok(GitViewHistory {
            commits: Vec::new(),
            next_skip: None,
            empty_repo: true,
        });
    }
    let started = Instant::now();
    let out = match path {
        Some(path) => {
            if skip >= FILE_HISTORY_MAX {
                return Ok(GitViewHistory {
                    commits: Vec::new(),
                    next_skip: None,
                    empty_repo: false,
                });
            }
            let max_arg = format!("--max-count={}", skip.saturating_add(count + 1));
            // `--literal-pathspecs` makes the path a literal, not a glob or
            // magic pathspec. `--follow` is only valid with one path.
            let mut args = vec![
                "--literal-pathspecs",
                "log",
                "--format=%H%x00%P%x00%an%x00%at%x00%D%x00%s",
                "--topo-order",
                "--follow",
                max_arg.as_str(),
            ];
            if let Some(branch) = branch {
                verify_branch_ref(checkout, branch)?;
                args.push("--end-of-options");
                args.push(branch);
            }
            args.push("--");
            args.push(path);
            worktrees::git(checkout, &args)?
        }
        None => {
            let skip_arg = format!("--skip={skip}");
            let max_arg = format!("--max-count={}", count + 1);
            // `--topo-order` keeps every parent after its children before
            // `--skip` and `--max-count` page the ordered walk; date order can
            // emit a parent first.
            let mut args = vec![
                "log",
                "--format=%H%x00%P%x00%an%x00%at%x00%D%x00%s",
                "--topo-order",
                skip_arg.as_str(),
                max_arg.as_str(),
            ];
            match branch {
                Some(branch) => {
                    verify_branch_ref(checkout, branch)?;
                    args.push("--end-of-options");
                    args.push(branch);
                }
                None => args.extend(["--branches", "--tags", "--remotes"]),
            }
            worktrees::git(checkout, &args)?
        }
    };
    if started.elapsed() >= SLOW_HISTORY_PAGE {
        write_commit_graph_in_background(checkout);
    }
    let mut commits = parse_history(&out, &head_oid);
    if path.is_some() {
        let start = usize::try_from(skip).unwrap_or(usize::MAX);
        let start = start.min(commits.len());
        commits.drain(..start);
    }
    let next_skip = if commits.len() as u64 > count {
        commits.truncate(count as usize);
        Some(skip + count)
    } else {
        None
    };
    Ok(GitViewHistory {
        commits,
        next_skip,
        empty_repo: head_oid.is_empty(),
    })
}

/// Commits the history filter matches across the whole history, not only the
/// pages loaded so far.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct GitViewHistorySearch {
    /// Matching commit ids in the list's own (topological) order.
    pub ids: Vec<String>,
    /// `true` when the walk stopped at [`HISTORY_SEARCH_MAX`] commits.
    pub truncated: bool,
}

/// Most commits one history search walks.
pub const HISTORY_SEARCH_MAX: u64 = 200_000;

/// Search the history the list shows (same refs, order and file scope) for
/// commits whose id, subject or author contain every whitespace term of
/// `query`, case-insensitively, the rule the filter uses on loaded rows.
pub fn history_search(
    checkout: &Path,
    query: &str,
    branch: Option<&str>,
    path: Option<&str>,
) -> Result<GitViewHistorySearch, BridgeError> {
    let terms: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    if terms.is_empty() {
        return Ok(GitViewHistorySearch::default());
    }
    let path = path.map(validate_history_path).transpose()?;
    if head_oid(checkout)?.is_empty() {
        return Ok(GitViewHistorySearch::default());
    }
    let cap = if path.is_some() {
        FILE_HISTORY_MAX
    } else {
        HISTORY_SEARCH_MAX
    };
    let max_arg = format!("--max-count={}", cap + 1);
    let mut args = vec![
        "--literal-pathspecs",
        "log",
        "--format=%H%x00%an%x00%s",
        "--topo-order",
    ];
    if path.is_some() {
        args.push("--follow");
    }
    args.push(max_arg.as_str());
    match branch {
        Some(branch) => {
            verify_branch_ref(checkout, branch)?;
            args.push("--end-of-options");
            args.push(branch);
        }
        None if path.is_none() => args.extend(["--branches", "--tags", "--remotes"]),
        None => {}
    }
    if let Some(path) = path {
        args.push("--");
        args.push(path);
    }
    let out = worktrees::git(checkout, &args)?;
    let mut ids = Vec::new();
    let mut walked = 0u64;
    let mut truncated = false;
    for line in out.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        walked += 1;
        if walked > cap {
            truncated = true;
            break;
        }
        let f: Vec<&[u8]> = line.splitn(3, |b| *b == 0).collect();
        if f.len() < 3 {
            continue;
        }
        let id = lossy(f[0]);
        let id_l = id.to_lowercase();
        let author = lossy(f[1]).to_lowercase();
        let subject = lossy(f[2]).to_lowercase();
        if terms
            .iter()
            .all(|t| id_l.contains(t) || subject.contains(t) || author.contains(t))
        {
            ids.push(id);
        }
    }
    Ok(GitViewHistorySearch { ids, truncated })
}

/// A file scope is one checkout-relative path with no parent or root
/// components; `--` and `--literal-pathspecs` keep it from reading as a
/// revision or glob.
fn validate_history_path(path: &str) -> Result<&str, BridgeError> {
    if path.is_empty() || path == "." || path.contains('\0') || path.ends_with('/') {
        return Err(invalid("the file path must be a non-empty file path"));
    }
    let path_obj = Path::new(path);
    if path_obj.is_absolute()
        || path_obj.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(invalid("the file path must be checkout-relative"));
    }
    Ok(path)
}

/// HEAD's oid, or an empty string when the repository has no commit yet.
fn head_oid(checkout: &Path) -> Result<String, BridgeError> {
    let head = worktrees::run(checkout, &["rev-parse", "HEAD"], None)?;
    Ok(if head.status.success() {
        trim_str(&head.stdout).to_owned()
    } else {
        String::new()
    })
}

/// Parse the NUL-separated `--format` rows into commits.
fn parse_history(out: &[u8], head_oid: &str) -> Vec<GitViewCommit> {
    let mut commits = Vec::new();
    for line in out.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        if f.len() < 6 {
            continue;
        }
        let id = lossy(f[0]);
        commits.push(GitViewCommit {
            head: id == head_oid,
            id,
            parents: f[1]
                .split(|b| *b == b' ')
                .filter(|p| !p.is_empty())
                .map(lossy)
                .collect(),
            author: lossy(f[2]),
            time: lossy(f[3]).parse::<u64>().unwrap_or(0) * 1000,
            refs: parse_refs(f[4]),
            subject: lossy(f[5]),
        });
    }
    commits
}

/// Start writing the repository's commit-graph on a thread of its own when
/// it has none. Returns at once; a repository is tried once per run.
fn write_commit_graph_in_background(checkout: &Path) {
    let Some(common_dir) = commit_graph_missing(checkout) else {
        return;
    };
    {
        let mut tried = COMMIT_GRAPH_TRIED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !tried.get_or_insert_with(HashSet::new).insert(common_dir) {
            return;
        }
    }
    let checkout = checkout.to_owned();
    let _ = std::thread::Builder::new()
        .name("goko-commit-graph".to_owned())
        .spawn(move || {
            let _ = write_commit_graph(&checkout);
        });
}

/// The repository's common Git directory when it has no commit-graph and
/// does not turn the feature off; `None` when there is nothing to write.
fn commit_graph_missing(checkout: &Path) -> Option<PathBuf> {
    let out = worktrees::run(
        checkout,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let common_dir = PathBuf::from(trim_str(&out.stdout));
    let info = common_dir.join("objects/info");
    if info.join("commit-graph").exists() || info.join("commit-graphs").exists() {
        return None;
    }
    let disabled = worktrees::run(
        checkout,
        &["config", "--type=bool", "--get", "core.commitGraph"],
        None,
    )
    .is_ok_and(|out| trim_str(&out.stdout) == "false");
    (!disabled).then_some(common_dir)
}

/// Write the commit-graph for every reachable commit. It is a cache beside
/// the objects: no ref, index entry or object changes.
fn write_commit_graph(checkout: &Path) -> bool {
    worktrees::run(checkout, &["commit-graph", "write", "--reachable"], None)
        .is_ok_and(|out| out.status.success())
}

/// Local and remote-tracking branches for the History filter, in
/// `for-each-ref` order. Remote `*/HEAD` aliases are skipped; `current` marks
/// the branch this checkout has checked out (none when HEAD is detached).
pub fn branches(checkout: &Path) -> Result<Vec<GitViewBranch>, BridgeError> {
    let out = worktrees::git(
        checkout,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let head = worktrees::run(checkout, &["symbolic-ref", "--quiet", "HEAD"], None)?;
    let current = if head.status.success() {
        Some(trim_str(&head.stdout).to_owned())
    } else {
        None
    };
    let mut list = Vec::new();
    for line in out.split(|b| *b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let ref_name = lossy(line);
        let remote = ref_name.starts_with("refs/remotes/");
        if remote && is_remote_head(&ref_name) {
            continue;
        }
        let name = ref_name
            .strip_prefix("refs/heads/")
            .or_else(|| ref_name.strip_prefix("refs/remotes/"))
            .unwrap_or(&ref_name)
            .to_owned();
        list.push(GitViewBranch {
            current: current.as_deref() == Some(ref_name.as_str()),
            remote,
            ref_name,
            name,
        });
    }
    Ok(list)
}

/// `refs/remotes/<remote>/HEAD` aliases point at a remote's default branch;
/// they are not branches the History filter can select.
fn is_remote_head(ref_name: &str) -> bool {
    ref_name
        .strip_prefix("refs/remotes/")
        .is_some_and(|rest| rest.rsplit('/').next() == Some("HEAD"))
}

/// A History branch filter is a trust boundary: only a full ref under
/// `refs/heads/` or `refs/remotes/` that `rev-parse` resolves to a commit is
/// accepted. Anything else is `invalid` before `git log` runs.
fn verify_branch_ref(checkout: &Path, branch: &str) -> Result<(), BridgeError> {
    if !(branch.starts_with("refs/heads/") || branch.starts_with("refs/remotes/"))
        || branch.contains('\0')
        || branch.starts_with('-')
    {
        return Err(invalid(
            "the branch must be a full refs/heads/ or refs/remotes/ ref",
        ));
    }
    // `rev-parse` alone also accepts revision syntax such as `main~1` or
    // `main@{0}`; a valid full ref name is the only thing the filter takes.
    let name = worktrees::run(checkout, &["check-ref-format", branch], None)?;
    if !name.status.success() {
        return Err(invalid(format!("'{branch}' is not a valid ref name")));
    }
    let resolved = worktrees::run(
        checkout,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{branch}^{{commit}}"),
        ],
        None,
    )?;
    if !resolved.status.success() {
        return Err(invalid(format!(
            "the branch '{branch}' does not resolve to a commit"
        )));
    }
    Ok(())
}

/// Every present tracked and untracked (non-ignored) path, sorted.
pub fn file_list(checkout: &Path) -> Result<Vec<String>, BridgeError> {
    let out = worktrees::git(
        checkout,
        &[
            "ls-files",
            "-t",
            "-z",
            "--cached",
            "--deleted",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let records = out.split(|byte| *byte == 0);
    // Git emits both a cached and a deleted record for a missing tracked file.
    let deleted: HashSet<_> = records
        .clone()
        .filter_map(|r| r.strip_prefix(b"R "))
        .collect();
    let mut paths: Vec<String> = records
        .filter_map(|r| r.get(2..))
        .filter(|path| !deleted.contains(path))
        .map(lossy)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// What Git ignores, collapsed: an ignored file as its path, a wholly ignored
/// directory as `dir/` (not expanded, so `target/` stays cheap), plus `.git/`,
/// which Git never lists. Sorted; the Files tree shows these dimmed.
pub fn ignored_list(checkout: &Path) -> Result<Vec<String>, BridgeError> {
    let out = worktrees::git(
        checkout,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )?;
    let mut paths: Vec<String> = out
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(lossy)
        .collect();
    if checkout.join(".git").exists() {
        paths.push(".git/".to_owned());
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// One level of an ignored directory, which `ignored_list` leaves collapsed:
/// files as `dir/name`, subdirectories as `dir/name/`. Sorted.
pub fn ignored_children(checkout: &Path, directory: &str) -> Result<Vec<String>, BridgeError> {
    let rel = relative_path(directory)?;
    let target = std::fs::canonicalize(checkout.join(&rel))
        .map_err(|_| invalid(format!("the directory {directory} is not accessible")))?;
    if !target.starts_with(checkout) || !target.is_dir() {
        return Err(invalid(format!(
            "{directory} is not a directory in the checkout"
        )));
    }
    let prefix = rel_str(&rel)?;
    let mut out: Vec<String> = std::fs::read_dir(&target)
        .map_err(|e| invalid(format!("cannot read {directory}: {e}")))?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let dir = entry.file_type().ok()?.is_dir();
            Some(format!("{prefix}/{name}{}", if dir { "/" } else { "" }))
        })
        .collect();
    out.sort();
    Ok(out)
}

/// Every regular file and symlink under `checkout`, recursively, with
/// `/`-separated relative paths, sorted. `.git` and the scan's VCS, hidden and
/// heavy build directories are skipped; a symlinked directory is listed but
/// never traversed. The flag is true when the 20,000-file cap was reached.
pub fn folder_file_list(checkout: &Path) -> Result<(Vec<String>, bool), BridgeError> {
    const MAX_FILES: usize = 20_000;
    let root = std::fs::read_dir(checkout)
        .map_err(|error| invalid(format!("cannot read the folder: {error}")))?;
    let mut folders = vec![(0u32, root)];
    let mut paths = Vec::new();
    let mut truncated = false;
    while let Some((depth, entries)) = folders.pop() {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if crate::project_scan::is_skipped_dir(&name, depth + 1) {
                    continue;
                }
                if let Ok(entries) = std::fs::read_dir(entry.path()) {
                    folders.push((depth + 1, entries));
                }
                continue;
            }
            if name == ".git" {
                continue;
            }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(checkout) else {
                continue;
            };
            let relative = relative.to_string_lossy().replace('\\', "/");
            if relative.is_empty() {
                continue;
            }
            paths.push(relative);
            if paths.len() >= MAX_FILES {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
    }
    paths.sort();
    paths.dedup();
    Ok((paths, truncated))
}

/// Search tracked and non-ignored untracked text files without changing the checkout.
pub fn search(checkout: &Path, query: &str) -> Result<GitViewSearch, BridgeError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(invalid(
            "the search query must contain at least one character",
        ));
    }
    if query.contains('\0') {
        return Err(invalid("the search query cannot contain a NUL character"));
    }

    let mut args = vec!["grep", "-n", "-I", "-F", "--untracked", "--no-color", "-z"];
    if !query.chars().any(char::is_uppercase) {
        args.push("-i");
    }
    args.extend(["-e", query]);
    let output = worktrees::run_bounded(checkout, &args, SEARCH_OUTPUT_CAP)?;
    if !output.status.success() && !output.truncated {
        if output.status.code() == Some(1) && output.stderr.is_empty() {
            return Ok(GitViewSearch {
                matches: Vec::new(),
                truncated: false,
            });
        }
        return Err(worktrees::git_error(&output.stderr));
    }

    let mut matches = Vec::new();
    let mut truncated = output.truncated;
    let mut remaining = output.stdout.as_slice();
    while !remaining.is_empty() {
        let Some(path_end) = remaining.iter().position(|byte| *byte == 0) else {
            break;
        };
        let path = &remaining[..path_end];
        remaining = &remaining[path_end + 1..];
        let Some(line_end) = remaining.iter().position(|byte| *byte == 0) else {
            break;
        };
        let line = &remaining[..line_end];
        remaining = &remaining[line_end + 1..];
        let (text, next) = if let Some(text_end) = remaining.iter().position(|byte| *byte == b'\n')
        {
            (&remaining[..text_end], &remaining[text_end + 1..])
        } else if output.truncated {
            (remaining, &[][..])
        } else {
            truncated = true;
            break;
        };
        remaining = next;

        let Ok(line) = std::str::from_utf8(line).unwrap_or("").parse::<u64>() else {
            continue;
        };
        if matches.len() == SEARCH_MATCH_CAP {
            truncated = true;
            break;
        }
        let text = lossy(text).chars().take(SEARCH_PREVIEW_CHARS).collect();
        matches.push(GitViewSearchMatch {
            path: lossy(path),
            line,
            text,
        });
    }
    Ok(GitViewSearch { matches, truncated })
}

/// One directory level of tracked files plus non-ignored untracked files.
/// `.git` and ignored paths are never listed. `directory` is checkout-relative
/// (`""` for the root) and cannot escape the checkout.
pub fn tree(checkout: &Path, directory: &str) -> Result<GitViewTree, BridgeError> {
    let prefix = if directory.is_empty() || directory == "." {
        String::new()
    } else {
        let rel = relative_path(directory)?;
        let target = std::fs::canonicalize(checkout.join(&rel))
            .map_err(|_| invalid(format!("the directory {directory} is not accessible")))?;
        if !target.starts_with(checkout) {
            return Err(invalid("the path resolves outside the checkout"));
        }
        if !target.is_dir() {
            return Ok(GitViewTree {
                entries: Vec::new(),
            });
        }
        format!("{}/", rel.to_string_lossy())
    };
    let pathspec = format!(":(glob){}*", escape_glob_path(&prefix));
    let args = ["ls-files", "-z", "--cached", "--others", "--", &pathspec];
    let out = worktrees::git(checkout, &args)?;
    // Ignored names at this level; `--directory` collapses ignored directories to `name/`.
    let ignored_out = worktrees::git(
        checkout,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--",
            &pathspec,
        ],
    )?;
    let ignored: std::collections::BTreeSet<String> = ignored_out
        .split(|b| *b == 0)
        .map(lossy)
        .filter_map(|full| {
            let rel = full
                .strip_prefix(prefix.as_str())?
                .trim_end_matches('/')
                .to_owned();
            (!rel.is_empty() && !rel.contains('/')).then_some(rel)
        })
        .collect();
    let mut entries: BTreeMap<String, GitViewTreeEntry> = BTreeMap::new();
    for record in out.split(|b| *b == 0) {
        if record.is_empty() {
            continue;
        }
        let full = lossy(record);
        let rel = full.strip_prefix(prefix.as_str()).unwrap_or(&full);
        if rel.contains('/') || rel == ".git" {
            continue;
        }
        let (name, kind, path) = (rel, "file", format!("{prefix}{rel}"));
        entries.entry(path.clone()).or_insert(GitViewTreeEntry {
            path,
            name: name.to_owned(),
            kind,
            ignored: ignored.contains(rel),
        });
    }

    let directory_path = checkout.join(&prefix);
    let mut directories = Vec::new();
    for item in std::fs::read_dir(&directory_path).map_err(|error| {
        BridgeError::new(
            Code::Daemon(ErrorCode::Internal),
            format!("cannot read {}: {error}", directory_path.display()),
        )
    })? {
        let item = item.map_err(|error| {
            BridgeError::new(
                Code::Daemon(ErrorCode::Internal),
                format!("cannot read {}: {error}", directory_path.display()),
            )
        })?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name == ".git"
            || !item
                .file_type()
                .map_err(|error| {
                    BridgeError::new(
                        Code::Daemon(ErrorCode::Internal),
                        format!("cannot inspect {}: {error}", item.path().display()),
                    )
                })?
                .is_dir()
        {
            continue;
        }
        let path = format!("{prefix}{name}");
        directories.push((path, name));
    }
    for (path, name) in directories {
        entries.entry(path.clone()).or_insert(GitViewTreeEntry {
            path,
            ignored: ignored.contains(&name),
            name,
            kind: "dir",
        });
    }

    let mut entries: Vec<GitViewTreeEntry> = entries.into_values().collect();
    entries.sort_by(|a, b| a.kind.cmp(b.kind).then_with(|| a.name.cmp(&b.name)));
    Ok(GitViewTree { entries })
}

fn escape_glob_path(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for character in path.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Bounded read-only preview of one checkout-relative file. The path must stay
/// inside the checkout after symlink resolution; `.git` is never readable.
pub fn file(checkout: &Path, path: &str) -> Result<GitViewFile, BridgeError> {
    let rel = relative_path(path)?;
    let fallback = |kind: &'static str| GitViewFile {
        path: rel.to_string_lossy().into_owned(),
        kind,
        text: None,
        truncated: false,
        size: 0,
    };
    let target = match std::fs::canonicalize(checkout.join(&rel)) {
        Ok(target) => target,
        Err(_) => return Ok(fallback("missing")),
    };
    if !target.starts_with(checkout) {
        return Err(invalid("the path resolves outside the checkout"));
    }
    let size = match std::fs::metadata(&target) {
        Ok(meta) if meta.is_file() => meta.len(),
        _ => return Ok(fallback("unreadable")),
    };
    let mut buf = Vec::new();
    match std::fs::File::open(&target).and_then(|f| f.take(CAP as u64 + 1).read_to_end(&mut buf)) {
        Ok(_) => {}
        Err(_) => return Ok(fallback("unreadable")),
    }
    let truncated = buf.len() > CAP;
    if truncated {
        buf.truncate(CAP);
    }
    let nul = buf.contains(&0);
    let utf8 = std::str::from_utf8(&buf);
    let kind = if nul {
        "binary"
    } else if utf8.is_ok() || (truncated && matches!(utf8, Err(e) if e.error_len().is_none())) {
        // `error_len() == None` is an incomplete char cut by the cap — still text.
        "text"
    } else {
        "nonutf8"
    };
    Ok(GitViewFile {
        path: rel.to_string_lossy().into_owned(),
        kind,
        text: (kind == "text").then(|| String::from_utf8_lossy(&buf).into_owned()),
        truncated,
        size,
    })
}

/// Save a complete UTF-8 text file only when its on-disk contents still match
/// the version that was opened in the editor.
pub fn save_file(
    checkout: &Path,
    path: &str,
    expected_text: &str,
    text: &str,
) -> Result<GitViewFile, BridgeError> {
    let rel = relative_path(path)?;
    if expected_text.len() > CAP || text.len() > CAP || text.contains('\0') {
        return Err(invalid("edited text exceeds the 1 MiB text-file limit"));
    }
    let target = std::fs::canonicalize(checkout.join(&rel))
        .map_err(|_| not_found(format!("the file {} is not available", rel.display())))?;
    if !target.starts_with(checkout) {
        return Err(invalid("the path resolves outside the checkout"));
    }
    let metadata = std::fs::metadata(&target)
        .map_err(|_| not_found(format!("the file {} is not available", rel.display())))?;
    if !metadata.is_file() {
        return Err(invalid("only existing text files can be saved"));
    }
    if metadata.permissions().readonly() {
        return Err(invalid("the file is read-only"));
    }
    let current = current_text(&target)?;
    if current != expected_text.as_bytes() {
        return Err(invalid("the file changed on disk; reload it before saving"));
    }
    atomic_replace(
        &target,
        expected_text.as_bytes(),
        text.as_bytes(),
        metadata.permissions(),
    )?;
    Ok(GitViewFile {
        path: rel.to_string_lossy().into_owned(),
        kind: "text",
        text: Some(text.to_owned()),
        truncated: false,
        size: text.len() as u64,
    })
}

/// A file or folder name: no separators, not `.`/`..`/`.git`.
fn plain_name(name: &str) -> Result<&str, BridgeError> {
    let name = name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.eq_ignore_ascii_case(".git")
        || name.contains(['/', '\\', '\0'])
    {
        return Err(invalid("enter a plain file name without slashes"));
    }
    Ok(name)
}

/// Create an empty file, or a folder, named `name` inside `directory`
/// (checkout-relative, `""` for the checkout root). `name` may be a path
/// such as `utils/date.rs`: the folders on the way are made when missing.
/// Never overwrites. Returns the new checkout-relative path.
pub fn create_entry(
    checkout: &Path,
    directory: &str,
    name: &str,
    folder: bool,
) -> Result<String, BridgeError> {
    let parts: Vec<&str> = name.trim().split('/').map(str::trim).collect();
    let mut names = Vec::with_capacity(parts.len());
    for part in &parts {
        names.push(plain_name(part)?);
    }
    let (last, folders) = names.split_last().expect("split yields one part");
    let (mut parent, mut prefix) = if directory.is_empty() {
        (checkout.to_path_buf(), String::new())
    } else {
        let rel = relative_path(directory)?;
        let target = std::fs::canonicalize(checkout.join(&rel))
            .map_err(|_| not_found(format!("{directory} is not available")))?;
        if !target.starts_with(checkout) || !target.is_dir() {
            return Err(invalid(format!(
                "{directory} is not a folder in the checkout"
            )));
        }
        (target, format!("{}/", rel_str(&rel)?))
    };
    for part in folders {
        let next = parent.join(part);
        match std::fs::symlink_metadata(&next) {
            Ok(_) => {}
            Err(_) => std::fs::create_dir(&next)
                .map_err(|e| invalid(format!("cannot create {prefix}{part}: {e}")))?,
        }
        // A folder on the way may be a link: it still has to stay inside.
        let next = std::fs::canonicalize(&next)
            .map_err(|_| not_found(format!("{prefix}{part} is not available")))?;
        if !next.starts_with(checkout) || !next.is_dir() {
            return Err(invalid(format!(
                "{prefix}{part} is not a folder in the checkout"
            )));
        }
        parent = next;
        prefix.push_str(part);
        prefix.push('/');
    }
    let path = parent.join(last);
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(invalid(format!("{prefix}{last} already exists")));
    }
    if folder {
        std::fs::create_dir(&path)
    } else {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map(|_| ())
    }
    .map_err(|e| invalid(format!("cannot create {last}: {e}")))?;
    Ok(format!("{prefix}{last}"))
}

/// A name for a copy of `name` that `directory` does not have yet: the name
/// itself, then `stem copy.ext`, `stem copy 2.ext`, … as file managers do.
fn free_copy_name(directory: &Path, name: &OsStr, dir: bool) -> Option<std::ffi::OsString> {
    if std::fs::symlink_metadata(directory.join(name)).is_err() {
        return Some(name.to_os_string());
    }
    let name = name.to_string_lossy();
    // A folder, a dotfile (`.env`) and a name with no dot keep a whole stem.
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !dir => (&name[..i], &name[i..]),
        _ => (&name[..], ""),
    };
    (1..10_000).find_map(|n| {
        let candidate = if n == 1 {
            format!("{stem} copy{ext}")
        } else {
            format!("{stem} copy {n}{ext}")
        };
        std::fs::symlink_metadata(directory.join(&candidate))
            .is_err()
            .then(|| candidate.into())
    })
}

/// Copy `from` (a file, a folder with all it holds, or a link as a link)
/// to `to`, which must not exist yet.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        {
            return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
        }
        #[cfg(not(unix))]
        {
            // Windows needs privileges for a link: copy what it points at.
            if std::fs::metadata(from)?.is_dir() {
                return copy_dir(from, to);
            }
            return std::fs::copy(from, to).map(|_| ());
        }
    }
    if meta.is_dir() {
        copy_dir(from, to)
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_tree(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Copy `source` — an entry of the checkout (Copy/Paste, Duplicate) or a file
/// or folder dropped in from another app — into `directory` (checkout-relative,
/// `""` for the root). A name already taken gets ` copy`, ` copy 2`, …; a
/// folder is never copied into itself. Returns the copy's checkout-relative
/// path.
pub fn copy_into(checkout: &Path, source: &Path, directory: &str) -> Result<String, BridgeError> {
    let meta = std::fs::symlink_metadata(source)
        .map_err(|_| not_found(format!("{} is not available", source.display())))?;
    let parent = if directory.is_empty() {
        checkout.to_path_buf()
    } else {
        let rel = relative_path(directory)?;
        std::fs::canonicalize(checkout.join(&rel))
            .map_err(|_| not_found(format!("{directory} is not available")))?
    };
    if !parent.starts_with(checkout) || !parent.is_dir() {
        return Err(invalid("choose a destination folder inside the checkout"));
    }
    if parent
        .strip_prefix(checkout)
        .is_ok_and(|rel| rel.components().any(|c| c.as_os_str() == ".git"))
    {
        return Err(invalid("files cannot be copied into .git"));
    }
    if meta.is_dir() {
        if let Ok(root) = std::fs::canonicalize(source) {
            if parent.starts_with(&root) {
                return Err(invalid("a folder cannot be copied into itself"));
            }
        }
    }
    let name = source
        .file_name()
        .ok_or_else(|| invalid("the entry has no name to copy"))?;
    let name = free_copy_name(&parent, name, meta.is_dir())
        .ok_or_else(|| invalid("no free name for the copy"))?;
    let to = parent.join(&name);
    copy_tree(source, &to).map_err(|e| {
        // A copy that failed half way leaves nothing behind.
        let _ = if meta.is_dir() {
            std::fs::remove_dir_all(&to)
        } else {
            std::fs::remove_file(&to)
        };
        invalid(format!("cannot copy {}: {e}", source.display()))
    })?;
    checkout_entry_name(checkout, &to)
}

/// The on-disk path of an existing file, folder or symlink named by a
/// checkout-relative `path`, checked to sit inside the checkout (the entry
/// itself is not followed, so a symlink resolves to the link).
pub fn entry_path(checkout: &Path, path: &str) -> Result<PathBuf, BridgeError> {
    let rel = relative_path(path)?;
    let full = checkout.join(&rel);
    std::fs::symlink_metadata(&full)
        .map_err(|_| not_found(format!("{} is not available", rel.display())))?;
    let parent = std::fs::canonicalize(full.parent().unwrap_or(checkout))
        .map_err(|_| not_found(format!("{} is not available", rel.display())))?;
    if !parent.starts_with(checkout) {
        return Err(invalid("the path resolves outside the checkout"));
    }
    Ok(parent.join(rel.file_name().unwrap_or_default()))
}

pub enum PathChange<'a> {
    Rename(&'a str),
    MoveTo(&'a Path),
}

/// Rename in place or move into an existing directory of the same checkout.
/// A symlink source is moved as an entry, not followed.
pub fn relocate_entry<'a>(
    checkout: &Path,
    path: &str,
    change: PathChange<'_>,
    project_roots: impl IntoIterator<Item = &'a Path>,
) -> Result<String, BridgeError> {
    let from = entry_path(checkout, path)?;
    checkout_entry_name(checkout, &from)?;
    if std::fs::symlink_metadata(&from).is_ok_and(|metadata| metadata.is_dir()) {
        let root = std::fs::canonicalize(&from)
            .map_err(|e| invalid(format!("the source folder is unavailable: {e}")))?;
        if project_roots
            .into_iter()
            .any(|project| project.starts_with(&root))
        {
            return Err(invalid("the entry contains a registered project root"));
        }
    }
    let (parent, name) = match change {
        PathChange::Rename(name) => {
            let name = OsStr::new(plain_name(name)?);
            if Path::new(name).file_name() != Some(name)
                || (cfg!(windows) && name.to_string_lossy().contains(':'))
            {
                return Err(invalid("enter a plain file name"));
            }
            (from.parent().unwrap_or(checkout).to_path_buf(), name)
        }
        PathChange::MoveTo(directory) => {
            let parent = std::fs::canonicalize(directory)
                .map_err(|e| invalid(format!("destination folder is unavailable: {e}")))?;
            if !parent.is_dir() || !parent.starts_with(checkout) {
                return Err(invalid("choose a destination folder inside the checkout"));
            }
            if parent.starts_with(&from) {
                return Err(invalid("a folder cannot be moved into itself"));
            }
            (parent, from.file_name().unwrap_or_default())
        }
    };
    let to = parent.join(name);
    let to_rel = checkout_entry_name(checkout, &to)?;
    if from == to {
        return Err(invalid("the entry is already at that path"));
    }
    crate::platform::rename_exclusive(&from, &to).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            invalid(format!("{to_rel} already exists"))
        } else {
            invalid(format!("cannot move or rename {path}: {e}"))
        }
    })?;
    Ok(to_rel)
}

fn checkout_entry_name(checkout: &Path, path: &Path) -> Result<String, BridgeError> {
    let rel = path
        .strip_prefix(checkout)
        .map_err(|_| invalid("the path resolves outside the checkout"))?;
    let name = rel_str(rel)?.replace(std::path::MAIN_SEPARATOR, "/");
    relative_path(&name)?;
    Ok(name)
}

fn current_text(path: &Path) -> Result<Vec<u8>, BridgeError> {
    let mut current = Vec::new();
    match std::fs::File::open(path)
        .and_then(|file| file.take(CAP as u64 + 1).read_to_end(&mut current))
    {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(not_found("the file is no longer available"));
        }
        Err(_) => {
            return Err(BridgeError::new(
                Code::Daemon(ErrorCode::Internal),
                "the file could not be read before saving",
            ));
        }
    }
    if current.len() > CAP || current.contains(&0) || std::str::from_utf8(&current).is_err() {
        return Err(invalid("the file is no longer an editable text file"));
    }
    Ok(current)
}

fn atomic_replace(
    target: &Path,
    expected_text: &[u8],
    text: &[u8],
    permissions: std::fs::Permissions,
) -> Result<(), BridgeError> {
    let parent = target
        .parent()
        .ok_or_else(|| invalid("the file has no checkout parent directory"))?;
    // Write beside the target so replacement stays on the same filesystem.
    let (temporary_path, mut temporary_file) = (0..8)
        .find_map(|_| {
            let sequence = TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".goko-save-{}-{sequence}.tmp", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => Some(Ok((path, file))),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .transpose()
        .map_err(|error| {
            BridgeError::new(
                Code::Daemon(ErrorCode::Internal),
                format!("could not create a temporary file for saving: {error}"),
            )
        })?
        .ok_or_else(|| {
            BridgeError::new(
                Code::Daemon(ErrorCode::Internal),
                "could not create a temporary file for saving",
            )
        })?;
    let result: std::io::Result<()> = (|| {
        temporary_file.write_all(text)?;
        temporary_file.set_permissions(permissions)?;
        temporary_file.sync_all()?;
        drop(temporary_file);
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary_path);
        return Err(BridgeError::new(
            Code::Daemon(ErrorCode::Internal),
            format!("could not prepare the file for saving: {error}"),
        ));
    }
    let current = match current_text(target) {
        Ok(current) => current,
        Err(error) => {
            let _ = std::fs::remove_file(&temporary_path);
            return Err(error);
        }
    };
    if current != expected_text {
        let _ = std::fs::remove_file(&temporary_path);
        return Err(invalid("the file changed on disk; reload it before saving"));
    }
    std::fs::rename(&temporary_path, target).map_err(|error| {
        let _ = std::fs::remove_file(&temporary_path);
        BridgeError::new(
            Code::Daemon(ErrorCode::Internal),
            format!("could not save the file: {error}"),
        )
    })
}

/// Who last touched each line of a file, and in which commit.
///
/// `git blame --porcelain` prints one header per blamed line
/// (`<sha> <orig-line> <final-line> [<num-lines-in-group>]`), followed by the
/// commit's metadata (`author`, `author-time`, …) the FIRST time that commit
/// appears, then the TAB-prefixed source line. A commit that reappears later
/// (non-contiguous lines) is NOT described again, so the parser remembers
/// every commit it has seen.
///
/// The working tree is blamed, not `HEAD`: an uncommitted line is reported
/// with the all-zero sha and the author "Not Committed Yet".
pub fn blame(checkout: &Path, path: &str) -> Result<GitViewBlame, BridgeError> {
    let rel = relative_path(path)?;
    let rel_text = rel.to_string_lossy().into_owned();
    // Porcelain repeats the whole file's text, so the output is larger than
    // the file: a 1 MiB file with many commits exceeds the usual read cap.
    let (out, truncated) = worktrees::git_bounded(
        checkout,
        &["blame", "--porcelain", "--", &rel_text],
        BLAME_CAP,
    )?;
    if truncated {
        return Err(invalid("the file is too large to blame"));
    }
    Ok(GitViewBlame {
        path: rel_text,
        lines: parse_blame_porcelain(&out),
    })
}

/// The last commit that touched a conflicted file on one side of the merge.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GitViewConflictSide {
    pub commit: String,
    pub author: String,
    /// Commit time, epoch milliseconds.
    pub time: u64,
    pub subject: String,
}

/// Who wrote each side of a conflicted file: `current` is `HEAD`, `incoming`
/// the commit being merged, replayed, picked or reverted. A side is `None`
/// when Git has no such commit (no operation in progress, or a new file).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct GitViewConflictSides {
    pub current: Option<GitViewConflictSide>,
    pub incoming: Option<GitViewConflictSide>,
}

/// The commits behind the two sides of `path`'s conflict markers. This is the
/// last commit that touched the file on each side, not a per-line blame: with
/// markers in the file there is no line mapping to blame. For a rebase or a
/// cherry-pick the incoming side is exactly the commit being applied.
pub fn conflict_sides(checkout: &Path, path: &str) -> Result<GitViewConflictSides, BridgeError> {
    let rel = relative_path(path)?;
    let rel_text = rel.to_string_lossy().into_owned();
    let side = |rev: &str| -> Option<GitViewConflictSide> {
        let out = worktrees::git(
            checkout,
            &[
                "log",
                "-1",
                "--format=%H%x1f%an%x1f%ct%x1f%s",
                rev,
                "--",
                &rel_text,
            ],
        )
        .ok()?;
        let text = lossy(&out);
        let mut parts = text.trim_end().splitn(4, '\u{1f}');
        Some(GitViewConflictSide {
            commit: parts.next().filter(|c| !c.is_empty())?.to_string(),
            author: parts.next()?.to_string(),
            time: parts.next()?.parse::<u64>().ok()? * 1000,
            subject: parts.next()?.to_string(),
        })
    };
    let incoming = [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ]
    .into_iter()
    .find(|name| worktrees::git(checkout, &["rev-parse", "-q", "--verify", name]).is_ok())
    .and_then(side);
    Ok(GitViewConflictSides {
        current: side("HEAD"),
        incoming,
    })
}

/// Which lines of a file the working tree changed against `HEAD`, for the
/// editor's change gutter. An untracked file has no baseline and reports none.
pub fn line_changes(checkout: &Path, path: &str) -> Result<Vec<GitViewLineChange>, BridgeError> {
    let rel = relative_path(path)?;
    let rel_text = rel.to_string_lossy().into_owned();
    let (out, truncated) = worktrees::git_bounded(
        checkout,
        &[
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            "HEAD",
            "--",
            &rel_text,
        ],
        CAP,
    )?;
    if truncated {
        return Err(invalid("the file's changes are too large to mark"));
    }
    Ok(parse_line_changes(&lossy(&out)))
}

/// The text `path` has at `HEAD`, for a diff against the working tree: the
/// committed blob as stored, so no checkout filter (smudge, LFS) ever runs and
/// the read cannot hang on one. Line endings may differ from the working tree
/// (`core.autocrlf`); compare line by line. `None` when the file is not in
/// `HEAD` (untracked, or no commit yet), is binary, is not UTF-8, exceeds the
/// 1 MiB cap, or has an attribute that rewrites its content on checkout
/// (`filter`, `ident`, `working-tree-encoding`): the stored blob would not be
/// a fair baseline, so there is none to compare.
pub fn head_text(checkout: &Path, path: &str) -> Result<Option<String>, BridgeError> {
    let rel = relative_path(path)?;
    let mut rel = rel_str(&rel)?.to_owned();
    if cfg!(windows) {
        // Only Windows' separator becomes Git's; on Unix `\` is a filename byte.
        rel = rel.replace('\\', "/");
    }
    if rewritten_on_checkout(checkout, &rel)? {
        return Ok(None);
    }
    let spec = format!("HEAD:{rel}");
    let out = worktrees::run_bounded(checkout, &["cat-file", "blob", &spec], CAP)?;
    if out.truncated || !out.status.success() || out.stdout.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(out.stdout).ok())
}

/// Whether `rel` has an attribute whose checkout rewrites its content beyond
/// line endings. `git check-attr` only reads attributes; it runs no driver.
fn rewritten_on_checkout(checkout: &Path, rel: &str) -> Result<bool, BridgeError> {
    let out = worktrees::git(
        checkout,
        &[
            "check-attr",
            "filter",
            "ident",
            "working-tree-encoding",
            "--",
            rel,
        ],
    )?;
    for line in lossy(&out).lines() {
        let Some((rest, value)) = line.rsplit_once(": ") else {
            continue;
        };
        let attr = rest.rsplit_once(": ").map_or(rest, |(_, attr)| attr);
        match value {
            "unspecified" => {}
            // `-filter` and `filter=unset` print the same; only a driver
            // configured under that name tells the second apart.
            "unset" if attr == "filter" => {
                if filter_driver_configured(checkout, value)? {
                    return Ok(true);
                }
            }
            "unset" => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

/// Whether a smudge or process command is configured for filter `name`.
fn filter_driver_configured(checkout: &Path, name: &str) -> Result<bool, BridgeError> {
    let pattern = format!("^filter\\.{name}\\.(smudge|process)$");
    let out = worktrees::run_bounded(checkout, &["config", "--get-regexp", &pattern], 4096)?;
    // A truncated listing still found the driver; only its command was long.
    Ok(out.truncated || (out.status.success() && !out.stdout.is_empty()))
}

/// Parse the `@@ -old[,n] +new[,n] @@` headers of a zero-context diff.
fn parse_line_changes(patch: &str) -> Vec<GitViewLineChange> {
    // `a` or `a,n`; a missing count means 1.
    fn range(text: &str) -> Option<(u64, u64)> {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    }
    patch
        .lines()
        .filter_map(|line| {
            let (old, rest) = line.strip_prefix("@@ -")?.split_once(" +")?;
            let new = rest.split(" @@").next()?;
            let (_, old_count) = range(old)?;
            let (start, count) = range(new)?;
            Some(if count == 0 {
                // Removed lines: `start` is the line before them.
                GitViewLineChange {
                    start: start + 1,
                    count: 0,
                    kind: "deleted",
                }
            } else if old_count == 0 {
                GitViewLineChange {
                    start,
                    count,
                    kind: "added",
                }
            } else {
                GitViewLineChange {
                    start,
                    count,
                    kind: "modified",
                }
            })
        })
        .collect()
}

/// Parse `git blame --porcelain` output into per-line entries.
fn parse_blame_porcelain(out: &[u8]) -> Vec<GitViewBlameLine> {
    let mut lines = Vec::new();
    // Every commit seen so far: Git describes a commit only the first time it
    // appears, so its author and time are remembered here.
    let mut commits: HashMap<String, (String, u64)> = HashMap::new();
    // The header of the line currently being read.
    let mut pending: Option<(String, u64)> = None;
    for raw in out.split(|b| *b == b'\n') {
        if raw.is_empty() {
            continue;
        }
        // The source line of a blamed line, prefixed by a TAB.
        if raw.starts_with(b"\t") {
            let Some((sha, line)) = pending.take() else {
                continue;
            };
            let (author, time) = commits.get(&sha).cloned().unwrap_or_default();
            lines.push(GitViewBlameLine {
                line,
                author,
                time,
                commit: sha.clone(),
                uncommitted: sha.chars().all(|c| c == '0'),
            });
            continue;
        }
        let text = lossy(raw);
        // A header: `<sha> <orig-line> <final-line> [<num-lines>]`.
        if let Some((sha, line)) = parse_blame_header(&text) {
            pending = Some((sha, line));
            continue;
        }
        // Commit metadata, printed right after the header of a commit Git
        // has not described yet (a repeated commit prints none).
        let Some((sha, _)) = pending.as_ref() else {
            continue;
        };
        if let Some(author) = text.strip_prefix("author ") {
            commits.entry(sha.clone()).or_default().0 = author.to_owned();
        } else if let Some(time) = text.strip_prefix("author-time ") {
            commits.entry(sha.clone()).or_default().1 = time.parse::<u64>().unwrap_or(0) * 1000;
        }
    }
    lines
}

/// A `git blame --porcelain` header: the commit sha and the blamed file's
/// 1-based line number.
fn parse_blame_header(text: &str) -> Option<(String, u64)> {
    let mut fields = text.split(' ');
    let sha = fields.next()?;
    // A sha-1 (40) or sha-256 (64) object id; metadata lines never match.
    if !matches!(sha.len(), 40 | 64) || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let _original = fields.next()?;
    let line = fields.next()?.parse::<u64>().ok()?;
    Some((sha.to_owned(), line))
}

/// The repository-wide stash stack. `refs/stash` is shared by every linked
/// worktree, so the list is identical from any checkout of the repository.
pub fn stashes(checkout: &Path) -> Result<Vec<GitViewStash>, BridgeError> {
    let exists = worktrees::run(
        checkout,
        &["rev-parse", "--verify", "--quiet", "refs/stash"],
        None,
    )?;
    if !exists.status.success() {
        return Ok(Vec::new());
    }
    let out = worktrees::git(
        checkout,
        &[
            "log",
            "-g",
            "--format=%H%x00%gd%x00%gs%x00%ct",
            "refs/stash",
        ],
    )?;
    let mut list = Vec::new();
    for (position, line) in out.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let f: Vec<&[u8]> = line.split(|b| *b == 0).collect();
        if f.len() < 4 {
            continue;
        }
        let (branch, message) = stash_subject(&lossy(f[2]));
        list.push(GitViewStash {
            index: stash_index(&lossy(f[1])).unwrap_or(position),
            id: lossy(f[0]),
            message,
            branch,
            time: lossy(f[3]).parse::<u64>().unwrap_or(0) * 1000,
        });
    }
    Ok(list)
}

/// Unified diff of one stash entry — index + worktree patch plus the untracked
/// commit (`stash^3`) when the stash was created with `-u`.
pub fn stash_diff(checkout: &Path, stash_id: &str) -> Result<GitViewDiff, BridgeError> {
    let oid = object_id(stash_id)?;
    let entry = stashes(checkout)?
        .into_iter()
        .find(|s| s.id == oid)
        .ok_or_else(|| not_found("the stash is not in the current stack"))?;
    let base = format!("{oid}^");
    let mut files = parse_name_status(&worktrees::git(
        checkout,
        &["diff", "--name-status", "-z", &base, oid],
    )?);
    let (mut patch, mut truncated) = worktrees::git_bounded(checkout, &["diff", &base, oid], CAP)?;
    let third = format!("{oid}^3");
    if worktrees::run(
        checkout,
        &["rev-parse", "--verify", "--quiet", &third],
        None,
    )?
    .status
    .success()
    {
        files.extend(parse_name_status(&worktrees::git(
            checkout,
            &["show", "--name-status", "-z", "--format=", &third],
        )?));
        let (untracked, untracked_truncated) =
            worktrees::git_bounded(checkout, &["show", "--format=", &third], CAP)?;
        truncated |= untracked_truncated;
        if !patch.is_empty() && !untracked.is_empty() {
            patch.extend(b"\n");
        }
        patch.extend(untracked);
    }
    let (patch, combined_truncated) = bounded(patch);
    truncated |= combined_truncated;
    Ok(GitViewDiff {
        label: format!("stash@{{{}}}", entry.index),
        patch,
        truncated,
        files,
        detail: None,
    })
}

// ---------- parsing and validation helpers ----------

pub(crate) fn parse_status(bytes: &[u8]) -> GitViewChanges {
    let records: Vec<&[u8]> = bytes.split(|b| *b == 0).filter(|r| !r.is_empty()).collect();
    let mut view = GitViewChanges {
        branch: None,
        head: String::new(),
        conflicts: Vec::new(),
        staged: Vec::new(),
        unstaged: Vec::new(),
        untracked: Vec::new(),
        ahead: None,
        operation: None,
        merge_message: None,
    };
    let mut i = 0;
    while i < records.len() {
        let record = records[i];
        i += 1;
        if record.len() < 3 {
            continue;
        }
        let (x, y) = (record[0], record[1]);
        if x == b'!' && y == b'!' {
            continue;
        }
        let path = lossy(&record[3..]);
        // Rename/copy records carry a second NUL-separated source path.
        let mut orig_path = None;
        if x == b'R' || x == b'C' {
            orig_path = records.get(i).map(|p| lossy(p));
            i += usize::from(orig_path.is_some());
        }
        if x == b'?' && y == b'?' {
            view.untracked.push(entry(path, None, "untracked"));
        } else if is_conflict(x, y) {
            view.conflicts
                .push(entry(path, orig_path, conflict_kind(x, y)));
        } else {
            if x != b' ' {
                view.staged
                    .push(entry(path.clone(), orig_path, status_label(x)));
            }
            if y != b' ' {
                view.unstaged.push(entry(path, None, status_label(y)));
            }
        }
    }
    view
}

fn is_conflict(x: u8, y: u8) -> bool {
    // Every conflict pair: DD, AU, UA, DU, UD, AA, UU.
    matches!(
        (x, y),
        (b'D', b'D')
            | (b'A', b'U')
            | (b'U', b'A')
            | (b'U', b'D')
            | (b'D', b'U')
            | (b'A', b'A')
            | (b'U', b'U')
    )
}

/// Conflict XY pair → the kind the Changes list displays; "us" is the
/// `HEAD` side. `is_conflict` admits exactly these seven pairs.
fn conflict_kind(x: u8, y: u8) -> &'static str {
    match (x, y) {
        (b'U', b'U') => "both-modified",
        (b'A', b'A') => "both-added",
        (b'D', b'U') => "deleted-by-us",
        (b'U', b'D') => "deleted-by-them",
        (b'D', b'D') => "both-deleted",
        (b'A', b'U') => "added-by-us",
        (b'U', b'A') => "added-by-them",
        // `is_conflict` only admits the seven pairs, but odd Git output must
        // never panic the backend worker.
        _ => "both-modified",
    }
}

fn status_label(code: u8) -> &'static str {
    match code {
        b'M' => "modified",
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'T' => "typechange",
        _ => "modified",
    }
}

fn entry(path: String, orig_path: Option<String>, status: &'static str) -> StatusEntry {
    StatusEntry {
        path,
        orig_path,
        status,
        added: None,
        removed: None,
    }
}

/// `git diff --name-status -z`: `M\0p\0`, `R100\0old\0new\0`, …
fn parse_name_status(bytes: &[u8]) -> Vec<StatusEntry> {
    let records: Vec<&[u8]> = bytes.split(|b| *b == 0).filter(|r| !r.is_empty()).collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < records.len() {
        let code = records[i][0];
        i += 1;
        if code == b'R' || code == b'C' {
            let orig_path = records.get(i).map(|p| lossy(p));
            let path = records.get(i + 1).map(|p| lossy(p));
            i += 2;
            if let (Some(orig_path), Some(path)) = (orig_path, path) {
                files.push(entry(path, Some(orig_path), status_label(code)));
            }
        } else if let Some(path) = records.get(i) {
            files.push(entry(lossy(path), None, status_label(code)));
            i += 1;
        }
    }
    files
}

/// `git diff --numstat -z` → per-path `(added, removed)` counts keyed by the
/// path shown in the name-status list. Records are `added\tremoved\tpath\0`;
/// a rename/copy is `added\tremoved\t\0old\0new\0` and its counts attach to
/// the new path. `-\t-` marks a binary file, which has no counts.
fn parse_numstat(bytes: &[u8]) -> BTreeMap<String, (Option<u64>, Option<u64>)> {
    let records: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut counts = BTreeMap::new();
    let mut i = 0;
    while i < records.len() {
        let record = records[i];
        i += 1;
        if record.is_empty() {
            continue;
        }
        let mut fields = record.splitn(3, |b| *b == b'\t');
        let added = numstat_count(fields.next().unwrap_or(b""));
        let removed = numstat_count(fields.next().unwrap_or(b""));
        let path = fields.next().unwrap_or(b"");
        if path.is_empty() {
            // Rename/copy: the next two records are the old then the new path.
            if let Some(new) = records.get(i + 1) {
                counts.insert(lossy(new), (added, removed));
            }
            i += 2;
        } else {
            counts.insert(lossy(path), (added, removed));
        }
    }
    counts
}

fn numstat_count(field: &[u8]) -> Option<u64> {
    if field == b"-" {
        return None;
    }
    std::str::from_utf8(field).ok()?.parse().ok()
}

/// `%D` decoration → label list, minus the synthetic `HEAD`/`HEAD -> ` wrapper.
fn parse_refs(decoration: &[u8]) -> Vec<String> {
    lossy(decoration)
        .split(", ")
        .filter_map(|r| match r {
            "" | "HEAD" => None,
            _ => Some(r.strip_prefix("HEAD -> ").unwrap_or(r).to_owned()),
        })
        .collect()
}

/// `WIP on main: abc msg` / `On main: custom` → (`main`, rest). Anything else
/// keeps the whole subject as the message.
fn stash_subject(gs: &str) -> (Option<String>, String) {
    let rest = gs
        .strip_prefix("WIP on ")
        .or_else(|| gs.strip_prefix("On "));
    match rest.and_then(|r| r.split_once(':')) {
        Some((branch, message)) => (Some(branch.trim().to_owned()), message.trim().to_owned()),
        None => (None, gs.to_owned()),
    }
}

fn stash_index(gd: &str) -> Option<usize> {
    gd.strip_prefix("stash@{")?.strip_suffix('}')?.parse().ok()
}

/// Checkout-relative path validation: rejects absolute paths, `..` traversal,
/// and `.git` access. Symlink escapes are caught separately by the canonical
/// containment check in the callers that touch the filesystem.
pub(crate) fn relative_path(path: &str) -> Result<PathBuf, BridgeError> {
    let rel = Path::new(path);
    if path.is_empty() || rel.is_absolute() {
        return Err(invalid("a checkout-relative path is required"));
    }
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err(invalid("the path must stay inside the checkout")),
        }
    }
    if clean.as_os_str().is_empty()
        || clean.components().any(
            |component| matches!(component, Component::Normal(part) if part.to_string_lossy().eq_ignore_ascii_case(".git")),
        )
    {
        return Err(invalid("a non-`.git` checkout-relative path is required"));
    }
    Ok(clean)
}

fn required_path(path: Option<&str>) -> Result<PathBuf, BridgeError> {
    relative_path(path.ok_or_else(|| invalid("a checkout-relative path is required"))?)
}

/// Commit and stash selection must be a full SHA-1/SHA-256 oid, never a ref expression —
/// callers cannot smuggle `HEAD^{tree}` or option-like argv through.
fn object_id(id: &str) -> Result<&str, BridgeError> {
    if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        Err(invalid("expected a full 40- or 64-hex object id"))
    }
}

fn bounded(out: Vec<u8>) -> (String, bool) {
    let truncated = out.len() > CAP;
    let out = if truncated { &out[..CAP] } else { &out[..] };
    (String::from_utf8_lossy(out).into_owned(), truncated)
}

pub(crate) fn rel_str(rel: &Path) -> Result<&str, BridgeError> {
    rel.to_str()
        .ok_or_else(|| invalid("the path is not valid UTF-8"))
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(crate) fn trim_str(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes)
        .unwrap_or("")
        .trim_end_matches(['\r', '\n'])
}

pub(crate) fn invalid(message: impl Into<String>) -> BridgeError {
    BridgeError::new(Code::Daemon(ErrorCode::InvalidArgument), message.into())
}

fn not_found(message: impl Into<String>) -> BridgeError {
    BridgeError::new(Code::Daemon(ErrorCode::NotFound), message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::fs;
    use std::process::Command;

    fn git_ok(root: &Path, args: &[&str]) -> Vec<u8> {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("git run");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    /// A `git` run expected to exit non-zero — a merge, rebase, or pick
    /// that stops on a conflict still ran, so only the status is asserted.
    fn git_fails(root: &Path, args: &[&str]) {
        assert!(
            !Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .expect("git run")
                .status
                .success(),
            "git {args:?} should have failed"
        );
    }

    fn repository(label: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new(label);
        let root = dir.path().canonicalize().unwrap();
        git_ok(&root, &["init", "-b", "main"]);
        git_ok(&root, &["config", "user.name", "Tester"]);
        git_ok(&root, &["config", "user.email", "tester@example.com"]);
        fs::write(root.join("tracked.txt"), "tracked\n").unwrap();
        fs::write(root.join("second.txt"), "second\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "init"]);
        (dir, root)
    }

    fn commit(root: &Path, name: &str, content: &str) {
        fs::write(root.join(name), content).unwrap();
        git_ok(root, &["add", name]);
        git_ok(root, &["commit", "-qm", "c"]);
    }

    #[test]
    fn conflict_sides_name_the_last_commit_on_each_side() {
        let (_dir, root) = repository("conflict-sides");
        git_ok(&root, &["switch", "-qc", "topic"]);
        fs::write(root.join("tracked.txt"), "topic\n").unwrap();
        git_ok(
            &root,
            &["-c", "user.name=Linh", "commit", "-qam", "topic edit"],
        );
        git_ok(&root, &["switch", "-q", "main"]);
        fs::write(root.join("tracked.txt"), "main\n").unwrap();
        git_ok(&root, &["commit", "-qam", "main edit"]);

        let calm = conflict_sides(&root, "tracked.txt").unwrap();
        assert_eq!(calm.incoming, None, "no operation, no incoming side");
        assert_eq!(calm.current.unwrap().subject, "main edit");

        git_fails(&root, &["merge", "topic"]);
        let sides = conflict_sides(&root, "tracked.txt").unwrap();
        let (current, incoming) = (sides.current.unwrap(), sides.incoming.unwrap());
        assert_eq!(
            (current.author.as_str(), current.subject.as_str()),
            ("Tester", "main edit")
        );
        assert_eq!(
            (incoming.author.as_str(), incoming.subject.as_str()),
            ("Linh", "topic edit")
        );
        assert!(incoming.time >= 1_000_000_000_000, "epoch milliseconds");
        assert!(conflict_sides(&root, "../outside").is_err());
    }

    #[test]
    fn changes_counts_staged_and_unstaged_lines_but_not_untracked() {
        let (_dir, root) = repository("changes-counts");
        fs::write(root.join("new.txt"), "a\nb\nc\n").unwrap();
        git_ok(&root, &["add", "new.txt"]);
        fs::write(root.join("tracked.txt"), "changed\nmore\n").unwrap();
        fs::write(root.join("loose.txt"), "x\n").unwrap();

        let view = changes(&root).unwrap();
        let counts = |entries: &[StatusEntry], path: &str| {
            let e = entries.iter().find(|e| e.path == path).unwrap();
            (e.added, e.removed)
        };
        assert_eq!(counts(&view.staged, "new.txt"), (Some(3), Some(0)));
        assert_eq!(counts(&view.unstaged, "tracked.txt"), (Some(2), Some(1)));
        assert_eq!(counts(&view.untracked, "loose.txt"), (None, None));
    }

    /// `git` with fixed author and committer dates, so log ordering is
    /// deterministic under skewed or equal timestamps.
    fn dated_git(root: &Path, args: &[&str], timestamp: u64) {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .env("GIT_AUTHOR_DATE", format!("@{timestamp} +0000"))
            .env("GIT_COMMITTER_DATE", format!("@{timestamp} +0000"))
            .output()
            .expect("git run");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn head(root: &Path) -> String {
        lossy(&git_ok(root, &["rev-parse", "HEAD"]))
            .trim_end_matches('\n')
            .to_owned()
    }

    /// Semantic snapshots of the index (`ls-files -s`), worktree state
    /// (porcelain status), and `refs/stash` — none may change under reads.
    fn snapshot(root: &Path) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        (
            git_ok(
                root,
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            ),
            git_ok(root, &["ls-files", "-s"]),
            worktrees::run(
                root,
                &["rev-parse", "--verify", "--quiet", "refs/stash"],
                None,
            )
            .unwrap()
            .stdout,
        )
    }

    fn find<'a>(entries: &'a [StatusEntry], path: &str) -> &'a StatusEntry {
        entries
            .iter()
            .find(|e| e.path == path)
            .unwrap_or_else(|| panic!("missing entry {path}: {entries:?}"))
    }

    #[cfg(unix)]
    #[test]
    fn status_groups_every_layer_and_preserves_unusual_names() {
        let (_t, root) = repository("status");
        // D: a file deleted through the index shows in the staged group.
        commit(&root, "deleted.txt", "gone\n");
        git_ok(&root, &["rm", "-q", "deleted.txt"]);
        // R then M: staged rename plus a worktree change on the new path.
        git_ok(&root, &["mv", "tracked.txt", "new name.txt"]);
        fs::write(root.join("new name.txt"), "tracked\nmore\n").unwrap();
        // A: staged add. M+M: second.txt staged then modified again.
        fs::write(root.join("added.txt"), "added\n").unwrap();
        fs::write(root.join("second.txt"), "second\nstaged\n").unwrap();
        git_ok(&root, &["add", "added.txt", "second.txt"]);
        fs::write(root.join("second.txt"), "second\nstaged\nunstaged\n").unwrap();
        // ?? entries with difficult names.
        for name in ["sp ace.txt", "new\nline.txt", "ñüñ.txt"] {
            fs::write(root.join(name), "u\n").unwrap();
        }

        let view = changes(&root).unwrap();
        assert_eq!(view.branch.as_deref(), Some("main"));
        assert_eq!(view.head.len(), 8);
        assert!(view.conflicts.is_empty());
        let rename = find(&view.staged, "new name.txt");
        assert_eq!(rename.status, "renamed");
        assert_eq!(rename.orig_path.as_deref(), Some("tracked.txt"));
        assert_eq!(find(&view.staged, "added.txt").status, "added");
        assert_eq!(find(&view.staged, "second.txt").status, "modified");
        assert_eq!(find(&view.staged, "deleted.txt").status, "deleted");
        assert_eq!(find(&view.unstaged, "second.txt").status, "modified");
        assert!(view.unstaged.iter().any(|e| e.path == "new name.txt"));
        let names: Vec<&str> = view.untracked.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, vec!["new\nline.txt", "sp ace.txt", "ñüñ.txt"]);
    }

    #[test]
    fn conflicts_form_their_own_group() {
        let (_t, root) = repository("conflict");
        conflicting_branches(&root);
        git_fails(&root, &["merge", "--no-edit", "side"]);

        let view = changes(&root).unwrap();
        assert_eq!(find(&view.conflicts, "f.txt").status, "both-modified");
        assert!(view.staged.is_empty());
        assert!(view.unstaged.is_empty());
        let patch = diff(&root, "conflict", Some("f.txt"), None).unwrap();
        assert_eq!(patch.label, "conflict");
        assert!(patch.patch.contains("<<<<<<<"));
    }

    #[test]
    fn parse_status_names_every_conflict_kind() {
        let view = parse_status(b"UU a\0AA b\0DU c\0UD d\0DD e\0AU f\0UA g\0");
        let kinds: Vec<(&str, &str)> = view
            .conflicts
            .iter()
            .map(|e| (e.path.as_str(), e.status))
            .collect();
        assert_eq!(
            kinds,
            [
                ("a", "both-modified"),
                ("b", "both-added"),
                ("c", "deleted-by-us"),
                ("d", "deleted-by-them"),
                ("e", "both-deleted"),
                ("f", "added-by-us"),
                ("g", "added-by-them"),
            ]
        );
        assert_eq!(view.operation, None);
        assert_eq!(view.merge_message, None);
    }

    /// Branches `main` and `side` diverge on the same file, then `side` is
    /// merged into `main` — the recipe every stopped-operation test shares.
    fn conflicting_branches(root: &Path) {
        fs::write(root.join("f.txt"), "base\n").unwrap();
        git_ok(root, &["add", "f.txt"]);
        git_ok(root, &["commit", "-qm", "base"]);
        git_ok(root, &["checkout", "-qb", "side"]);
        fs::write(root.join("f.txt"), "side\n").unwrap();
        git_ok(root, &["commit", "-qam", "side"]);
        git_ok(root, &["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git_ok(root, &["commit", "-qam", "main"]);
    }

    #[test]
    fn real_merge_conflicts_report_kinds() {
        let (_t, root) = repository("merge-kinds");
        // `f.txt` diverges on both sides; `dropped.txt` is deleted on main
        // and edited on side.
        fs::write(root.join("f.txt"), "base\n").unwrap();
        fs::write(root.join("dropped.txt"), "base\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "base"]);
        git_ok(&root, &["checkout", "-qb", "side"]);
        fs::write(root.join("f.txt"), "side\n").unwrap();
        fs::write(root.join("dropped.txt"), "side\n").unwrap();
        git_ok(&root, &["commit", "-qam", "side"]);
        git_ok(&root, &["checkout", "-q", "main"]);
        fs::write(root.join("f.txt"), "main\n").unwrap();
        git_ok(&root, &["rm", "-q", "dropped.txt"]);
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "main"]);
        git_fails(&root, &["merge", "--no-edit", "side"]);

        let view = changes(&root).unwrap();
        assert_eq!(find(&view.conflicts, "f.txt").status, "both-modified");
        // main deleted the file; the merged-in side modified it (DU).
        assert_eq!(find(&view.conflicts, "dropped.txt").status, "deleted-by-us");
    }

    #[test]
    fn changes_reports_operation_and_merge_message() {
        let (_t, root) = repository("merge-state");
        conflicting_branches(&root);
        git_fails(&root, &["merge", "--no-edit", "side"]);

        let view = changes(&root).unwrap();
        assert_eq!(view.operation, Some("merge"));
        assert_eq!(operation_of(&root).unwrap(), Some("merge"));
        let message = view.merge_message.expect("a stopped merge has MERGE_MSG");
        assert!(message.starts_with("Merge branch"), "{message}");
        assert!(!message.contains('#'));

        git_ok(&root, &["merge", "--abort"]);
        let view = changes(&root).unwrap();
        assert_eq!(view.operation, None);
        assert_eq!(view.merge_message, None);
    }

    #[test]
    fn changes_reports_rebase_and_cherry_pick() {
        let (_t, root) = repository("op-state");
        conflicting_branches(&root);

        // Replaying main's edit on top of side conflicts and leaves
        // `rebase-merge/` behind.
        git_fails(&root, &["rebase", "side"]);
        let view = changes(&root).unwrap();
        assert_eq!(view.operation, Some("rebase"));
        assert_eq!(view.merge_message, None);
        git_ok(&root, &["rebase", "--abort"]);
        assert_eq!(changes(&root).unwrap().operation, None);

        // Cherry-picking side's conflicting edit stops the same way.
        git_fails(&root, &["cherry-pick", "side"]);
        let view = changes(&root).unwrap();
        assert_eq!(view.operation, Some("cherry-pick"));
        assert_eq!(view.merge_message, None);
        git_ok(&root, &["cherry-pick", "--abort"]);
        assert_eq!(changes(&root).unwrap().operation, None);
    }

    #[test]
    fn operation_is_found_in_a_linked_worktree() {
        let (_t, root) = repository("linked-op");
        conflicting_branches(&root);
        let linked_dir = TempDir::new("linked-op-wt");
        git_ok(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                "linked",
                linked_dir.path().to_str().unwrap(),
            ],
        );
        let linked = linked_dir.path().canonicalize().unwrap();
        git_fails(&linked, &["merge", "--no-edit", "side"]);

        assert_eq!(changes(&linked).unwrap().operation, Some("merge"));
        assert_eq!(operation_of(&linked).unwrap(), Some("merge"));
    }

    #[test]
    fn clean_merge_message_drops_comment_lines() {
        assert_eq!(
            clean_merge_message("Merge branch 'x'\n\n# Conflicts:\n#\tf\n").as_deref(),
            Some("Merge branch 'x'")
        );
        assert_eq!(clean_merge_message("# only\n"), None);
        assert_eq!(clean_merge_message(""), None);
    }

    #[test]
    fn diffs_stay_inside_their_layer() {
        let (_t, root) = repository("layers");
        fs::write(root.join("tracked.txt"), "tracked\nstaged\n").unwrap();
        git_ok(&root, &["add", "tracked.txt"]);
        fs::write(root.join("tracked.txt"), "tracked\nstaged\nunstaged\n").unwrap();
        fs::write(root.join("fresh.txt"), "new\n").unwrap();

        let staged = diff(&root, "staged", Some("tracked.txt"), None).unwrap();
        assert_eq!(staged.label, "HEAD → index");
        assert!(staged.patch.contains("+staged") && !staged.patch.contains("+unstaged"));
        let unstaged = diff(&root, "unstaged", Some("tracked.txt"), None).unwrap();
        assert_eq!(unstaged.label, "index → working tree");
        assert!(unstaged.patch.contains("+unstaged") && !unstaged.patch.contains("+staged"));
        let untracked = diff(&root, "untracked", Some("fresh.txt"), None).unwrap();
        assert_eq!(untracked.label, "new untracked file");
        assert!(untracked.patch.contains("new file mode"));

        // A diff above 1 MiB reports the explicit truncated flag.
        fs::write(root.join("huge.txt"), "x".repeat(CAP + 4096)).unwrap();
        git_ok(&root, &["add", "huge.txt"]);
        let huge = diff(&root, "staged", Some("huge.txt"), None).unwrap();
        assert!(huge.truncated);
        assert!(huge.patch.len() <= CAP);

        fs::write(root.join("huge-untracked.txt"), "y".repeat(CAP + 4096)).unwrap();
        let huge = diff(&root, "untracked", Some("huge-untracked.txt"), None).unwrap();
        assert!(huge.truncated);
        assert!(huge.patch.len() <= CAP);
    }

    #[test]
    fn commit_layer_shows_the_whole_commit_patch() {
        let (_t, root) = repository("commitlayer");
        commit(&root, "topic.txt", "topic\n");
        let oid = head(&root);
        let view = diff(&root, "commit", None, Some(&oid)).unwrap();
        assert_eq!(view.label, format!("commit {}", &oid[..8]));
        assert_eq!(find(&view.files, "topic.txt").status, "added");
        assert!(view.patch.contains("+topic"));
        // Root commit uses the empty tree.
        let root_oid = lossy(&git_ok(&root, &["rev-list", "--max-parents=0", "HEAD"]))
            .trim_end_matches('\n')
            .to_owned();
        let view = diff(&root, "commit", None, Some(&root_oid)).unwrap();
        assert!(!view.files.is_empty() && !view.patch.is_empty());
        // Identity is a full oid — refs and short names reject.
        assert!(diff(&root, "commit", None, Some("HEAD")).is_err());
        let absent = diff(&root, "commit", None, Some(&"f".repeat(40))).unwrap_err();
        assert_eq!(absent.code, Code::Daemon(ErrorCode::NotFound));
    }

    #[test]
    fn diff_inputs_are_validated() {
        let (_t, root) = repository("diffvalidate");
        assert!(object_id(&"a".repeat(64)).is_ok());
        for (layer, path) in [
            ("staged", None),
            ("unstaged", Some("../escape")),
            ("unstaged", Some("/absolute")),
            ("staged", Some(".git/config")),
        ] {
            assert!(diff(&root, layer, path, None).is_err(), "{layer} {path:?}");
        }
        assert!(diff(&root, "wat", Some("x"), None).is_err());
        assert!(diff(&root, "untracked", Some("nope.txt"), None).is_err());
    }

    #[test]
    fn history_lists_refs_parents_and_marks_head() {
        let (_t, root) = repository("history");
        commit(&root, "c.txt", "c\n");
        git_ok(&root, &["tag", "v1"]);
        git_ok(&root, &["branch", "side"]);
        git_ok(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        let oid = head(&root);

        let page = history(&root, 0, None, None).unwrap();
        assert_eq!(page.commits.len(), 2);
        assert_eq!(page.next_skip, None);
        let top = &page.commits[0];
        assert_eq!(top.id, oid);
        assert!(top.head);
        assert_eq!(top.parents.len(), 1);
        assert!(top.refs.contains(&"main".to_owned()));
        assert!(top.refs.contains(&"tag: v1".to_owned()));
        assert!(top.refs.contains(&"origin/main".to_owned()));
        assert_eq!(top.subject, "c");
        assert!(top.time > 0);
        let first = &page.commits[1];
        assert!(first.parents.is_empty() && !first.head);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_commit_graph_is_written_once_and_changes_no_page() {
        let (_t, root) = repository("commit-graph");
        for i in 0..5 {
            commit(&root, &format!("f{i}.txt"), "x\n");
        }
        let before = history(&root, 0, None, None).unwrap();
        let graph = root.join(".git/objects/info/commit-graph");
        assert!(!graph.exists(), "a quick page writes nothing");

        let common_dir = commit_graph_missing(&root).expect("no commit-graph yet");
        assert_eq!(common_dir, root.join(".git"));
        assert!(write_commit_graph(&root));
        assert!(graph.exists());
        assert_eq!(commit_graph_missing(&root), None, "nothing left to write");
        assert_eq!(history(&root, 0, None, None).unwrap(), before);
    }

    #[test]
    fn a_repository_that_turns_the_commit_graph_off_is_left_alone() {
        let (_t, root) = repository("commit-graph-off");
        git_ok(&root, &["config", "core.commitGraph", "false"]);
        assert_eq!(commit_graph_missing(&root), None);
    }

    #[test]
    fn history_pages_one_hundred_commits_and_empty_repos() {
        let (_t, root) = repository("pages");
        for i in 0..105 {
            git_ok(
                &root,
                &["commit", "-q", "--allow-empty", "-m", &format!("c{i}")],
            );
        }
        let page0 = history(&root, 0, None, None).unwrap();
        assert_eq!(page0.commits.len(), 100);
        assert_eq!(page0.next_skip, Some(100));
        let page1 = history(&root, 100, None, None).unwrap();
        // 105 new commits plus the init commit on the second page.
        assert_eq!(page1.commits.len(), 6);
        assert_eq!(page1.next_skip, None);

        // A refresh re-reads every listed row in one window; the next page
        // continues after it.
        let window = history_window(&root, 0, 103, None, None).unwrap();
        assert_eq!(window.commits.len(), 103);
        assert_eq!(window.next_skip, Some(103));
        assert_eq!(window.commits[..100], page0.commits[..]);
        let rest = history_window(&root, 103, 0, None, None).unwrap();
        assert_eq!(rest.commits.len(), 3);
        assert_eq!(rest.next_skip, None);

        let dir = TempDir::new("empty-history");
        let empty = dir.path().canonicalize().unwrap();
        git_ok(&empty, &["init", "-b", "main"]);
        let page = history(&empty, 0, None, None).unwrap();
        assert!(page.commits.is_empty() && page.next_skip.is_none() && page.empty_repo);
    }

    #[test]
    fn history_search_finds_commits_beyond_the_loaded_pages() {
        let (_t, root) = repository("history-search");
        for i in 0..150 {
            let subject = if i % 50 == 0 {
                format!("daemon change {i}")
            } else {
                format!("c{i}")
            };
            git_ok(&root, &["commit", "-q", "--allow-empty", "-m", &subject]);
        }
        let found = history_search(&root, "DAEMON change", None, None).unwrap();
        assert_eq!(found.ids.len(), 3, "matches outside page one count too");
        assert!(!found.truncated);
        // Same order as the list: newest first.
        let all = history_window(&root, 0, 1000, None, None).unwrap();
        let order: Vec<&str> = all
            .commits
            .iter()
            .filter(|c| c.subject.starts_with("daemon"))
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(found.ids, order);
        assert!(history_search(&root, "   ", None, None)
            .unwrap()
            .ids
            .is_empty());
        let by_hash = history_search(&root, &all.commits[120].id[..10], None, None).unwrap();
        assert_eq!(by_hash.ids, vec![all.commits[120].id.clone()]);
    }

    #[test]
    fn file_history_pages_one_hundred_file_commits_without_duplicates() {
        let (_t, root) = repository("file-pages");
        for i in 0..105 {
            fs::write(root.join("watched.txt"), format!("watched {i}\n")).unwrap();
            git_ok(&root, &["add", "watched.txt"]);
            git_ok(&root, &["commit", "-qm", &format!("watched {i}")]);
            // Interleave commits that do not touch the file.
            git_ok(
                &root,
                &["commit", "-q", "--allow-empty", "-m", &format!("noise {i}")],
            );
        }
        let page0 = history(&root, 0, None, Some("watched.txt")).unwrap();
        assert_eq!(page0.commits.len(), 100);
        assert_eq!(page0.next_skip, Some(100));
        assert!(page0
            .commits
            .iter()
            .all(|c| c.subject.starts_with("watched")));
        let page1 = history(&root, 100, None, Some("watched.txt")).unwrap();
        assert_eq!(page1.commits.len(), 5);
        assert_eq!(page1.next_skip, None);
        assert_eq!(page1.commits.last().unwrap().subject, "watched 0");
        assert!(
            !page0
                .commits
                .iter()
                .any(|c| page1.commits.iter().any(|p| p.id == c.id)),
            "pages never repeat a commit"
        );
    }

    #[test]
    fn file_history_follows_a_rename() {
        let (_t, root) = repository("file-rename");
        fs::write(root.join("old.txt"), "old\n").unwrap();
        git_ok(&root, &["add", "old.txt"]);
        git_ok(&root, &["commit", "-qm", "add old"]);
        git_ok(&root, &["mv", "old.txt", "new.txt"]);
        git_ok(&root, &["commit", "-qm", "rename"]);

        let page = history(&root, 0, None, Some("new.txt")).unwrap();
        let subjects: Vec<&str> = page.commits.iter().map(|c| c.subject.as_str()).collect();
        assert!(subjects.contains(&"rename"));
        assert!(
            subjects.contains(&"add old"),
            "rename following reaches the old name"
        );
    }

    #[test]
    fn file_history_treats_the_path_as_a_literal() {
        let (_t, root) = repository("file-literal");
        fs::write(root.join("file1.txt"), "one\n").unwrap();
        git_ok(&root, &["add", "file1.txt"]);
        git_ok(&root, &["commit", "-qm", "glob"]);
        fs::write(root.join("file[1].txt"), "literal\n").unwrap();
        git_ok(&root, &["--literal-pathspecs", "add", "file[1].txt"]);
        git_ok(&root, &["commit", "-qm", "literal"]);

        let page = history(&root, 0, None, Some("file[1].txt")).unwrap();
        assert_eq!(page.commits.len(), 1);
        assert_eq!(page.commits[0].subject, "literal");
    }

    #[test]
    fn file_history_validates_paths_and_unborn_head() {
        let (_t, root) = repository("file-validate");
        for bad in ["", ".", "../escape", "/abs", "dir/"] {
            assert!(
                history(&root, 0, None, Some(bad)).is_err(),
                "{bad:?} must be rejected"
            );
        }
        let missing = history(&root, 0, None, Some("nope.txt")).unwrap();
        assert!(missing.commits.is_empty() && !missing.empty_repo);

        let dir = TempDir::new("unborn-file-history");
        let empty = dir.path().canonicalize().unwrap();
        git_ok(&empty, &["init", "-b", "main"]);
        let page = history(&empty, 0, None, Some("a.txt")).unwrap();
        assert!(page.commits.is_empty() && page.empty_repo);
    }

    #[test]
    fn file_history_walks_only_the_selected_tip() {
        let (_t, root) = repository("file-tip");
        fs::write(root.join("only-main.txt"), "main\n").unwrap();
        git_ok(&root, &["add", "only-main.txt"]);
        git_ok(&root, &["commit", "-qm", "main file"]);
        git_ok(&root, &["checkout", "-qb", "side", "HEAD~1"]);

        let side = history(&root, 0, Some("refs/heads/side"), Some("only-main.txt")).unwrap();
        assert!(side.commits.is_empty(), "side never had the file");
        let main = history(&root, 0, Some("refs/heads/main"), Some("only-main.txt")).unwrap();
        assert_eq!(main.commits.len(), 1);
    }

    #[test]
    fn history_scoped_to_branch() {
        let (_t, root) = repository("branch-scope");
        git_ok(&root, &["checkout", "-qb", "side"]);
        commit(&root, "side.txt", "side\n");
        git_ok(&root, &["checkout", "-q", "main"]);
        commit(&root, "main.txt", "main\n");
        git_ok(
            &root,
            &["update-ref", "refs/remotes/origin/side", "refs/heads/side"],
        );
        let side_tip = lossy(&git_ok(&root, &["rev-parse", "refs/heads/side"]))
            .trim_end_matches('\n')
            .to_owned();
        let main_tip = head(&root);

        // Only commits reachable from the branch are listed; refs still
        // decorate every row and HEAD keeps marking the checkout tip.
        let page = history(&root, 0, Some("refs/heads/side"), None).unwrap();
        assert_eq!(page.commits.len(), 2);
        assert_eq!(page.commits[0].id, side_tip);
        assert!(!page.commits[0].head);
        assert!(page.commits[1].parents.is_empty());
        assert!(!page.commits.iter().any(|c| c.id == main_tip));

        // Remote-tracking refs scope the walk the same way.
        let remote = history(&root, 0, Some("refs/remotes/origin/side"), None).unwrap();
        assert_eq!(remote.commits.len(), 2);
        assert_eq!(remote.commits[0].id, side_tip);
    }

    #[test]
    fn history_rejects_unsafe_branch() {
        let (_t, root) = repository("branch-guard");
        git_ok(&root, &["tag", "v1"]);
        for branch in [
            "-x",
            "--all",
            "HEAD",
            "main",
            "refs/tags/v1",
            "refs/heads/missing",
            "refs/heads/",
            "refs/remotes/",
            "refs/heads/bad\0name",
            // Revision syntax is not a ref name even when it resolves to a commit.
            "refs/heads/main~1",
            "refs/heads/main^",
            "refs/heads/main^{tree}",
            "refs/heads/main@{0}",
            "refs/heads/main..refs/heads/main",
            "refs/heads/../tags/v1",
            "refs/heads/with space",
        ] {
            let error = history(&root, 0, Some(branch), None).unwrap_err();
            assert_eq!(
                error.code,
                Code::Daemon(ErrorCode::InvalidArgument),
                "branch {branch:?} must be rejected as invalid input"
            );
        }
    }

    /// Plain `git log` orders by commit date, so skewed or equal timestamps
    /// can emit a parent before the merge child that references it; the graph
    /// then leaves a dangling lane. History must keep every loaded parent
    /// after its child, on every page of both scopes.
    #[test]
    fn history_lists_children_before_their_parents() {
        let dir = TempDir::new("history-topo");
        let root = dir.path().canonicalize().unwrap();
        git_ok(&root, &["init", "-b", "main"]);
        git_ok(&root, &["config", "user.name", "Tester"]);
        git_ok(&root, &["config", "user.email", "tester@example.com"]);
        // The root and feature tip carry newer committer dates than the merge,
        // so date order emits parents before their children.
        dated_git(
            &root,
            &["commit", "-q", "--allow-empty", "-m", "init"],
            9_000_000_000,
        );
        git_ok(&root, &["checkout", "-qb", "feature"]);
        dated_git(
            &root,
            &["commit", "-q", "--allow-empty", "-m", "feature"],
            8_000_000_000,
        );
        git_ok(&root, &["checkout", "-q", "main"]);
        for i in 0..105 {
            dated_git(
                &root,
                &["commit", "-q", "--allow-empty", "-m", &format!("main {i}")],
                2_000 + i as u64,
            );
        }
        dated_git(&root, &["merge", "--no-edit", "feature"], 3_000);

        for branch in [None, Some("refs/heads/main")] {
            let mut commits = Vec::new();
            let mut skip = 0;
            loop {
                let page = history(&root, skip, branch, None).unwrap();
                let next = page.next_skip;
                commits.extend(page.commits);
                match next {
                    Some(next) => skip = next,
                    None => break,
                }
            }
            assert!(commits.len() as u64 > HISTORY_PAGE);
            let position: std::collections::HashMap<&str, usize> = commits
                .iter()
                .enumerate()
                .map(|(index, commit)| (commit.id.as_str(), index))
                .collect();
            for (index, commit) in commits.iter().enumerate() {
                for parent in &commit.parents {
                    if let Some(&parent_index) = position.get(parent.as_str()) {
                        assert!(
                            parent_index > index,
                            "{branch:?}: parent {parent} of {} is listed before its child",
                            commit.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn branches_lists_local_remote_and_current() {
        let (_t, root) = repository("branch-list");
        git_ok(&root, &["branch", "feature"]);
        git_ok(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git_ok(&root, &["update-ref", "refs/remotes/origin/dev", "HEAD"]);
        git_ok(
            &root,
            &[
                "update-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );

        let list = branches(&root).unwrap();
        let by_ref: std::collections::BTreeMap<_, _> = list
            .iter()
            .map(|branch| (branch.ref_name.as_str(), branch))
            .collect();
        assert_eq!(list.len(), 4);
        let main = by_ref["refs/heads/main"];
        assert_eq!(main.name, "main");
        assert!(!main.remote && main.current);
        let feature = by_ref["refs/heads/feature"];
        assert_eq!(feature.name, "feature");
        assert!(!feature.remote && !feature.current);
        let remote = by_ref["refs/remotes/origin/main"];
        assert_eq!(remote.name, "origin/main");
        assert!(remote.remote && !remote.current);
        assert!(by_ref.contains_key("refs/remotes/origin/dev"));
        // Remote HEAD aliases are not selectable branches.
        assert!(!list.iter().any(|b| b.ref_name.ends_with("/HEAD")));

        // A detached HEAD marks no branch as current.
        git_ok(&root, &["checkout", "-q", "--detach", "HEAD"]);
        assert!(branches(&root).unwrap().iter().all(|b| !b.current));
    }

    #[test]
    fn commit_detail_has_body_email_and_committer() {
        let (_t, root) = repository("commit-detail");
        fs::write(root.join("detail.txt"), "d\n").unwrap();
        git_ok(&root, &["add", "detail.txt"]);
        git_ok(
            &root,
            &[
                "-c",
                "user.name=Committer",
                "-c",
                "user.email=committer@example.com",
                "commit",
                "--author=Author <author@example.com>",
                "-qm",
                "subject line",
                "-m",
                "body line one",
                "-m",
                "body line two",
            ],
        );
        let oid = head(&root);
        let view = diff(&root, "commit", None, Some(&oid)).unwrap();
        let detail = view.detail.as_ref().expect("commit diffs carry detail");
        assert_eq!(detail.author_email, "author@example.com");
        assert_eq!(detail.committer, "Committer");
        assert_eq!(detail.committer_email, "committer@example.com");
        assert!(detail.body.contains("body line one"));
        assert!(detail.body.contains("body line two"));
        assert!(!detail.body.contains("subject line"));

        // File layers never carry commit detail.
        fs::write(root.join("detail.txt"), "d\nmore\n").unwrap();
        git_ok(&root, &["add", "detail.txt"]);
        let staged = diff(&root, "staged", Some("detail.txt"), None).unwrap();
        assert!(staged.detail.is_none());
    }

    #[test]
    fn numstat_counts_text_binary_rename_and_root() {
        let (_t, root) = repository("numstat");
        fs::write(root.join("tracked.txt"), "tracked\nmore\n").unwrap();
        fs::write(root.join("bin.dat"), [0x00u8, 0x9f, 0x41]).unwrap();
        git_ok(&root, &["mv", "second.txt", "renamed.txt"]);
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "change"]);
        let oid = head(&root);

        let view = diff(&root, "commit", None, Some(&oid)).unwrap();
        let tracked = find(&view.files, "tracked.txt");
        assert_eq!(tracked.added, Some(1));
        assert_eq!(tracked.removed, Some(0));
        let binary = find(&view.files, "bin.dat");
        assert_eq!(binary.status, "added");
        assert_eq!(binary.added, None);
        assert_eq!(binary.removed, None);
        // A rename reports its counts against the new path.
        let renamed = find(&view.files, "renamed.txt");
        assert_eq!(renamed.status, "renamed");
        assert_eq!(renamed.orig_path.as_deref(), Some("second.txt"));
        assert_eq!(renamed.added, Some(0));
        assert_eq!(renamed.removed, Some(0));

        // The root commit gets its counts from `diff-tree --root`.
        let root_oid = lossy(&git_ok(&root, &["rev-list", "--max-parents=0", "HEAD"]))
            .trim_end_matches('\n')
            .to_owned();
        let root_view = diff(&root, "commit", None, Some(&root_oid)).unwrap();
        let added = find(&root_view.files, "tracked.txt");
        assert_eq!(added.status, "added");
        assert_eq!(added.added, Some(1));
        assert_eq!(added.removed, Some(0));
    }

    #[test]
    fn a_commit_diff_can_be_scoped_to_one_path() {
        let (_t, root) = repository("commit-path");
        fs::write(root.join("tracked.txt"), "tracked\nmore\n").unwrap();
        fs::write(root.join("second.txt"), "second\nmore\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "change"]);
        let oid = head(&root);

        let view = diff(&root, "commit", Some("second.txt"), Some(&oid)).unwrap();
        assert_eq!(view.files.len(), 1);
        assert_eq!(view.files[0].path, "second.txt");
        assert!(view.patch.contains("b/second.txt"), "{}", view.patch);
        assert!(!view.patch.contains("b/tracked.txt"));
        assert!(view.detail.is_some());
    }

    #[test]
    fn file_list_returns_sorted_tracked_and_untracked_paths() {
        let (_t, root) = repository("file-list");
        fs::create_dir_all(root.join("a")).unwrap();
        commit(&root, "b.txt", "b\n");
        commit(&root, "a/z.txt", "z\n");
        commit(&root, "moved.txt", "original name\n");
        fs::rename(root.join("moved.txt"), root.join("renamed.txt")).unwrap();
        fs::write(root.join("loose.txt"), "l\n").unwrap();
        fs::create_dir_all(root.join("ignored")).unwrap();
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        fs::write(root.join("ignored/f.txt"), "i\n").unwrap();

        let paths = file_list(&root).unwrap();
        assert_eq!(
            paths,
            vec![
                ".gitignore",
                "a/z.txt",
                "b.txt",
                "loose.txt",
                "renamed.txt",
                "second.txt",
                "tracked.txt"
            ]
        );
    }

    #[test]
    fn folder_file_list_walks_the_filesystem_and_skips_git_and_heavy_dirs() {
        let dir = TempDir::new("folder-list");
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("child/.git")).unwrap();
        fs::write(root.join("child/.git/HEAD"), "ref\n").unwrap();
        fs::write(root.join("child/file.txt"), "x\n").unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join("a.txt"), "a\n").unwrap();
        fs::write(root.join(".env"), "K=1\n").unwrap();
        fs::create_dir_all(root.join("node_modules/dep")).unwrap();
        fs::write(root.join("node_modules/dep/index.js"), "x\n").unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join(".hidden/secret"), "x\n").unwrap();
        // A linked worktree's `.git` is a file, not a directory.
        fs::write(root.join(".git"), "gitdir: /tmp/elsewhere\n").unwrap();

        let (paths, truncated) = folder_file_list(&root).unwrap();
        assert!(!truncated);
        assert_eq!(
            paths,
            vec![".env", "a.txt", "child/file.txt", "src/main.rs"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn folder_file_list_lists_a_symlinked_directory_but_does_not_traverse_it() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new("folder-list-link");
        let root = dir.path().canonicalize().unwrap();
        let outside = TempDir::new("folder-list-outside");
        fs::write(outside.path().join("secret.txt"), "x\n").unwrap();
        symlink(outside.path(), root.join("link")).unwrap();
        fs::write(root.join("real.txt"), "x\n").unwrap();

        let (paths, _) = folder_file_list(&root).unwrap();
        assert_eq!(paths, vec!["link", "real.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn folder_file_list_reports_an_unreadable_root_and_skips_an_unreadable_subdir() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("folder-list-perm");
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("locked")).unwrap();
        fs::write(root.join("locked/file.txt"), "x\n").unwrap();
        fs::write(root.join("ok.txt"), "x\n").unwrap();
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let (paths, _) = folder_file_list(&root).unwrap();
        assert_eq!(paths, vec!["ok.txt"]);
        fs::set_permissions(root.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();

        fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
        let error = folder_file_list(&root).unwrap_err();
        assert!(
            error.message.contains("cannot read the folder"),
            "{}",
            error.message
        );
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn folder_file_list_caps_at_twenty_thousand_files() {
        let dir = TempDir::new("folder-list-cap");
        let root = dir.path().canonicalize().unwrap();
        for index in 0..20_001 {
            fs::write(root.join(format!("f{index:05}.txt")), "").unwrap();
        }
        let (paths, truncated) = folder_file_list(&root).unwrap();
        assert_eq!(paths.len(), 20_000);
        assert!(truncated);
    }

    #[test]
    fn ignored_list_names_ignored_files_and_collapsed_dirs_and_git() {
        let (_t, root) = repository("ignored-list");
        fs::create_dir_all(root.join("ignored/deep")).unwrap();
        fs::write(root.join("ignored/deep/f.txt"), "i\n").unwrap();
        fs::write(root.join(".gitignore"), "ignored/\n.env\n").unwrap();
        git_ok(&root, &["add", ".gitignore"]);
        fs::write(root.join(".env"), "K=1\n").unwrap();
        fs::write(root.join("loose.txt"), "l\n").unwrap();

        assert_eq!(
            ignored_list(&root).unwrap(),
            vec![".env", ".git/", "ignored/"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn tree_lists_one_level_and_excludes_git_but_keeps_ignored() {
        let (_t, root) = repository("tree");
        fs::create_dir_all(root.join("sub/mix")).unwrap();
        commit(&root, "sub/mix/tracked.txt", "t\n");
        fs::create_dir_all(root.join("sub/untir")).unwrap();
        fs::write(root.join("sub/mix/unt.txt"), "u\n").unwrap();
        fs::write(root.join("sub/untir/f.txt"), "u\n").unwrap();
        fs::create_dir_all(root.join("ignored")).unwrap();
        fs::write(root.join(".gitignore"), "ignored/\n").unwrap();
        git_ok(&root, &["add", ".gitignore"]);
        fs::write(root.join("ignored/f.txt"), "i\n").unwrap();
        fs::write(root.join("loose.txt"), "l\n").unwrap();

        let top = tree(&root, "").unwrap();
        let dirs: Vec<&str> = top
            .entries
            .iter()
            .filter(|e| e.kind == "dir")
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(dirs, vec!["ignored", "sub"]);
        let flags: Vec<(&str, bool)> = top
            .entries
            .iter()
            .filter(|e| e.kind == "dir")
            .map(|e| (e.name.as_str(), e.ignored))
            .collect();
        assert_eq!(flags, vec![("ignored", true), ("sub", false)]);
        let files: Vec<&str> = top
            .entries
            .iter()
            .filter(|e| e.kind == "file")
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            files,
            vec![".gitignore", "loose.txt", "second.txt", "tracked.txt"]
        );
        assert!(!top.entries.iter().any(|e| e.name == ".git"));

        let sub = tree(&root, "sub").unwrap();
        let names: Vec<(&str, &str)> = sub
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect();
        assert_eq!(names, vec![("mix", "dir"), ("untir", "dir")]);
        let mix = tree(&root, "sub/mix").unwrap();
        let names: Vec<&str> = mix.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["tracked.txt", "unt.txt"]);

        assert!(tree(&root, "../escape").is_err());
        assert!(tree(&root, "/absolute").is_err());
        assert!(tree(&root, ".git").is_err());
        assert!(tree(&root, "missing").is_err());
        assert!(tree(&root, "tracked.txt").unwrap().entries.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn tree_treats_glob_characters_in_paths_literally() {
        let (_t, root) = repository("tree-glob-path");
        fs::create_dir_all(root.join("folder[1]")).unwrap();
        fs::write(root.join("folder[1]/file*.txt"), "visible\n").unwrap();

        let root_entries = tree(&root, "").unwrap();
        assert!(root_entries
            .entries
            .iter()
            .any(|entry| entry.name == "folder[1]" && entry.kind == "dir"));
        let nested = tree(&root, "folder[1]").unwrap();
        assert_eq!(nested.entries.len(), 1);
        assert_eq!(nested.entries[0].name, "file*.txt");
    }

    #[test]
    fn file_previews_are_bounded_and_flag_fallbacks() {
        let (_t, root) = repository("files");
        commit(&root, "text.txt", "hello\nworld\n");
        let view = file(&root, "text.txt").unwrap();
        assert_eq!(view.kind, "text");
        assert_eq!(view.text.as_deref(), Some("hello\nworld\n"));
        assert!(!view.truncated && view.size == 12);

        fs::write(root.join("big.txt"), "a".repeat(CAP + 64)).unwrap();
        let view = file(&root, "big.txt").unwrap();
        assert!(view.kind == "text" && view.truncated);
        assert_eq!(view.text.unwrap().len(), CAP);

        fs::write(root.join("bin.dat"), [0x00u8, 0x9f, 0x41]).unwrap();
        let view = file(&root, "bin.dat").unwrap();
        assert!(view.kind == "binary" && view.text.is_none());
        fs::write(root.join("enc.dat"), [0xFFu8, 0xFE, 0x41]).unwrap();
        assert_eq!(file(&root, "enc.dat").unwrap().kind, "nonutf8");
        assert_eq!(file(&root, "gone.txt").unwrap().kind, "missing");
        assert_eq!(
            file(&root, ".").unwrap_err().code,
            Code::Daemon(ErrorCode::InvalidArgument)
        );
        fs::create_dir_all(root.join("adir")).unwrap();
        assert_eq!(file(&root, "adir").unwrap().kind, "unreadable");

        for bad in [
            "../x",
            "/etc/passwd",
            ".git/config",
            "nested/.git/config",
            "",
        ] {
            assert!(file(&root, bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn file_and_tree_reject_symlink_escapes() {
        let (_t, root) = repository("escapes");
        let outside = TempDir::new("escape-target");
        fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("link.txt"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("linkdir")).unwrap();
        assert!(file(&root, "link.txt").is_err());
        assert!(tree(&root, "linkdir").is_err());
        assert!(diff(&root, "untracked", Some("link.txt"), None).is_err());
        // A symlink that stays inside the checkout is readable.
        fs::write(root.join("real.txt"), "inside\n").unwrap();
        std::os::unix::fs::symlink("real.txt", root.join("inner.txt")).unwrap();
        assert_eq!(file(&root, "inner.txt").unwrap().kind, "text");
    }

    #[test]
    fn stash_stack_is_repository_wide_and_patches_include_untracked() {
        let (_t, root) = repository("stash");
        let linked_dir = TempDir::new("stash-linked");
        git_ok(
            &root,
            &[
                "worktree",
                "add",
                "-b",
                "linked",
                linked_dir.path().to_str().unwrap(),
            ],
        );
        let linked = linked_dir.path().canonicalize().unwrap();
        fs::write(root.join("tracked.txt"), "tracked\nstash change\n").unwrap();
        fs::write(root.join("loose.txt"), "untracked stash file\n").unwrap();
        git_ok(&root, &["stash", "push", "-u", "-m", "save it"]);

        let list = stashes(&root).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].index, 0);
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert_eq!(list[0].message, "save it");
        // The same stack is visible from the linked worktree.
        let shared = stashes(&linked).unwrap();
        assert_eq!(shared[0].id, list[0].id);

        let view = stash_diff(&linked, &list[0].id).unwrap();
        assert_eq!(view.label, "stash@{0}");
        assert!(!view.truncated);
        assert_eq!(find(&view.files, "tracked.txt").status, "modified");
        assert_eq!(find(&view.files, "loose.txt").status, "added");
        assert!(view.patch.contains("+stash change"));
        assert!(view.patch.contains("+untracked stash file"));

        assert!(stash_diff(&root, "stash@{0}").is_err());
        let missing = stash_diff(&root, &"e".repeat(40)).unwrap_err();
        assert_eq!(missing.code, Code::Daemon(ErrorCode::NotFound));
        assert!(stashes(&root).unwrap().len() == 1);
        // Stash commits are never surfaced in History: `refs/stash` is not a
        // branch, remote-tracking ref, or tag.
        let page = history(&root, 0, None, None).unwrap();
        assert!(!page.commits.iter().any(|c| c.id == list[0].id));
    }

    #[test]
    fn reads_leave_the_index_worktree_and_stash_untouched() {
        let (_t, root) = repository("readonly");
        fs::write(root.join("tracked.txt"), "tracked\nstash me\n").unwrap();
        fs::write(root.join("stashed-loose.txt"), "loose\n").unwrap();
        git_ok(&root, &["stash", "push", "-u", "-m", "s"]);
        // Dirty every layer again after the stash so each read has content.
        fs::write(root.join("second.txt"), "second\nstaged\n").unwrap();
        git_ok(&root, &["add", "second.txt"]);
        fs::write(root.join("second.txt"), "second\nstaged\nunstaged\n").unwrap();
        fs::write(root.join("loose.txt"), "loose\n").unwrap();

        let before = snapshot(&root);
        changes(&root).unwrap();
        diff(&root, "staged", Some("second.txt"), None).unwrap();
        diff(&root, "unstaged", Some("second.txt"), None).unwrap();
        diff(&root, "untracked", Some("loose.txt"), None).unwrap();
        diff(&root, "commit", None, Some(&head(&root))).unwrap();
        history(&root, 0, None, None).unwrap();
        tree(&root, "").unwrap();
        search(&root, "second").unwrap();
        file(&root, "second.txt").unwrap();
        let stack = stashes(&root).unwrap();
        stash_diff(&root, &stack[0].id).unwrap();
        blame(&root, "second.txt").unwrap();
        assert_eq!(before, snapshot(&root));
    }

    #[test]
    fn blame_attributes_each_line_to_its_last_author() {
        let (_t, root) = repository("blame");
        fs::write(root.join("tracked.txt"), "one\ntwo\nthree\n").unwrap();
        git_ok(&root, &["add", "tracked.txt"]);
        git_ok(&root, &["commit", "-qm", "first"]);
        // A second author touches only the middle line.
        git_ok(&root, &["config", "user.name", "Second"]);
        git_ok(&root, &["config", "user.email", "second@example.com"]);
        fs::write(root.join("tracked.txt"), "one\ntwo changed\nthree\n").unwrap();
        git_ok(&root, &["add", "tracked.txt"]);
        git_ok(&root, &["commit", "-qm", "second"]);

        let view = blame(&root, "tracked.txt").unwrap();
        assert_eq!(view.path, "tracked.txt");
        assert_eq!(view.lines.len(), 3);
        assert_eq!(
            view.lines
                .iter()
                .map(|l| (l.line, l.author.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "Tester"), (2, "Second"), (3, "Tester")]
        );
        assert!(view.lines.iter().all(|l| !l.uncommitted));
        assert!(view.lines.iter().all(|l| l.time > 1_600_000_000_000));
        assert_eq!(view.lines[1].commit, head(&root));
    }

    #[test]
    fn blame_marks_uncommitted_lines_and_rejects_unknown_paths() {
        let (_t, root) = repository("blame-uncommitted");
        // A change that was never committed is attributed to nobody.
        fs::write(root.join("tracked.txt"), "tracked\nchanged\n").unwrap();
        let view = blame(&root, "tracked.txt").unwrap();
        assert!(view.lines[1].uncommitted);
        assert_eq!(view.lines[1].author, "Not Committed Yet");
        // A path outside the checkout never reaches Git.
        assert!(blame(&root, "../escape.txt").is_err());
        assert!(blame(&root, "missing.txt").is_err());
    }

    #[test]
    fn line_changes_classify_added_modified_and_deleted_spans() {
        let (_t, root) = repository("line-changes");
        fs::write(root.join("tracked.txt"), "a\nb\nc\nd\ne\nf\n").unwrap();
        git_ok(&root, &["add", "tracked.txt"]);
        git_ok(&root, &["commit", "-qm", "base"]);
        // Modify b, delete d, add a line after f.
        fs::write(root.join("tracked.txt"), "a\nB\nc\ne\nf\nnew\n").unwrap();
        let spans: Vec<_> = line_changes(&root, "tracked.txt")
            .unwrap()
            .iter()
            .map(|c| (c.start, c.count, c.kind))
            .collect();
        assert_eq!(
            spans,
            vec![(2, 1, "modified"), (4, 0, "deleted"), (6, 1, "added")]
        );
        // Staged changes still count: the baseline is HEAD, not the index.
        git_ok(&root, &["add", "tracked.txt"]);
        assert_eq!(line_changes(&root, "tracked.txt").unwrap().len(), 3);
        // An untracked file has no baseline, and an escaping path never runs.
        fs::write(root.join("new.txt"), "x\n").unwrap();
        assert!(line_changes(&root, "new.txt").unwrap().is_empty());
        assert!(line_changes(&root, "../escape.txt").is_err());
    }

    #[test]
    fn head_text_is_the_committed_text_or_nothing() {
        let (_t, root) = repository("head-text");
        // The stored blob, whatever `core.autocrlf` says (Windows runners set it).
        git_ok(&root, &["config", "core.autocrlf", "true"]);
        // A file whose checkout rewrites it has no baseline, and its filter
        // never runs (it would sleep for 20 s).
        git_ok(&root, &["config", "filter.slow.smudge", "sleep 20; cat"]);
        git_ok(&root, &["config", "filter.slow.clean", "cat"]);
        // A command longer than the lookup's output cap still counts.
        let long = format!("cat #{}", "x".repeat(8192));
        git_ok(&root, &["config", "filter.unset.smudge", &long]);
        fs::write(
            root.join(".gitattributes"),
            "*.slow filter=slow\n*.id ident\n*.named filter=unset\n",
        )
        .unwrap();
        fs::write(root.join("f.slow"), "x\n").unwrap();
        fs::write(root.join("f.id"), "$Id$\n").unwrap();
        fs::write(root.join("f.named"), "x\n").unwrap();
        git_ok(
            &root,
            &["add", ".gitattributes", "f.slow", "f.id", "f.named"],
        );
        git_ok(&root, &["commit", "-qm", "rewritten"]);
        let started = std::time::Instant::now();
        assert_eq!(head_text(&root, "f.slow").unwrap(), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(head_text(&root, "f.id").unwrap(), None);
        // `filter=unset` prints like `-filter`, but its driver is configured.
        assert_eq!(head_text(&root, "f.named").unwrap(), None);
        fs::write(root.join("tracked.txt"), "a\nb\n").unwrap();
        git_ok(&root, &["add", "tracked.txt"]);
        git_ok(&root, &["commit", "-qm", "base"]);
        fs::write(root.join("tracked.txt"), "a\nB\nc\n").unwrap();
        assert_eq!(
            head_text(&root, "tracked.txt").unwrap().as_deref(),
            Some("a\nb\n")
        );
        // No baseline: an untracked file, or a binary one.
        fs::write(root.join("new.txt"), "x\n").unwrap();
        assert_eq!(head_text(&root, "new.txt").unwrap(), None);
        fs::write(root.join("bin.dat"), b"a\0b").unwrap();
        git_ok(&root, &["add", "bin.dat"]);
        git_ok(&root, &["commit", "-qm", "bin"]);
        assert_eq!(head_text(&root, "bin.dat").unwrap(), None);
        assert!(head_text(&root, "../escape.txt").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn head_text_keeps_a_backslash_in_a_unix_filename() {
        let (_t, root) = repository("head-text-backslash");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/b.txt"), "slash\n").unwrap();
        fs::write(root.join("a\\b.txt"), "backslash\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "base"]);
        assert_eq!(
            head_text(&root, "a\\b.txt").unwrap().as_deref(),
            Some("backslash\n")
        );
    }

    #[test]
    fn a_deletion_at_the_top_marks_line_one() {
        let spans = parse_line_changes("@@ -1,2 +0,0 @@\n-a\n-b\n");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            (spans[0].start, spans[0].count, spans[0].kind),
            (1, 0, "deleted")
        );
    }

    #[test]
    fn search_includes_untracked_text_and_skips_ignored_and_binary_files() {
        let (_t, root) = repository("search-scope");
        fs::write(root.join("tracked.txt"), "needle\n").unwrap();
        fs::write(root.join("untracked.txt"), "needle\n").unwrap();
        fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(root.join("ignored.txt"), "needle\n").unwrap();
        fs::write(root.join("binary.bin"), b"needle\0binary").unwrap();

        let mut paths: Vec<_> = search(&root, "needle")
            .unwrap()
            .matches
            .into_iter()
            .map(|matched| matched.path)
            .collect();
        paths.sort();
        assert_eq!(paths, ["tracked.txt", "untracked.txt"]);
    }

    #[test]
    fn search_is_fixed_string_and_smart_case_and_no_matches_are_empty() {
        let (_t, root) = repository("search-literals");
        fs::write(root.join("cases.txt"), "Foo\nfoo\na.b*\n-n\n").unwrap();
        git_ok(&root, &["add", "cases.txt"]);

        let uppercase = search(&root, "Foo").unwrap();
        assert_eq!(
            uppercase.matches.iter().map(|m| m.line).collect::<Vec<_>>(),
            [1]
        );
        let lowercase = search(&root, "foo").unwrap();
        assert_eq!(
            lowercase.matches.iter().map(|m| m.line).collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(search(&root, "a.b*").unwrap().matches[0].text, "a.b*");
        assert_eq!(search(&root, "-n").unwrap().matches[0].text, "-n");
        assert!(search(&root, "no such text").unwrap().matches.is_empty());
        assert!(search(&root, "  \t ").is_err());
        assert!(search(&root, "bad\0query").is_err());
    }

    #[test]
    fn search_caps_matches_previews_and_output() {
        let (_t, root) = repository("search-caps");
        let lines = (0..600).map(|_| "needle").collect::<Vec<_>>().join("\n");
        fs::write(root.join("many.txt"), lines).unwrap();
        let many = search(&root, "needle").unwrap();
        assert_eq!(many.matches.len(), SEARCH_MATCH_CAP);
        assert!(many.truncated);

        fs::write(
            root.join("many.txt"),
            format!("needle{}\n", "x".repeat(1_000)),
        )
        .unwrap();
        let preview = search(&root, "needle").unwrap();
        assert_eq!(
            preview.matches[0].text.chars().count(),
            SEARCH_PREVIEW_CHARS
        );
        assert!(!preview.truncated);

        fs::write(
            root.join("many.txt"),
            format!("needle{}\n", "x".repeat(300 * 1024)),
        )
        .unwrap();
        let bounded = search(&root, "needle").unwrap();
        assert!(bounded.truncated);
        assert_eq!(bounded.matches.len(), 1);
        assert_eq!(
            bounded.matches[0].text.chars().count(),
            SEARCH_PREVIEW_CHARS
        );
    }

    #[test]
    fn non_git_checkouts_are_rejected() {
        let plain = TempDir::new("not-git");
        assert!(repo_checkout(&plain.path().canonicalize().unwrap()).is_err());
        // A directory inside a repo is a checkout path but not its root.
        let (_t, root) = repository("subdir");
        fs::create_dir_all(root.join("sub")).unwrap();
        assert!(repo_checkout(&root.join("sub").canonicalize().unwrap()).is_err());
        // A bare repository has no worktree.
        let bare = TempDir::new("bare");
        let bare_root = bare.path().canonicalize().unwrap();
        git_ok(&bare_root, &["init", "--bare", "-b", "main"]);
        assert!(repo_checkout(&bare_root).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn ahead_is_none_without_upstream_and_counts_unpushed_commits() {
        let (_t, root) = repository("ahead");
        // No remote and no upstream yet.
        assert_eq!(changes(&root).unwrap().ahead, None);
        let remote_dir = TempDir::new("ahead-remote");
        let bare = remote_dir.path().canonicalize().unwrap();
        git_ok(&bare, &["init", "--bare", "-b", "main"]);
        git_ok(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_ok(&root, &["push", "-qu", "origin", "HEAD"]);
        assert_eq!(changes(&root).unwrap().ahead, Some(0));
        commit(&root, "one.txt", "1\n");
        commit(&root, "two.txt", "2\n");
        assert_eq!(changes(&root).unwrap().ahead, Some(2));
        // An unborn branch has no HEAD to count from.
        let dir = TempDir::new("ahead-unborn");
        let unborn = dir.path().canonicalize().unwrap();
        git_ok(&unborn, &["init", "-b", "main"]);
        assert_eq!(changes(&unborn).unwrap().ahead, None);
    }

    #[cfg(unix)]
    #[test]
    fn rename_path_renames_in_place_and_refuses_the_rest() {
        let dir = TempDir::new("rename-path");
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.txt"), "a").unwrap();
        fs::write(root.join("src/b.txt"), "b").unwrap();
        let rename =
            |path: &str, name: &str| relocate_entry(&root, path, PathChange::Rename(name), []);
        assert_eq!(rename("src/a.txt", "c.txt").unwrap(), "src/c.txt");
        assert!(root.join("src/c.txt").is_file() && !root.join("src/a.txt").exists());
        assert_eq!(rename("src", "lib").unwrap(), "lib", "a folder renames too");
        assert!(root.join("lib/c.txt").is_file());
        assert_eq!(
            rename("lib/c.txt", "C.txt").unwrap(),
            "lib/C.txt",
            "case only"
        );
        for bad in ["", "  ", ".", "..", ".git", "x/y", "a\\b", "b.txt"] {
            assert!(rename("lib/C.txt", bad).is_err(), "{bad:?}");
        }
        assert!(rename("../x", "y").is_err());
        assert!(rename("lib/missing", "y").is_err());
        assert!(rename(".git/HEAD", "y").is_err());
    }

    #[test]
    fn relocate_refuses_to_replace_a_distinct_case_match() {
        let dir = TempDir::new("rename-case");
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("one"), "original").unwrap();
        let upper = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join("ONE"));
        if let Ok(mut upper) = upper {
            upper.write_all(b"distinct").unwrap();
            assert!(relocate_entry(&root, "one", PathChange::Rename("ONE"), []).is_err());
            assert_eq!(fs::read_to_string(root.join("one")).unwrap(), "original");
            assert_eq!(fs::read_to_string(root.join("ONE")).unwrap(), "distinct");
        } else {
            assert_eq!(upper.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
            relocate_entry(&root, "one", PathChange::Rename("ONE"), []).unwrap();
            assert_eq!(
                fs::read_dir(&root)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .file_name(),
                "ONE"
            );
        }
    }

    #[test]
    fn relocate_moves_entries_without_overwriting_or_moving_registered_roots() {
        let checkout = TempDir::new("move-path");
        let outside = TempDir::new("move-outside");
        let root = checkout.path().canonicalize().unwrap();
        let target = root.join("target");
        let protected = root.join("src/repo");
        fs::create_dir_all(&protected).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(root.join("src/file"), "source").unwrap();
        fs::write(target.join("file"), "destination").unwrap();
        let move_to = |source: &str, to: &Path| {
            relocate_entry(&root, source, PathChange::MoveTo(to), [protected.as_path()])
        };
        for (source, to) in [
            ("src/file", target.as_path()),
            ("src/file", outside.path()),
            ("src", target.as_path()),
            ("src/repo", target.as_path()),
            ("src", protected.as_path()),
            ("target", target.as_path()),
        ] {
            assert!(move_to(source, to).is_err(), "{source} -> {to:?}");
        }
        assert!(relocate_entry(
            &root,
            "src",
            PathChange::Rename("new"),
            [protected.as_path()]
        )
        .is_err());
        assert_eq!(
            fs::read_to_string(target.join("file")).unwrap(),
            "destination"
        );
        assert_eq!(fs::read_to_string(root.join("src/file")).unwrap(), "source");

        let dir = root.join("dir");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("nested"), "folder contents").unwrap();
        assert_eq!(move_to("dir", &target).unwrap(), "target/dir");
        assert_eq!(move_to("src/file", &root).unwrap(), "file");
        assert_eq!(
            fs::read_to_string(target.join("dir/nested")).unwrap(),
            "folder contents"
        );
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "source");
        assert!(!dir.exists() && !root.join("src/file").exists());
        assert!(protected.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn relocate_refuses_symlink_destinations_outside_checkout_or_into_git() {
        use std::os::unix::fs::symlink;

        let checkout = TempDir::new("move-link");
        let outside = TempDir::new("move-link-outside");
        let root = checkout.path().canonicalize().unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join("file"), "keep").unwrap();
        symlink(outside.path(), root.join("outside")).unwrap();
        symlink(root.join(".git"), root.join("metadata")).unwrap();
        for dir in ["outside", "metadata"] {
            assert!(
                relocate_entry(&root, "file", PathChange::MoveTo(&root.join(dir)), []).is_err()
            );
        }
        assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "keep");
        assert!(!outside.path().join("file").exists());
        assert!(!root.join(".git/file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn ignored_children_lists_one_level_and_stays_in_the_checkout() {
        let dir = TempDir::new("ignored-children");
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("public/assets/deep")).unwrap();
        fs::write(root.join("public/assets/a.png"), "x").unwrap();
        fs::write(root.join("public/assets/deep/b.png"), "x").unwrap();
        assert_eq!(
            ignored_children(&root, "public/assets").unwrap(),
            vec!["public/assets/a.png", "public/assets/deep/"]
        );
        assert!(ignored_children(&root, "public/assets/a.png").is_err());
        assert!(ignored_children(&root, "../x").is_err());
        assert!(ignored_children(&root, "missing").is_err());
    }

    #[test]
    fn entry_path_names_an_existing_entry_inside_the_checkout_only() {
        let dir = TempDir::new("entry-path");
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("a")).unwrap();
        fs::write(root.join("a/f.txt"), "x").unwrap();
        assert_eq!(entry_path(&root, "a/f.txt").unwrap(), root.join("a/f.txt"));
        assert_eq!(entry_path(&root, "a").unwrap(), root.join("a"));
        for bad in ["", "../a", "/etc/hosts", ".git/HEAD", "a/missing"] {
            assert!(entry_path(&root, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn create_entry_makes_files_and_folders_without_overwriting() {
        let dir = TempDir::new("create-entry");
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "keep").unwrap();
        assert_eq!(
            create_entry(&root, "", "top.txt", false).unwrap(),
            "top.txt"
        );
        assert_eq!(
            create_entry(&root, "src", "b.rs", false).unwrap(),
            "src/b.rs"
        );
        assert_eq!(create_entry(&root, "src", "sub", true).unwrap(), "src/sub");
        assert!(root.join("top.txt").is_file() && root.join("src/sub").is_dir());
        assert_eq!(fs::read_to_string(root.join("src/b.rs")).unwrap(), "");
        for (dir, name) in [
            ("src", "a.rs"),
            ("src", "sub"),
            ("src", ""),
            ("src", "x//y"),
            ("src", "x/../y"),
            ("src", "a.rs/z"),
            ("src", ".git/z"),
            ("src", ".git"),
            ("src/a.rs", "z"),
            ("../x", "z"),
            ("missing", "z"),
            (".git", "z"),
        ] {
            assert!(
                create_entry(&root, dir, name, false).is_err(),
                "{dir:?} {name:?}"
            );
        }
        assert_eq!(fs::read_to_string(root.join("src/a.rs")).unwrap(), "keep");
        // A path makes the folders on the way, and reuses the ones there.
        assert_eq!(
            create_entry(&root, "src", "util/date/mod.rs", false).unwrap(),
            "src/util/date/mod.rs"
        );
        assert_eq!(
            create_entry(&root, "", "src/util/b.rs", false).unwrap(),
            "src/util/b.rs"
        );
        assert!(root.join("src/util/date/mod.rs").is_file());
        assert!(!root.join("src/x").exists(), "a refused path makes nothing");
    }

    #[test]
    fn copy_into_names_the_copy_freely_and_never_into_itself() {
        let dir = TempDir::new("copy-into");
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::write(root.join("src/a.rs"), "a").unwrap();
        fs::write(root.join("src/deep/b.rs"), "b").unwrap();
        fs::write(root.join(".env"), "x").unwrap();
        assert_eq!(
            copy_into(&root, &root.join("src/a.rs"), "src").unwrap(),
            "src/a copy.rs"
        );
        assert_eq!(
            copy_into(&root, &root.join("src/a.rs"), "src").unwrap(),
            "src/a copy 2.rs"
        );
        assert_eq!(
            copy_into(&root, &root.join("src/a.rs"), "").unwrap(),
            "a.rs"
        );
        assert_eq!(
            copy_into(&root, &root.join(".env"), "").unwrap(),
            ".env copy"
        );
        assert_eq!(
            copy_into(&root, &root.join("src/deep"), "").unwrap(),
            "deep"
        );
        assert_eq!(fs::read_to_string(root.join("deep/b.rs")).unwrap(), "b");
        assert!(copy_into(&root, &root.join("src"), "src/deep").is_err());
        assert!(copy_into(&root, &root.join("src/a.rs"), "../").is_err());
        assert!(copy_into(&root, &root.join("missing"), "").is_err());
        // A file from outside the checkout comes in the same way.
        let outside = TempDir::new("copy-into-outside");
        let photo = outside.path().join("photo.png");
        fs::write(&photo, "png").unwrap();
        assert_eq!(
            copy_into(&root, &photo, "src/deep").unwrap(),
            "src/deep/photo.png"
        );
    }

    #[test]
    fn status_reads_without_taking_the_index_lock() {
        assert_eq!(STATUS_ARGS[0], "--no-optional-locks");
        let (_dir, root) = repository("git-view-status-lock");
        let index = root.join(".git/index");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let tracked = root.join("tracked.txt");
        let text = fs::read_to_string(&tracked).unwrap();
        fs::write(&tracked, text).unwrap();
        let before = fs::read(&index).unwrap();
        status(&root).unwrap();
        assert_eq!(
            fs::read(&index).unwrap(),
            before,
            "status must not refresh the index"
        );
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .arg("status")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_ne!(
            fs::read(&index).unwrap(),
            before,
            "a plain status refreshes the index"
        );
    }
}
