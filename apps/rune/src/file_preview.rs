//! Read-only file tabs on their own row under the terminal tabs, independent
//! of terminal sessions and Editor drafts. A tab shows text, or the
//! image/video/audio the Editor's media pane shows, for a file the user
//! clicked in terminal output. Each tab belongs to the project (or the
//! workspace's loose terminals) whose terminal opened it and shows only there.
//! Visible tabs re-read their file when it changes on disk, and a file in a
//! registered Git checkout can show its changes against `HEAD`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use app_core::git_view::GitViewFile;
use rune::{El, GrowthSpec, PointerPress, Tx, col, el, row};
use rune_kit::diff::{DiffState, DiffView, FileDiff, LineKind};
use rune_kit::syntax::Highlight;
use rune_kit::{Kit, Menu, MenuItem, ScrollBar, context_menu};

use crate::editor::backend::{Job, PreviewCheckout, PreviewRead, Req};
use crate::editor::code::syntax_theme;
use crate::editor::media::{self, Media};
use crate::editor::navigation::{self, PendingNav};
use crate::editor::syntax;
use crate::theme::{self, Ink};
use crate::{State, View};

/// File tabs one project (or one workspace's loose terminals) keeps open. Each
/// holds up to 1 MiB of text with its line index, colours and diff, so the
/// count stays bounded; opening one more closes the one shown longest ago.
const MAX_TABS: usize = 8;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// How often the shown project's file tabs look for changes on disk.
pub const REFRESH_SECS: f64 = 3.0;

pub enum Content {
    Loading(u64),
    Ready(GitViewFile),
    Media(Media),
    Error(String),
}

/// What a text tab shows: the file, or its changes against `HEAD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    File,
    Changes,
}

/// A line's change against `HEAD`, drawn as a bar beside its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Added,
    Modified,
    /// Lines were removed just above this one.
    RemovedAbove,
}

/// Where a previewed file sits in a registered project: what Open in Editor,
/// Copy Relative Path and the Changes view need. A file elsewhere has none.
#[derive(Clone)]
pub struct Located {
    pub project_id: String,
    pub checkout: PathBuf,
    pub relative: String,
}

pub struct Tab {
    pub absolute: PathBuf,
    pub located: Option<Located>,
    pub content: Content,
    pub wrap: bool,
    pub line_starts: Vec<u32>,
    /// Coloured byte ranges of the whole text; empty for an unknown language.
    pub highlights: Vec<Highlight>,
    pub version: u64,
    /// The project (or workspace) the tab belongs to; see [`scope`].
    pub scope: String,
    /// When the tab was last shown, on the preview clock: the oldest closes
    /// first when a project has too many.
    viewed: u64,
    /// The file changed on disk since the tab was last shown.
    pub changed: bool,
    /// The file's modified time and size when it was last read, so an
    /// unchanged file is not read again.
    stamp: Option<(SystemTime, u64)>,
    /// A re-read in flight: its reply replaces the text without a loading state.
    refresh: Option<u64>,
    /// The file's text at `HEAD`; `None` when it has no baseline (outside a
    /// registered Git checkout, untracked, binary or too large).
    pub base: Option<String>,
    /// The Changes view: `HEAD` to the file on disk. Empty when they match.
    pub diff: DiffState,
    /// Each line's change against `HEAD`, by 0-based line.
    pub marks: Vec<Option<Mark>>,
    pub mode: Mode,
    /// The user picked File or Changes, so a reload keeps it.
    mode_chosen: bool,
}

impl Tab {
    fn reads_text(&self) -> bool {
        matches!(self.content, Content::Ready(_) | Content::Error(_))
    }
}

pub struct MenuTarget {
    pub absolute: PathBuf,
    pub at: Option<(f32, f32)>,
}

/// What [`PreviewState::open`] did: `read` is the token of a read to send,
/// `new` whether the tab was just added.
pub struct Opened {
    pub read: Option<u64>,
    pub new: bool,
}

#[derive(Default)]
pub struct PreviewState {
    pub tabs: Vec<Tab>,
    /// The shown tab of the current scope.
    pub active: Option<PathBuf>,
    pub menu: Option<MenuTarget>,
    next_token: u64,
    clock: u64,
    /// The scope `active` belongs to.
    scope: Option<String>,
    /// Each other scope's shown tab, restored when the user comes back.
    remembered: HashMap<String, PathBuf>,
    /// Poll-clock time of the next look at the files on disk.
    next_check: f64,
    /// Drawn when no tab is shown, so the Changes view always has a state.
    empty_diff: DiffState,
}

fn stamp_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        meta.len(),
    ))
}

impl PreviewState {
    fn token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        self.next_token
    }

    fn tab_mut(&mut self, absolute: &Path) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.absolute == absolute)
    }

    /// The tabs of `scope`, in strip order.
    pub fn in_scope<'a>(&'a self, scope: &'a str) -> impl Iterator<Item = &'a Tab> + 'a {
        self.tabs.iter().filter(move |tab| tab.scope == scope)
    }

    /// Open or focus `absolute` in `scope`. An open file is focused and
    /// re-read (it may have changed); a file another scope holds moves here.
    /// A new tab gets a unique token so an old reply cannot fill a reopened
    /// tab. `media` is a ready image or player, which needs no read. The
    /// caller [`trim`](Self::trim)s the scope once the tab's read is queued,
    /// so a refused read never costs an existing tab.
    pub fn open(
        &mut self,
        scope: &str,
        absolute: PathBuf,
        located: Option<Located>,
        media: Option<Media>,
    ) -> Opened {
        self.sync_scope(scope);
        if let Some(tab) = self.tab_mut(&absolute) {
            tab.scope = scope.to_owned();
            if located.is_some() {
                tab.located = located;
            }
            self.active = Some(absolute.clone());
            self.mark_viewed(&absolute);
            return Opened {
                read: self.recheck(&absolute),
                new: false,
            };
        }
        let token = self.token();
        let reads = media.is_none();
        self.tabs.push(Tab {
            absolute: absolute.clone(),
            located,
            content: match media {
                Some(media) => Content::Media(media),
                None => Content::Loading(token),
            },
            wrap: true,
            line_starts: Vec::new(),
            highlights: Vec::new(),
            version: token,
            scope: scope.to_owned(),
            viewed: 0,
            changed: false,
            stamp: stamp_of(&absolute),
            refresh: None,
            base: None,
            diff: DiffState::default(),
            marks: Vec::new(),
            mode: Mode::File,
            mode_chosen: false,
        });
        self.active = Some(absolute.clone());
        self.mark_viewed(&absolute);
        Opened {
            read: reads.then_some(token),
            new: true,
        }
    }

    /// Close the tabs of `scope` shown longest ago, never `keep`, until it
    /// holds at most [`MAX_TABS`].
    pub fn trim(&mut self, scope: &str, keep: &Path) {
        while self.in_scope(scope).count() > MAX_TABS {
            let Some(oldest) = self
                .in_scope(scope)
                .filter(|tab| tab.absolute != keep)
                .min_by_key(|tab| tab.viewed)
                .map(|tab| tab.absolute.clone())
            else {
                return;
            };
            self.close(&oldest);
        }
    }

    /// Note that `absolute` is being shown: it is the newest, and seen.
    pub fn mark_viewed(&mut self, absolute: &Path) {
        self.clock += 1;
        let clock = self.clock;
        if let Some(tab) = self.tab_mut(absolute) {
            tab.viewed = clock;
            tab.changed = false;
        }
    }

    /// A re-read of a text tab's file, unless one is already in flight: the
    /// token of the read to send.
    pub fn recheck(&mut self, absolute: &Path) -> Option<u64> {
        let token = self.token();
        let tab = self.tab_mut(absolute)?;
        if !tab.reads_text() || tab.refresh.is_some() {
            return None;
        }
        tab.stamp = stamp_of(absolute);
        tab.refresh = Some(token);
        Some(token)
    }

    /// A re-read that could not be sent: the next look tries again.
    pub fn cancel_refresh(&mut self, absolute: &Path) {
        if let Some(tab) = self.tab_mut(absolute) {
            tab.refresh = None;
            tab.stamp = None;
        }
    }

    /// Re-reads for the tabs of `scope` whose file changed on disk (by its
    /// modified time and size) since it was last read, and for `shown`, the
    /// tab on screen, when it has a `HEAD` baseline: a commit moves `HEAD`
    /// without touching the file, and the Changes view must follow it.
    pub fn stale(&mut self, scope: &str, shown: Option<&Path>) -> Vec<(PathBuf, u64)> {
        let mut due = Vec::new();
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            if tab.scope != scope || !tab.reads_text() || tab.refresh.is_some() {
                continue;
            }
            let stamp = stamp_of(&tab.absolute);
            let baseline = tab.located.is_some() && shown == Some(tab.absolute.as_path());
            if stamp == tab.stamp && !baseline {
                continue;
            }
            let token = self.token();
            let tab = &mut self.tabs[index];
            tab.stamp = stamp;
            tab.refresh = Some(token);
            due.push((tab.absolute.clone(), token));
        }
        due
    }

    /// Make `scope` the shown one: the previous scope's shown tab is kept for
    /// when it comes back, and this scope's is restored.
    pub fn sync_scope(&mut self, scope: &str) {
        if self.scope.as_deref() == Some(scope) {
            return;
        }
        if let (Some(old), Some(active)) = (self.scope.take(), self.active.take()) {
            self.remembered.insert(old, active);
        }
        let restored = self
            .remembered
            .remove(scope)
            .filter(|path| self.in_scope(scope).any(|tab| &tab.absolute == path));
        self.active = restored;
        self.scope = Some(scope.to_owned());
        self.menu = None;
    }

    /// Apply a read. A first read fills the tab; a re-read replaces its text
    /// in place and, when the text changed while the tab was not being
    /// looked at (`viewing` says the preview view is on screen), marks it.
    pub fn apply(&mut self, token: u64, result: Result<PreviewRead, String>, viewing: bool) {
        let shown = self.active.clone().filter(|_| viewing);
        let Some(tab) = self.tabs.iter_mut().find(|tab| {
            matches!(&tab.content, Content::Loading(t) if *t == token) || tab.refresh == Some(token)
        }) else {
            return;
        };
        let first = matches!(tab.content, Content::Loading(_));
        tab.refresh = None;
        let read = match result {
            Ok(read) => read,
            Err(error) => {
                if !matches!(&tab.content, Content::Error(old) if *old == error) {
                    tab.changed = !first && shown.as_ref() != Some(&tab.absolute);
                    tab.content = Content::Error(error);
                    tab.version = token;
                }
                return;
            }
        };
        let (same_text, same_file) = match &tab.content {
            Content::Ready(old) => {
                let text = old.kind == read.file.kind && old.text == read.file.text;
                (text, text && old.truncated == read.file.truncated)
            }
            _ => (false, false),
        };
        if same_file && tab.base == read.base {
            return;
        }
        if !same_text {
            tab.line_starts = read
                .file
                .text
                .as_deref()
                .map(line_starts)
                .unwrap_or_default();
            // shortcut: lexed on the UI thread, once per read (1 MiB cap);
            // move it to the backend lane if a preview ever stutters.
            tab.highlights = read.file.text.as_deref().map_or_else(Vec::new, |text| {
                let path = tab.absolute.to_string_lossy();
                syntax::highlight_revision(0, syntax::language_for_path(&path), text).ranges
            });
            if !first && shown.as_ref() != Some(&tab.absolute) {
                tab.changed = true;
            }
        }
        let name = tab
            .located
            .as_ref()
            .map(|at| at.relative.clone())
            .unwrap_or_else(|| tab.absolute.to_string_lossy().into_owned());
        // shortcut: the diff runs on the UI thread, only when the text differs
        // from HEAD; both sides are capped at 1 MiB.
        let diff = match (&read.base, read.file.text.as_deref()) {
            (Some(base), Some(text)) if base != text => {
                Some(FileDiff::from_texts(name, base, text))
            }
            _ => None,
        }
        // Texts that differ only in line endings compare equal line by line.
        .filter(|diff| diff.additions() + diff.deletions() > 0);
        tab.marks = marks(diff.as_ref(), tab.line_starts.len());
        tab.diff.set_files(diff.into_iter().collect());
        tab.base = read.base;
        if !tab.mode_chosen {
            tab.mode = if tab.diff.files().is_empty() {
                Mode::File
            } else {
                Mode::Changes
            };
        }
        tab.version = token;
        tab.content = Content::Ready(read.file);
    }

    pub fn set_mode(&mut self, absolute: &Path, mode: Mode) {
        if let Some(tab) = self.tab_mut(absolute) {
            tab.mode = mode;
            tab.mode_chosen = true;
        }
    }

    pub fn close(&mut self, absolute: &Path) {
        let Some(index) = self.tabs.iter().position(|tab| tab.absolute == absolute) else {
            return;
        };
        let scope = self.tabs.remove(index).scope;
        self.remembered.retain(|_, path| path != absolute);
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.absolute == absolute)
        {
            self.menu = None;
        }
        if self.active.as_deref() == Some(absolute) {
            let (before, after) = self.tabs.split_at(index);
            self.active = before
                .iter()
                .rev()
                .chain(after.iter())
                .find(|tab| tab.scope == scope)
                .map(|tab| tab.absolute.clone());
        }
    }

    /// Close every tab of `scope`.
    pub fn close_scope(&mut self, scope: &str) {
        let paths: Vec<PathBuf> = self
            .in_scope(scope)
            .map(|tab| tab.absolute.clone())
            .collect();
        for path in paths {
            self.close(&path);
        }
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let active = self.active.as_ref()?;
        self.tabs.iter().find(|tab| &tab.absolute == active)
    }

    /// The shown tab's Changes state (an empty one when no tab is shown).
    pub fn active_diff(&self) -> &DiffState {
        self.active_tab().map_or(&self.empty_diff, |tab| &tab.diff)
    }

    pub fn active_diff_mut(&mut self) -> &mut DiffState {
        let index = self
            .active
            .as_ref()
            .and_then(|active| self.tabs.iter().position(|tab| &tab.absolute == active));
        match index {
            Some(index) => &mut self.tabs[index].diff,
            None => &mut self.empty_diff,
        }
    }
}

/// Each line's mark (by 0-based line of the new text) from the diff against
/// `HEAD`: a run of added lines is Added, or Modified when the run also
/// removed lines; a run that only removed lines marks the line after it.
fn marks(diff: Option<&FileDiff>, lines: usize) -> Vec<Option<Mark>> {
    let mut out = vec![None; lines];
    let Some(diff) = diff else {
        return out;
    };
    let mut put = |line: u32, mark: Mark, keep: bool| {
        if lines == 0 {
            return;
        }
        let index = (line.saturating_sub(1) as usize).min(lines - 1);
        if !keep || out[index].is_none() {
            out[index] = Some(mark);
        }
    };
    for hunk in &diff.hunks {
        let mut last_new = hunk.new_start.saturating_sub(1);
        let mut at = 0;
        while at < hunk.lines.len() {
            let line = &hunk.lines[at];
            if line.kind == LineKind::Context {
                last_new = line.new.unwrap_or(last_new);
                at += 1;
                continue;
            }
            let run_start = at;
            while at < hunk.lines.len() && hunk.lines[at].kind != LineKind::Context {
                at += 1;
            }
            let run = &hunk.lines[run_start..at];
            let removed = run.iter().any(|line| line.kind == LineKind::Removed);
            let added: Vec<u32> = run
                .iter()
                .filter(|line| line.kind == LineKind::Added)
                .filter_map(|line| line.new)
                .collect();
            if added.is_empty() {
                put(last_new + 1, Mark::RemovedAbove, true);
            }
            for line in added {
                let mark = if removed { Mark::Modified } else { Mark::Added };
                put(line, mark, false);
                last_new = line;
            }
        }
    }
    out
}

/// The scope a file tab opened now belongs to: the project Terminal shows,
/// or the workspace when it shows loose terminals.
pub fn scope(s: &State) -> String {
    match s.active_project_in_view() {
        Some(project) => format!("project:{project}"),
        None => format!("workspace:{}", s.workspace_id()),
    }
}

/// Whether the preview on screen is `s.preview.active`: the Preview view is
/// shown and the active tab belongs to the shown project (a project switch
/// leaves the old one active until the next poll).
pub fn viewing(s: &State) -> bool {
    s.view == View::Preview
        && s.preview
            .active_tab()
            .is_some_and(|tab| tab.scope == scope(s))
}

/// Send the read for `absolute` under `token`, with its checkout when it has
/// one. `false` when the backend queue is full.
fn request(s: &mut State, absolute: &Path, token: u64) -> bool {
    let checkout = s
        .preview
        .tabs
        .iter()
        .find(|tab| tab.absolute == absolute)
        .and_then(|tab| tab.located.as_ref())
        .map(|at| PreviewCheckout {
            project_id: at.project_id.clone(),
            checkout: at.checkout.to_string_lossy().into_owned(),
            relative: at.relative.clone(),
        });
    s.editor.backend.send(Job::project(Req::PreviewPath {
        path: absolute.to_string_lossy().into_owned(),
        token,
        checkout,
    }))
}

/// Show the tab for `absolute` (the caller switches the view): it becomes the
/// newest, its change mark clears, and its file is read again.
pub fn select(s: &mut State, absolute: &Path) {
    s.preview.active = Some(absolute.to_path_buf());
    s.preview.mark_viewed(absolute);
    if let Some(token) = s.preview.recheck(absolute)
        && !request(s, absolute, token)
    {
        s.preview.cancel_refresh(absolute);
    }
}

/// Per tick: follow the shown project (a preview of another project leaves
/// the view for the terminal) and, every few seconds while the window is
/// focused, re-read the shown project's files that changed on disk.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let scope = scope(s);
    let before = s.preview.active.clone();
    s.preview.sync_scope(&scope);
    let mut changed = before != s.preview.active;
    if s.view == View::Preview {
        match s.preview.active.clone() {
            // The project's shown tab came back on screen: it is seen.
            Some(path) if changed => s.preview.mark_viewed(&path),
            Some(_) => {}
            None => {
                s.view = View::Terminal;
                changed = true;
            }
        }
    }
    if s.preview.in_scope(&scope).next().is_none() || s.view == View::Settings || !s.window_focused
    {
        return changed;
    }
    if now < s.preview.next_check {
        tx.wake_after(Duration::from_secs_f64(s.preview.next_check - now));
        return changed;
    }
    s.preview.next_check = now + REFRESH_SECS;
    tx.wake_after(Duration::from_secs_f64(REFRESH_SECS));
    let shown = s.preview.active.clone().filter(|_| s.view == View::Preview);
    for (path, token) in s.preview.stale(&scope, shown.as_deref()) {
        if !request(s, &path, token) {
            s.preview.cancel_refresh(&path);
        }
    }
    changed
}

/// The part of `highlights` inside the line `start..start + len`, moved so it
/// starts at the line. A token that spans lines (a block comment) is cut.
fn line_highlights(highlights: &[Highlight], start: usize, len: usize) -> Vec<Highlight> {
    let end = start + len;
    let first = highlights.partition_point(|(range, _)| range.end <= start);
    highlights[first..]
        .iter()
        .take_while(|(range, _)| range.start < end)
        .filter_map(|(range, paint)| {
            let (from, to) = (range.start.max(start), range.end.min(end));
            (from < to).then(|| (from - start..to - start, *paint))
        })
        .collect()
}

fn line_starts(text: &str) -> Vec<u32> {
    let mut starts = vec![0];
    starts.extend(
        text.bytes()
            .enumerate()
            .filter_map(|(index, byte)| (byte == b'\n').then_some(index as u32 + 1)),
    );
    starts
}

/// The local path a `file:///` URI names: percent escapes decoded, a query or
/// fragment dropped. A remote host (`file://host/…`), a malformed escape, a NUL
/// or bytes that are not UTF-8 name nothing.
pub fn uri_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file:///")?.as_bytes();
    let mut bytes = vec![b'/'];
    let mut at = 0;
    while at < rest.len() {
        match rest[at] {
            b'%' => {
                let hex = std::str::from_utf8(rest.get(at + 1..at + 3)?).ok()?;
                bytes.push(u8::from_str_radix(hex, 16).ok()?);
                at += 3;
            }
            b'?' | b'#' => break,
            byte => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    #[allow(unused_mut)]
    let mut text = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    if text.as_bytes().get(2) == Some(&b':') {
        text.remove(0);
    }
    Some(PathBuf::from(text))
}

/// A click on a `file:///` link: preview the file it names.
pub fn open_uri(s: &mut State, url: &str, tx: &mut Tx) {
    let Some(path) = uri_path(url) else {
        s.notice = Some("That file link does not name a local file".into());
        return;
    };
    match std::fs::canonicalize(&path) {
        Ok(file) if file.is_file() => show(s, file, tx),
        Ok(_) => s.notice = Some(format!("{}: not a file", path.display())),
        Err(_) => s.notice = Some(format!("{}: no such file", path.display())),
    }
}

/// The registered project root or listed worktree holding `absolute`, with the
/// path inside it, or `None` for a file elsewhere or one inside `.git`.
fn located(s: &State, absolute: &Path) -> Option<Located> {
    let mut best: Option<(usize, Located)> = None;
    for project in s.editor.projects.iter().filter(|p| !p.missing) {
        let id = &project.project.id;
        let listed = s
            .editor
            .sidebar_worktrees
            .get(id)
            .and_then(|entry| entry.list.as_ref())
            .into_iter()
            .flat_map(|list| list.worktrees.iter())
            .filter(|wt| !wt.missing)
            .map(|wt| wt.path.as_str());
        for checkout in std::iter::once(project.project.root.as_str()).chain(listed) {
            let Ok(real) = std::fs::canonicalize(checkout) else {
                continue;
            };
            let Ok(inside) = absolute.strip_prefix(&real) else {
                continue;
            };
            let mut relative = inside.to_string_lossy().into_owned();
            if cfg!(windows) {
                relative = relative.replace('\\', "/");
            }
            if relative.is_empty() || relative.split('/').any(|c| c.eq_ignore_ascii_case(".git")) {
                continue;
            }
            let depth = real.components().count();
            if best.as_ref().is_none_or(|(deepest, _)| depth > *deepest) {
                best = Some((
                    depth,
                    Located {
                        project_id: id.clone(),
                        checkout: PathBuf::from(checkout),
                        relative,
                    },
                ));
            }
        }
    }
    best.map(|(_, located)| located)
}

/// The image or player for `absolute` when the Editor's media pane shows that
/// type, or `None` when it is read as text. Image decoding is bounded by size.
fn open_media(s: &State, name: &str, absolute: &Path) -> Result<Option<Media>, String> {
    if !media::previews(name) {
        return Ok(None);
    }
    let Some(host) = s.editor.media_host.as_ref() else {
        return Ok(None);
    };
    let lower = name.to_ascii_lowercase();
    let image = [".png", ".jpg", ".jpeg"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if image && std::fs::metadata(absolute).is_ok_and(|meta| meta.len() > MAX_IMAGE_BYTES) {
        return Err(format!("{name} is larger than 64 MiB; not previewed"));
    }
    Ok(Media::open(name, absolute, host))
}

/// Open or focus `absolute` (an existing regular file, canonical) as a file
/// tab of the shown project and show it.
pub fn show(s: &mut State, absolute: PathBuf, tx: &mut Tx) {
    let name = absolute
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let media = match open_media(s, &name, &absolute) {
        Ok(media) => media,
        Err(message) => {
            s.notice = Some(message);
            return;
        }
    };
    let previous = s.preview.active.clone();
    let located = located(s, &absolute);
    let scope = scope(s);
    let opened = s.preview.open(&scope, absolute.clone(), located, media);
    if let Some(token) = opened.read
        && !request(s, &absolute, token)
    {
        if opened.new {
            s.preview.close(&absolute);
            s.preview.active = previous;
            s.notice = Some("The file preview queue is full; try again".into());
            return;
        }
        s.preview.cancel_refresh(&absolute);
    }
    // Only now that the tab is here to stay does a full project give one up.
    s.preview.trim(&scope, &absolute);
    navigation::navigate(s, PendingNav::SelectPreview { path: absolute }, tx);
    if s.view != View::Preview {
        s.preview.active = previous;
    }
}

/// The file tabs' row under the terminal tabs: the shown project's files,
/// or nothing when it has none.
pub fn strip(s: &State, ink: &Ink) -> Option<El> {
    let scope = scope(s);
    let mut tabs = row().grow(1.0).min_w(0.0).items_center().gap(2.0);
    let mut any = false;
    for tab in s.preview.in_scope(&scope) {
        tabs = tabs.child(tab_el(tab, s, ink));
        any = true;
    }
    if !any {
        return None;
    }
    let close_scope = scope.clone();
    Some(
        row()
            .key("file-tabs")
            .role("tablist")
            .label("File previews")
            .w_full()
            .h(33.0)
            .pb(1.0)
            .px(8.0)
            .gap(8.0)
            .items_center()
            .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
            .fill(ink.bg)
            .child(
                row()
                    .items_center()
                    .gap(5.0)
                    .pl(4.0)
                    .child(theme::ic(&rune_kit::glyphs::FILE, 13.0, ink.muted))
                    .child(theme::txt("Files", theme::T11M_LH, ink.muted)),
            )
            .child(el().w(1.0).h(16.0).fill(ink.border))
            .child(tabs.scroll_x())
            .child(
                theme::btn_sm("Close all", None, false, ink)
                    .key("close-all-previews")
                    .help("Close every file tab of this project")
                    .help_above()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.preview.close_scope(&close_scope);
                        if s.view == View::Preview {
                            s.view = View::Terminal;
                        }
                        crate::yield_focus(s, tx);
                    }),
            ),
    )
}

/// One file tab: a file icon and name, no pill. The shown one is underlined,
/// and a dot marks a file that changed on disk since it was last shown.
pub fn tab_el(tab: &Tab, s: &State, ink: &Ink) -> El {
    let shown = tab.absolute.to_string_lossy();
    let title = tab
        .absolute
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&shown)
        .to_owned();
    let active = s.view == View::Preview && s.preview.active.as_ref() == Some(&tab.absolute);
    let tone = if active { ink.text } else { ink.muted };
    let close_path = tab.absolute.clone();
    let select_path = close_path.clone();
    let menu_path = close_path.clone();
    let mut pill = row()
        .key(format!("preview:{shown}"))
        .h(28.0)
        .gap(5.0)
        .items_center()
        .pl(8.0)
        .pr(4.0)
        .radius(4.0)
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .role("tab")
        .label(format!("File preview: {shown}"))
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(theme::ic(rune_kit::file_icon(&title), 13.0, tone))
        .child(
            theme::txt(&title, theme::T12.lh(16.0), tone)
                .max_w(160.0)
                .truncate_middle()
                .help_when_truncated(shown.to_string()),
        );
    if active {
        pill = pill.border_sides([0.0, 0.0, 2.0, 0.0], ink.accent);
    }
    if tab.changed {
        pill = pill.child(
            el().key(format!("preview-changed:{shown}"))
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(ink.accent)
                .help("Changed on disk since you last looked"),
        );
    }
    pill.child(
        el().key(format!("close-preview:{shown}"))
            .size(18.0, 18.0)
            .center()
            .radius(4.0)
            .hover(ink.text.alpha(0.12))
            .press(ink.text.alpha(0.18))
            .role("button")
            .label(format!("Close file preview {title}"))
            .focusable(true)
            .tab_index(-1)
            .child(theme::ic(&theme::X, 11.0, ink.muted))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                s.preview.close(&close_path);
                if s.view == View::Preview {
                    match s.preview.active.clone() {
                        Some(next) => s.preview.mark_viewed(&next),
                        None => s.view = View::Terminal,
                    }
                }
                crate::yield_focus(s, tx);
            }),
    )
    .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
        s.preview.menu = Some(MenuTarget {
            absolute: menu_path.clone(),
            at: Some((p.x, p.y)),
        });
    })
    .on_press(move |s: &mut State, tx: &mut Tx| {
        navigation::navigate(
            s,
            PendingNav::SelectPreview {
                path: select_path.clone(),
            },
            tx,
        );
        crate::yield_focus(s, tx);
    })
}

/// File | Changes, for a text file that has a `HEAD` baseline.
fn mode_switch(tab: &Tab, ink: &Ink) -> El {
    let item = |label: &str, mode: Mode| {
        let on = tab.mode == mode;
        let path = tab.absolute.clone();
        row()
            .key(format!("preview-mode:{label}"))
            .h(20.0)
            .px(8.0)
            .items_center()
            .radius(4.0)
            .fill(if on { ink.text.alpha(0.10) } else { ink.bg })
            .hover(ink.text.alpha(0.06))
            .role("button")
            .label(format!("Show {label}"))
            .focusable(true)
            .child(theme::txt(
                label,
                theme::T12M.lh(16.0),
                if on { ink.text } else { ink.muted },
            ))
            .on_press(move |s: &mut State| s.preview.set_mode(&path, mode))
    };
    row()
        .key("preview-mode")
        .role("segmented")
        .label("File or its changes")
        .h(26.0)
        .gap(2.0)
        .padding(2.0)
        .items_center()
        .radius(6.0)
        .border(1.0, ink.border)
        .fill(ink.bg)
        .child(item("File", Mode::File))
        .child(item("Changes", Mode::Changes))
}

/// `+added −removed` for the shown changes.
fn change_counts(tab: &Tab, ink: &Ink) -> Option<El> {
    let file = tab.diff.files().first()?;
    Some(
        row()
            .key("preview-change-counts")
            .gap(6.0)
            .items_center()
            .child(theme::txt(
                &format!("+{}", file.additions()),
                theme::T11M_LH,
                ink.success,
            ))
            .child(theme::txt(
                &format!("\u{2212}{}", file.deletions()),
                theme::T11M_LH,
                ink.danger,
            )),
    )
}

fn diff_view(s: &State, k: &Kit) -> El {
    DiffView::new(
        |st: &State| st.preview.active_diff(),
        |st: &mut State| st.preview.active_diff_mut(),
    )
    .key("preview-diff")
    .build(s, k)
    .grow(1.0)
    .min_h(0.0)
    .on_key(|st: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
        st.preview.active_diff_mut().key(ev, tx)
    })
}

pub fn view(s: &State, ink: &Ink, k: &Kit) -> El {
    let Some(tab) = s.preview.active_tab() else {
        return col().grow(1.0).child(theme::txt(
            "Select a file preview or terminal tab",
            theme::T12,
            ink.muted,
        ));
    };
    let path = tab.absolute.to_string_lossy();
    let has_base = tab.base.is_some();
    let body = match &tab.content {
        Content::Loading(_) => theme::txt("Loading file preview...", theme::T12, ink.muted),
        Content::Error(error) => theme::txt(error, theme::T12, ink.warning).px(12.0).py(8.0),
        Content::Media(media) => media::view(media, ink),
        Content::Ready(file) if file.kind == "text" && has_base && tab.mode == Mode::Changes => {
            if tab.diff.files().is_empty() {
                theme::txt("No changes against HEAD", theme::T12, ink.muted)
                    .px(12.0)
                    .py(8.0)
            } else {
                diff_view(s, k)
            }
        }
        Content::Ready(file) if file.kind == "text" => {
            let rows = col()
                .key("preview-lines")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    tab.line_starts.len(),
                    19.0,
                    |_: &State, index| Cow::Owned(format!("line:{index}")),
                    code_row,
                )
                .virtual_rows_version(tab.version)
                .selection_group(true);
            let viewport = col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll_xy()
                .child(rows)
                .scroll_bar(k);
            let mut pane = col().grow(1.0).min_h(0.0);
            if file.truncated {
                pane = pane.child(
                    theme::txt(
                        "File exceeds 1 MiB; preview truncated",
                        theme::T12,
                        ink.warning,
                    )
                    .px(12.0)
                    .py(6.0),
                );
            }
            pane.child(viewport)
        }
        Content::Ready(file) => {
            let reason = match file.kind {
                "missing" => "File not found",
                "unreadable" => "File is unreadable",
                "binary" => "Binary file - no text preview",
                "nonutf8" => "Non-UTF-8 file - no text preview",
                _ => "This file cannot be previewed",
            };
            theme::txt(reason, theme::T12, ink.warning).px(12.0).py(8.0)
        }
    };
    let text_ready = matches!(&tab.content, Content::Ready(file) if file.kind == "text");
    let mut header = row()
        .w_full()
        .h(34.0)
        .px(12.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
        .gap(8.0)
        .child(
            theme::txt(&path, theme::T12, ink.muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate_middle(),
        );
    if text_ready && has_base {
        if let Some(counts) = change_counts(tab, ink) {
            header = header.child(counts);
        }
        header = header.child(mode_switch(tab, ink));
    }
    // A tab only shows the file; Edit opens it in the Editor, one press
    // instead of the options menu.
    if text_ready && let Some(located) = tab.located.clone() {
        header = header.child(
            theme::btn_sm("Edit", Some((&theme::PENCIL, 14.0)), true, ink)
                .key("file-preview-edit")
                .role("button")
                .label("Edit in Editor")
                .focusable(true)
                .h(26.0)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    open_in_editor(s, &located, tx);
                }),
        );
    }
    col()
        .key("file-preview")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(ink.bg)
        .child(
            header.child(
                el().key("file-preview-options")
                    .size(26.0, 26.0)
                    .center()
                    .radius(6.0)
                    .hover(ink.text.alpha(0.08))
                    .role("button")
                    .label("File options")
                    .focusable(true)
                    .focus_ring(2.0, 1.0, ink.accent)
                    .child(theme::ic(&theme::MORE, 16.0, ink.text))
                    .on_press(|s: &mut State| {
                        if let Some(path) = s.preview.active.clone() {
                            s.preview.menu = Some(MenuTarget {
                                absolute: path,
                                at: None,
                            });
                        }
                    }),
            ),
        )
        .child(body)
}

/// The bar beside a line number for its change against `HEAD`: green for an
/// added line, blue for a modified one, a red tick where lines were removed.
fn mark_el(mark: Option<Mark>, ink: &Ink) -> El {
    let bar = col().w(3.0).h(19.0);
    match mark {
        Some(Mark::Added) => bar.fill(ink.success),
        Some(Mark::Modified) => bar.fill(ink.accent),
        Some(Mark::RemovedAbove) => bar.child(el().w(3.0).h(2.0).fill(ink.danger)),
        None => bar,
    }
}

fn code_row(s: &State, index: usize) -> El {
    let Some(tab) = s.preview.active_tab() else {
        return el();
    };
    let Content::Ready(file) = &tab.content else {
        return el();
    };
    let Some(source) = file.text.as_deref() else {
        return el();
    };
    let start = tab.line_starts[index] as usize;
    let end = tab
        .line_starts
        .get(index + 1)
        .map_or(source.len(), |next| *next as usize);
    let line = source[start..end].trim_end_matches(['\r', '\n']);
    let mut content = rune::text(line)
        .font(theme::T12.mono().lh(19.0))
        .color(s.ink.text)
        .spans(syntax_theme(&s.ink).spans(&line_highlights(&tab.highlights, start, line.len()), 0))
        .selectable(true)
        .grow(1.0)
        .min_w(0.0);
    if tab.wrap {
        content = content.wrap_anywhere().w_full();
    }
    let mut row = row()
        .key(format!("code-line:{index}"))
        .w_full()
        .min_h(19.0)
        .items_start()
        .gap(10.0)
        .px(12.0)
        .child(
            theme::txt(
                &format!("{}", index + 1),
                theme::T12.mono().lh(19.0),
                s.ink.muted,
            )
            .w(42.0)
            .align(rune::Align::End),
        );
    if tab.base.is_some() {
        row = row.child(mark_el(tab.marks.get(index).copied().flatten(), &s.ink));
    }
    row.child(content)
}

/// Open a previewed file in the Editor's Files section and switch to it.
fn open_in_editor(s: &mut State, located: &Located, tx: &mut Tx) {
    navigation::external_open(
        s,
        &located.project_id,
        &located.checkout.to_string_lossy(),
        &located.relative,
        None,
        tx,
    );
    navigation::navigate(s, PendingNav::SetView(View::Editor), tx);
}

pub fn menu_layer(s: &State, layer: &mut Vec<El>) -> Option<El> {
    let target = s.preview.menu.as_ref()?;
    let tab = s
        .preview
        .tabs
        .iter()
        .find(|tab| tab.absolute == target.absolute)?;
    let mut menu = match target.at {
        Some((x, y)) => context_menu("file-preview", el(), Some(PointerPress { x, y })),
        None => Menu::new("file-preview")
            .anchor("file-preview-options")
            .open(true),
    };
    if let Some(located) = tab.located.clone() {
        menu = menu.item(MenuItem::new("Open in Editor").on_select_tx(
            move |s: &mut State, tx: &mut Tx| {
                s.preview.menu = None;
                open_in_editor(s, &located, tx);
            },
        ));
        menu = menu.separator();
    }
    let reveal_path = tab.absolute.clone();
    let absolute = reveal_path.to_string_lossy().into_owned();
    let wrap_path = tab.absolute.clone();
    menu = menu
        .item(
            MenuItem::new("Reveal in Finder").on_select(move |s: &mut State| {
                s.preview.menu = None;
                crate::editor::files::reveal(&reveal_path);
            }),
        )
        .item(
            MenuItem::new("Copy Path").on_select_tx(move |s: &mut State, tx: &mut Tx| {
                s.preview.menu = None;
                tx.copy(absolute.clone());
                s.notice = Some("Copied to clipboard".into());
            }),
        );
    if let Some(located) = tab.located.clone() {
        menu = menu.item(MenuItem::new("Copy Relative Path").on_select_tx(
            move |s: &mut State, tx: &mut Tx| {
                s.preview.menu = None;
                tx.copy(located.relative.clone());
                s.notice = Some("Copied to clipboard".into());
            },
        ));
    }
    if matches!(&tab.content, Content::Ready(file) if file.kind == "text") {
        menu =
            menu.separator()
                .item(MenuItem::new("Word Wrap").checked(tab.wrap).on_select(
                    move |s: &mut State| {
                        s.preview.menu = None;
                        if let Some(tab) = s
                            .preview
                            .tabs
                            .iter_mut()
                            .find(|tab| tab.absolute == wrap_path)
                        {
                            tab.wrap = !tab.wrap;
                        }
                    },
                ));
    }
    Some(
        menu.on_close(|s: &mut State| s.preview.menu = None)
            .build(&s.editor.kit, layer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_in(state: &mut PreviewState, scope: &str, path: &str) -> Opened {
        state.open(scope, path.into(), None, None)
    }

    fn open(state: &mut PreviewState, path: &str) -> Option<u64> {
        open_in(state, "project:p1", path).read
    }

    /// What `show` does: open, then trim the project once the read is sent.
    fn open_and_trim(state: &mut PreviewState, scope: &str, path: &str) -> Opened {
        let opened = open_in(state, scope, path);
        state.trim(scope, Path::new(path));
        opened
    }

    fn text(text: &str) -> GitViewFile {
        GitViewFile {
            path: "a".into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: 0,
        }
    }

    fn read(text_now: &str, base: Option<&str>) -> PreviewRead {
        PreviewRead {
            file: text(text_now),
            base: base.map(str::to_owned),
        }
    }

    #[test]
    fn a_read_reply_after_close_and_reopen_is_dropped() {
        let mut state = PreviewState::default();
        let old = open(&mut state, "/tmp/file.txt").unwrap();
        state.close(Path::new("/tmp/file.txt"));
        let current = open(&mut state, "/tmp/file.txt").unwrap();
        assert_ne!(old, current);
        state.apply(old, Err("stale".into()), true);
        assert!(
            matches!(&state.active_tab().unwrap().content, Content::Loading(t) if *t == current)
        );
        state.apply(current, Err("missing".into()), true);
        assert!(
            matches!(&state.active_tab().unwrap().content, Content::Error(e) if e == "missing")
        );
    }

    #[test]
    fn a_full_project_closes_its_tab_shown_longest_ago() {
        let mut state = PreviewState::default();
        for i in 0..MAX_TABS {
            open_and_trim(&mut state, "project:p1", &format!("/tmp/{i}.txt"));
        }
        // Showing 0 again makes 1 the oldest.
        let again = open_and_trim(&mut state, "project:p1", "/tmp/0.txt");
        assert!(
            !again.new && again.read.is_none(),
            "a loading tab is not read twice"
        );
        // A read that could not be queued is rolled back before any trim.
        let refused = open_in(&mut state, "project:p1", "/tmp/refused.txt");
        state.close(Path::new("/tmp/refused.txt"));
        assert!(refused.new);
        assert_eq!(state.tabs.len(), MAX_TABS, "nothing was lost");
        let other = open_and_trim(&mut state, "project:p1", "/tmp/other.txt");
        assert!(other.read.is_some());
        assert_eq!(state.tabs.len(), MAX_TABS);
        assert!(
            state
                .tabs
                .iter()
                .all(|tab| tab.absolute != Path::new("/tmp/1.txt"))
        );
        // Another project has its own eight.
        open_and_trim(&mut state, "project:p2", "/tmp/p2.txt");
        assert_eq!(state.in_scope("project:p1").count(), MAX_TABS);
        assert_eq!(state.in_scope("project:p2").count(), 1);
        // A tab moved into a full project trims it too.
        open_and_trim(&mut state, "project:p1", "/tmp/p2.txt");
        assert_eq!(state.in_scope("project:p1").count(), MAX_TABS);
        assert!(
            state
                .in_scope("project:p1")
                .any(|tab| tab.absolute == Path::new("/tmp/p2.txt"))
        );
    }

    #[test]
    fn closing_the_shown_tab_shows_a_neighbour_of_the_same_project() {
        let mut state = PreviewState::default();
        open(&mut state, "/tmp/a.txt");
        open_in(&mut state, "project:p2", "/tmp/b.txt");
        open_in(&mut state, "project:p1", "/tmp/c.txt");
        open_in(&mut state, "project:p1", "/tmp/d.txt");
        state.close(Path::new("/tmp/d.txt"));
        assert_eq!(state.active.as_deref(), Some(Path::new("/tmp/c.txt")));
        state.close(Path::new("/tmp/c.txt"));
        assert_eq!(
            state.active.as_deref(),
            Some(Path::new("/tmp/a.txt")),
            "p2's tab in between is skipped"
        );
        state.close_scope("project:p1");
        assert_eq!(state.active, None);
        assert_eq!(state.tabs.len(), 1);
    }

    #[test]
    fn each_project_keeps_its_own_shown_tab() {
        let mut state = PreviewState::default();
        open(&mut state, "/tmp/a.txt");
        state.sync_scope("project:p2");
        assert_eq!(state.active, None, "p1's file is not shown in p2");
        open_in(&mut state, "project:p2", "/tmp/b.txt");
        state.sync_scope("project:p1");
        assert_eq!(state.active.as_deref(), Some(Path::new("/tmp/a.txt")));
        state.sync_scope("project:p2");
        assert_eq!(state.active.as_deref(), Some(Path::new("/tmp/b.txt")));
        // Opening p2's file from p1 moves it there.
        state.sync_scope("project:p1");
        open_in(&mut state, "project:p1", "/tmp/b.txt");
        assert_eq!(state.in_scope("project:p1").count(), 2);
        assert_eq!(state.in_scope("project:p2").count(), 0);
    }

    #[test]
    fn a_re_read_replaces_the_text_and_marks_a_change_not_looked_at() {
        let dir = std::env::temp_dir().join(format!("goko-reread-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "one\n").unwrap();
        let path = file.to_string_lossy().into_owned();
        let mut state = PreviewState::default();
        let token = open(&mut state, &path).unwrap();
        state.apply(token, Ok(read("one\n", None)), true);
        assert!(
            state.stale("project:p1", Some(&file)).is_empty(),
            "nothing changed on disk"
        );

        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let due = state.stale("project:p1", None);
        assert_eq!(due.len(), 1);
        assert!(
            state.stale("project:p1", None).is_empty(),
            "one read at a time"
        );
        // Read while the terminal is shown: the tab is marked.
        state.apply(due[0].1, Ok(read("one\ntwo\nthree\n", None)), false);
        let tab = state.active_tab().unwrap();
        assert!(tab.changed);
        assert_eq!(tab.line_starts.len(), 4);
        state.mark_viewed(&file);
        assert!(!state.active_tab().unwrap().changed);

        // Picking the tab re-reads it even when the stamp looks the same.
        let again = state.recheck(&file).unwrap();
        state.apply(again, Ok(read("one\ntwo\nthree\n", None)), true);
        assert!(!state.active_tab().unwrap().changed, "same text, no mark");

        // Only the cap's flag changed: the tab still takes the new file.
        let again = state.recheck(&file).unwrap();
        let mut cut = text("one\ntwo\nthree\n");
        cut.truncated = true;
        state.apply(
            again,
            Ok(PreviewRead {
                file: cut,
                base: None,
            }),
            true,
        );
        assert!(matches!(
            &state.active_tab().unwrap().content,
            Content::Ready(file) if file.truncated
        ));

        // A shown tab in a checkout is re-read every round: HEAD may move.
        state.tabs[0].located = Some(Located {
            project_id: "p1".into(),
            checkout: dir.clone(),
            relative: "a.txt".into(),
        });
        assert!(state.stale("project:p1", None).is_empty());
        assert_eq!(state.stale("project:p1", Some(&file)).len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_file_changed_against_head_opens_on_its_changes() {
        let mut state = PreviewState::default();
        let token = open(&mut state, "/tmp/c.txt").unwrap();
        // b became B and x went; g went before h; e was added at the end.
        let base = "a\nb\nx\nc\nd\nf\ng\nh\n";
        let now = "a\nB\nc\nd\nf\nh\ne\n";
        state.apply(token, Ok(read(now, Some(base))), true);
        let tab = state.active_tab().unwrap();
        assert_eq!(tab.mode, Mode::Changes);
        let diff = &tab.diff.files()[0];
        assert_eq!((diff.additions(), diff.deletions()), (2, 3));
        assert_eq!(
            tab.marks[..7],
            [
                None,
                Some(Mark::Modified),
                None,
                None,
                None,
                Some(Mark::RemovedAbove),
                Some(Mark::Added),
            ]
        );
        // The user's choice holds across reads.
        state.set_mode(Path::new("/tmp/c.txt"), Mode::File);
        let again = state.recheck(Path::new("/tmp/c.txt")).unwrap();
        state.apply(again, Ok(read("a\nB\nc\nd\n", Some(base))), true);
        assert_eq!(state.active_tab().unwrap().mode, Mode::File);

        // A file that matches HEAD opens on the file.
        let token = open(&mut state, "/tmp/same.txt").unwrap();
        state.apply(token, Ok(read("a\n", Some("a\n"))), true);
        let tab = state.active_tab().unwrap();
        assert_eq!(tab.mode, Mode::File);
        assert!(tab.diff.files().is_empty() && tab.base.is_some());

        // Line endings alone are no change (an autocrlf checkout).
        let token = open(&mut state, "/tmp/crlf.txt").unwrap();
        state.apply(token, Ok(read("a\r\nb\r\n", Some("a\nb\n"))), true);
        let tab = state.active_tab().unwrap();
        assert!(tab.diff.files().is_empty());
        assert!(tab.marks.iter().all(Option::is_none));
        assert_eq!(tab.mode, Mode::File);
    }

    #[test]
    fn a_file_uri_names_a_local_path_or_nothing() {
        let path = |url: &str| uri_path(url);
        assert_eq!(
            path("file:///work/docs/plan%20a.md"),
            Some(PathBuf::from("/work/docs/plan a.md"))
        );
        assert_eq!(
            path("file:///tmp/%E1%BB%87.txt#L4"),
            Some(PathBuf::from("/tmp/\u{1ec7}.txt"))
        );
        assert_eq!(path("file:///a/b.rs?x=1"), Some(PathBuf::from("/a/b.rs")));
        assert_eq!(path("file://host/private/a.txt"), None, "a remote host");
        assert_eq!(path("file:///a/%zz"), None, "a malformed escape");
        assert_eq!(path("file:///a/%"), None, "a cut escape");
        assert_eq!(path("file:///a/%00b"), None, "a NUL");
        assert_eq!(path("file:///a/%FF"), None, "not UTF-8");
        assert_eq!(path("https://example.dev/a"), None);
    }

    #[test]
    fn a_previewed_file_is_coloured_per_line() {
        let mut state = PreviewState::default();
        let token = open(&mut state, "/tmp/a.ts").unwrap();
        state.apply(
            token,
            Ok(read("const a = 1;\n/* x\ny */ let b;\n", None)),
            true,
        );
        let tab = state.active_tab().unwrap();
        assert!(!tab.highlights.is_empty(), "a .ts file has colours");
        let second = line_highlights(&tab.highlights, 13, 4);
        assert!(!second.is_empty() && second.iter().all(|(r, _)| r.end <= 4));
        let other = line_highlights(&tab.highlights, 0, 12);
        assert!(other.iter().all(|(r, _)| r.end <= 12));
        let mut plain = PreviewState::default();
        let token = open(&mut plain, "/tmp/a.unknown").unwrap();
        plain.apply(token, Ok(read("const a = 1;\n", None)), true);
        assert!(plain.active_tab().unwrap().highlights.is_empty());
    }
}
