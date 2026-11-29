//! Read-only file previews, independent of terminal sessions and Editor drafts.

use std::borrow::Cow;
use std::path::PathBuf;

use app_core::git_view::GitViewFile;
use rune::{El, GrowthSpec, PointerPress, Tx, col, el, row};
use rune_kit::{Kit, Menu, MenuItem, ScrollBar, context_menu};

use crate::editor::backend::{Job, Req};
use crate::editor::navigation::{self, PendingNav};
use crate::theme::{self, Ink};
use crate::{State, View};

const MAX_TABS: usize = 8;

pub enum Content {
    Loading(u64),
    Ready(GitViewFile),
    Error(String),
}

pub struct Tab {
    pub absolute: PathBuf,
    pub checkout: PathBuf,
    pub project_id: String,
    pub relative: String,
    pub failure_view: View,
    pub content: Content,
    pub wrap: bool,
    pub line_starts: Vec<u32>,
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
    /// Existing files are focused without another read; a new tab gets a
    /// unique token so an old reply cannot fill a reopened tab.
    pub fn open(
        &mut self,
        project_id: String,
        checkout: PathBuf,
        relative: String,
        failure_view: View,
    ) -> Result<Option<u64>, &'static str> {
        let absolute = checkout.join(&relative);
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.absolute == absolute) {
            if matches!(tab.content, Content::Loading(_)) {
                tab.failure_view = failure_view;
            }
            self.active = Some(absolute);
            return Ok(None);
        }
        if self.tabs.len() == MAX_TABS {
            return Err("Close a file preview before opening another (8-tab limit)");
        }
        self.next_token = self.next_token.wrapping_add(1);
        let token = self.next_token;
        self.tabs.push(Tab {
            absolute: absolute.clone(),
            checkout,
            project_id,
            relative,
            failure_view,
            content: Content::Loading(token),
            wrap: true,
            line_starts: Vec::new(),
            version: token,
        });
        self.active = Some(absolute);
        Ok(Some(token))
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
                    Content::Ready(file)
                }
                Err(error) => Content::Error(error),
            };
        }
    }

    pub fn reject(&mut self, token: u64) -> Option<(bool, View)> {
        let tab = self
            .tabs
            .iter()
            .find(|tab| matches!(&tab.content, Content::Loading(t) if *t == token))?;
        let path = tab.absolute.clone();
        let failure_view = tab.failure_view;
        let was_active = self.active.as_ref() == Some(&path);
        self.close(&path);
        Some((was_active, failure_view))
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

fn line_starts(text: &str) -> Vec<u32> {
    let mut starts = vec![0];
    starts.extend(
        text.bytes()
            .enumerate()
            .filter_map(|(index, byte)| (byte == b'\n').then_some(index as u32 + 1)),
    );
    starts
}

pub fn show(s: &mut State, project_id: &str, checkout: PathBuf, relative: String, tx: &mut Tx) {
    let absolute = checkout.join(&relative);
    let previous = s.preview.active.clone();
    let token = match s.preview.open(
        project_id.to_owned(),
        checkout.clone(),
        relative.clone(),
        s.view,
    ) {
        Ok(token) => token,
        Err(message) => {
            s.notice = Some(message.into());
            return;
        }
    };
    if let Some(token) = token
        && !s.editor.backend.send(Job::read(
            project_id,
            checkout.clone(),
            crate::editor::state::checkout_key(project_id, &checkout),
            Req::PreviewFile {
                path: relative,
                token,
            },
        ))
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
    let title = tab.relative.rsplit('/').next().unwrap_or(&tab.relative);
    let active = s.view == View::Preview && s.preview.active.as_ref() == Some(&tab.absolute);
    let close_path = tab.absolute.clone();
    let select_path = close_path.clone();
    let menu_path = close_path.clone();
    row()
        .key(format!("preview:{}", tab.absolute.display()))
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
        .label(format!("File preview: {}", tab.relative))
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(
            theme::txt(
                title,
                theme::T12M.lh(16.0),
                if active { ink.text } else { ink.muted },
            )
            .max_w(160.0)
            .truncate_middle()
            .help_when_truncated(tab.relative.clone()),
        )
        .child(
            el().key(format!("close-preview:{}", tab.absolute.display()))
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
    let menu = match target.at {
        Some((x, y)) => context_menu("file-preview", el(), Some(PointerPress { x, y })),
        None => Menu::new("file-preview")
            .anchor("file-preview-options")
            .open(true),
    };
    let (project_id, checkout, relative) = (
        tab.project_id.clone(),
        tab.checkout.clone(),
        tab.relative.clone(),
    );
    let reveal_path = tab.absolute.clone();
    let absolute = reveal_path.to_string_lossy().into_owned();
    let wrap_path = tab.absolute.clone();
    let relative_copy = relative.clone();
    Some(
        menu.item(MenuItem::new("Open in Editor").on_select_tx(
            move |s: &mut State, tx: &mut Tx| {
                s.preview.menu = None;
                navigation::external_open(
                    s,
                    &project_id,
                    &checkout.to_string_lossy(),
                    &relative,
                    None,
                    tx,
                );
            },
        ))
        .separator()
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
        )
        .item(MenuItem::new("Copy Relative Path").on_select_tx(
            move |s: &mut State, tx: &mut Tx| {
                s.preview.menu = None;
                tx.copy(relative_copy.clone());
                s.notice = Some("Copied to clipboard".into());
            },
        ))
        .separator()
        .item(
            MenuItem::new("Word Wrap")
                .checked(tab.wrap)
                .on_select(move |s: &mut State| {
                    s.preview.menu = None;
                    if let Some(tab) = s
                        .preview
                        .tabs
                        .iter_mut()
                        .find(|tab| tab.absolute == wrap_path)
                    {
                        tab.wrap = !tab.wrap;
                    }
                }),
        )
        .on_close(|s: &mut State| s.preview.menu = None)
        .build(&s.editor.kit, layer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(state: &mut PreviewState, name: &str) -> Result<Option<u64>, &'static str> {
        state.open(
            "project".into(),
            "/repo".into(),
            name.into(),
            View::Terminal,
        )
    }

    #[test]
    fn preview_read_drops_a_reply_after_close_and_reopen() {
        let mut state = PreviewState::default();
        let old = open(&mut state, "file.txt").unwrap().unwrap();
        state.close(&"/repo/file.txt".into());
        let current = open(&mut state, "file.txt").unwrap().unwrap();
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
    fn preview_tabs_reuse_files_limit_memory_and_keep_a_neighbor() {
        let mut state = PreviewState::default();
        for i in 0..MAX_TABS {
            open(&mut state, &format!("{i}.txt")).unwrap();
        }
        assert!(open(&mut state, "other.txt").is_err());
        assert_eq!(open(&mut state, "7.txt").unwrap(), None);
        assert_eq!(state.tabs.len(), MAX_TABS);
        state.close(&"/repo/7.txt".into());
        assert_eq!(state.active_tab().unwrap().relative, "6.txt");
        assert!(open(&mut state, "other.txt").unwrap().is_some());
    }

    #[test]
    fn a_duplicate_loading_link_returns_to_the_last_source_if_refused() {
        let mut state = PreviewState::default();
        let token = state
            .open(
                "project".into(),
                "/repo".into(),
                "file.txt".into(),
                View::Bots,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            state
                .open(
                    "project".into(),
                    "/repo".into(),
                    "file.txt".into(),
                    View::Terminal
                )
                .unwrap(),
            None
        );
        assert_eq!(state.reject(token), Some((true, View::Terminal)));
    }
}
