//! Read-only file tabs beside the terminal tabs, independent of terminal
//! sessions and Editor drafts. A tab shows text, or the image/video/audio the
//! Editor's media pane shows, for a file the user clicked in terminal output.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use app_core::git_view::GitViewFile;
use rune::{El, GrowthSpec, PointerPress, Tx, col, el, row};
use rune_kit::syntax::Highlight;
use rune_kit::{Kit, Menu, MenuItem, ScrollBar, context_menu};

use crate::editor::backend::{Job, Req};
use crate::editor::code::syntax_theme;
use crate::editor::media::{self, Media};
use crate::editor::navigation::{self, PendingNav};
use crate::editor::syntax;
use crate::theme::{self, Ink};
use crate::{State, View};

const MAX_TABS: usize = 8;
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

pub enum Content {
    Loading(u64),
    Ready(GitViewFile),
    Media(Media),
    Error(String),
}

/// Where a previewed file sits in a registered project: what Open in Editor
/// and Copy Relative Path need. A file elsewhere has none.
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
}

pub struct MenuTarget {
    pub absolute: PathBuf,
    pub at: Option<(f32, f32)>,
}

#[derive(Default)]
pub struct PreviewState {
    pub tabs: Vec<Tab>,
    pub active: Option<PathBuf>,
    pub menu: Option<MenuTarget>,
    next_token: u64,
}

impl PreviewState {
    /// An open file is focused without another read; a new tab gets a unique
    /// token so an old reply cannot fill a reopened tab. `media` is a ready
    /// image or player, which needs no read.
    pub fn open(
        &mut self,
        absolute: PathBuf,
        located: Option<Located>,
        media: Option<Media>,
    ) -> Result<Option<u64>, &'static str> {
        if self.tabs.iter().any(|tab| tab.absolute == absolute) {
            self.active = Some(absolute);
            return Ok(None);
        }
        if self.tabs.len() == MAX_TABS {
            return Err("Close a file preview before opening another (8-tab limit)");
        }
        self.next_token = self.next_token.wrapping_add(1);
        let token = self.next_token;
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
        });
        self.active = Some(absolute);
        Ok(reads.then_some(token))
    }

    pub fn apply(&mut self, token: u64, result: Result<GitViewFile, String>) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| matches!(&tab.content, Content::Loading(t) if *t == token))
        {
            tab.content = match result {
                Ok(file) => {
                    tab.line_starts = file.text.as_deref().map(line_starts).unwrap_or_default();
                    // shortcut: lexed on the UI thread, once per opened file (1 MiB cap);
                    // move it to the backend lane if a preview ever stutters.
                    tab.highlights = file.text.as_deref().map_or_else(Vec::new, |text| {
                        let path = tab.absolute.to_string_lossy();
                        syntax::highlight_revision(0, syntax::language_for_path(&path), text).ranges
                    });
                    Content::Ready(file)
                }
                Err(error) => Content::Error(error),
            };
        }
    }

    pub fn close(&mut self, absolute: &PathBuf) {
        let Some(index) = self.tabs.iter().position(|tab| &tab.absolute == absolute) else {
            return;
        };
        self.tabs.remove(index);
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| &menu.absolute == absolute)
        {
            self.menu = None;
        }
        if self.active.as_ref() == Some(absolute) {
            self.active = self
                .tabs
                .get(index.saturating_sub(1))
                .map(|tab| tab.absolute.clone());
        }
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        let active = self.active.as_ref()?;
        self.tabs.iter().find(|tab| &tab.absolute == active)
    }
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

/// Open or focus `absolute` (an existing regular file, canonical) as a preview
/// tab beside the terminal tabs and show it.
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
    let token = match s.preview.open(absolute.clone(), located, media) {
        Ok(token) => token,
        Err(message) => {
            s.notice = Some(message.into());
            return;
        }
    };
    if let Some(token) = token
        && !s.editor.backend.send(Job::project(Req::PreviewPath {
            path: absolute.to_string_lossy().into_owned(),
            token,
        }))
    {
        s.preview.close(&absolute);
        s.preview.active = previous;
        s.notice = Some("The file preview queue is full; try again".into());
        return;
    }
    navigation::navigate(s, PendingNav::SelectPreview { path: absolute }, tx);
    if s.view != View::Preview {
        s.preview.active = previous;
    }
}

pub fn tab_el(tab: &Tab, s: &State, ink: &Ink) -> El {
    let shown = tab.absolute.to_string_lossy();
    let title = tab
        .absolute
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&shown)
        .to_owned();
    let active = s.view == View::Preview && s.preview.active.as_ref() == Some(&tab.absolute);
    let close_path = tab.absolute.clone();
    let select_path = close_path.clone();
    let menu_path = close_path.clone();
    row()
        .key(format!("preview:{shown}"))
        .h(32.0)
        .gap(6.0)
        .items_center()
        .pl(10.0)
        .pr(6.0)
        .radius(8.0)
        .fill(if active { ink.bg } else { ink.bg.alpha(0.5) })
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .role("tab")
        .label(format!("File preview: {shown}"))
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(
            theme::txt(
                &title,
                theme::T12M.lh(16.0),
                if active { ink.text } else { ink.muted },
            )
            .max_w(160.0)
            .truncate_middle()
            .help_when_truncated(shown.to_string()),
        )
        .child(
            el().key(format!("close-preview:{shown}"))
                .size(20.0, 20.0)
                .center()
                .radius(6.0)
                .hover(ink.text.alpha(0.12))
                .press(ink.text.alpha(0.18))
                .role("button")
                .label(format!("Close file preview {title}"))
                .focusable(true)
                .tab_index(-1)
                .child(theme::ic(&theme::X, 12.0, ink.muted))
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    s.preview.close(&close_path);
                    if s.preview.active.is_none() && s.view == View::Preview {
                        s.view = View::Terminal;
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
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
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

pub fn view(s: &State, ink: &Ink, k: &Kit) -> El {
    let Some(tab) = s.preview.active_tab() else {
        return col().grow(1.0).child(theme::txt(
            "Select a file preview or terminal tab",
            theme::T12,
            ink.muted,
        ));
    };
    let path = tab.absolute.to_string_lossy();
    let body = match &tab.content {
        Content::Loading(_) => theme::txt("Loading file preview...", theme::T12, ink.muted),
        Content::Error(error) => theme::txt(error, theme::T12, ink.warning),
        Content::Media(media) => media::view(media, ink),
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
    col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(ink.bg)
        .child(
            row()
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
                )
                .child(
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
    row()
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
        )
        .child(content)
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
                navigation::external_open(
                    s,
                    &located.project_id,
                    &located.checkout.to_string_lossy(),
                    &located.relative,
                    None,
                    tx,
                );
                navigation::navigate(s, PendingNav::SetView(View::Editor), tx);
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

    fn open(state: &mut PreviewState, path: &str) -> Result<Option<u64>, &'static str> {
        state.open(path.into(), None, None)
    }

    #[test]
    fn a_read_reply_after_close_and_reopen_is_dropped() {
        let mut state = PreviewState::default();
        let old = open(&mut state, "/tmp/file.txt").unwrap().unwrap();
        state.close(&"/tmp/file.txt".into());
        let current = open(&mut state, "/tmp/file.txt").unwrap().unwrap();
        assert_ne!(old, current);
        state.apply(old, Err("stale".into()));
        assert!(
            matches!(&state.active_tab().unwrap().content, Content::Loading(t) if *t == current)
        );
        state.apply(current, Err("missing".into()));
        assert!(
            matches!(&state.active_tab().unwrap().content, Content::Error(e) if e == "missing")
        );
    }

    #[test]
    fn tabs_reuse_files_limit_memory_and_keep_a_neighbour() {
        let mut state = PreviewState::default();
        for i in 0..MAX_TABS {
            open(&mut state, &format!("/tmp/{i}.txt")).unwrap();
        }
        assert!(open(&mut state, "/tmp/other.txt").is_err());
        assert_eq!(open(&mut state, "/tmp/7.txt").unwrap(), None);
        assert_eq!(state.tabs.len(), MAX_TABS);
        state.close(&"/tmp/7.txt".into());
        assert_eq!(
            state.active_tab().unwrap().absolute,
            Path::new("/tmp/6.txt")
        );
        assert!(open(&mut state, "/tmp/other.txt").unwrap().is_some());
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
        let token = open(&mut state, "/tmp/a.ts").unwrap().unwrap();
        let file = GitViewFile {
            path: "a.ts".into(),
            kind: "text",
            text: Some("const a = 1;\n/* x\ny */ let b;\n".into()),
            truncated: false,
            size: 0,
        };
        state.apply(token, Ok(file));
        let tab = state.active_tab().unwrap();
        assert!(!tab.highlights.is_empty(), "a .ts file has colours");
        let second = line_highlights(&tab.highlights, 13, 4);
        assert!(!second.is_empty() && second.iter().all(|(r, _)| r.end <= 4));
        let other = line_highlights(&tab.highlights, 0, 12);
        assert!(other.iter().all(|(r, _)| r.end <= 12));
        let mut plain = PreviewState::default();
        let token = open(&mut plain, "/tmp/a.unknown").unwrap().unwrap();
        plain.apply(
            token,
            Ok(GitViewFile {
                path: "a.unknown".into(),
                kind: "text",
                text: Some("const a = 1;\n".into()),
                truncated: false,
                size: 0,
            }),
        );
        assert!(plain.active_tab().unwrap().highlights.is_empty());
    }
}
