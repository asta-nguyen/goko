//! Files section: the checkout's file tree with filename filtering, the
//! single open document with its draft guard, native text surface with a
//! line-number gutter, markdown preview, content search, and save/discard.
//!
//! The document surface uses Rune's `TextEdit` + `text_input` (IME,
//! clipboard, undo/redo, selection all native). Line numbers are a gutter
//! column fed by the same text; the code owner's `code.rs` can later swap
//! this surface behind the same `OpenDoc` state.

use std::path::Path;

use rune::{El, KeyEvent, Tx, col, row};
use rune_kit::{
    FileNode, Kit, Menu, MenuItem, Placement, ScrollBar, Tree, TreeItem, TreeKey, TreeModel,
    TreeStyle, context_menu,
};

use crate::State;
use crate::confirm::{self, Confirm, Tone};
use crate::editor::backend::Req;
use crate::editor::code::VimCommand;
use crate::editor::draft::{self, DocKind};
use crate::editor::go_to_definition;
use crate::editor::history_layout::PaneKind;
use crate::editor::keyboard;
use crate::editor::navigation::{self, PendingNav};
use crate::editor::pane_layout;
use crate::editor::state::search_state::{IndexStatus, SearchMode};
use crate::editor::state::{
    FileClip, FileDrag, FileMark, FileMenu, InlineEdit, InlineKind, Section,
};
use crate::theme::{self, Ink, T11M_LH, T12, T12M, T12TN};

/// Settings-store key for which side the editor's list asides (Files tree,
/// Changes list, Stashes list) dock on (`left` | `right`), alongside the
/// indent and blame editor preferences.
pub const LIST_ASIDE_SIDE_KEY: &str = "goko.editor.list_side";

const FILES_ACTIONS_KEY: &str = "files-actions";
const CHECKOUT_ROOT_KEY: &str = "files-checkout-root";

/// Search spans the split; the filter and tree actions belong to the aside.
pub fn files_view(s: &State, ink: &Ink, k: &Kit) -> El {
    let mut root = col().grow(1.0).min_w(0.0).h_full().min_h(0.0);
    root = root.child(search_row(s, ink, k));
    // The aside (tree/search) and the editor detail are one horizontal split;
    // `list_aside_side` flips which side the aside docks on, VS Code-style.
    let on_right = pane_layout::docks_right(s);
    let aside = col()
        .w(pane_layout::current(s, PaneKind::FilesAside))
        .h_full()
        .shrink()
        .min_w(pane_layout::PANE_MIN)
        // The 1 px rule faces the editor: right edge when the aside is on
        // the left, left edge when it docks right.
        .border_sides(pane_layout::aside_border(on_right), ink.border)
        .pl(pane_layout::aside_inset(on_right))
        .child(tree_toolbar(s, ink, k))
        .child(
            // Desktop SplitPane parity: the aside shows EITHER the file tree
            // or the content-search results — never both — so the editor
            // always owns whatever width remains (no fixed code column +
            // results column + tree overflowing narrow windows).
            if s.editor.files.search.open {
                search_results(s, ink, k)
            } else {
                tree_pane(s, ink, k)
            }
            .w_full()
            .grow(1.0)
            .min_h(0.0),
        )
        .child(pane_layout::grip(
            s,
            ink,
            PaneKind::FilesAside,
            "Resize file list and editor",
        ));
    let detail = col()
        .grow(1.0)
        .min_w(pane_layout::SIBLING_MIN)
        .h_full()
        .min_h(0.0)
        .child(tab_bar(s, ink))
        .child(doc_bar(s, ink))
        .child(editor_pane(s, ink, k).grow(1.0).min_w(0.0).h_full());
    let mut split = row()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .on_layout_tx(pane_layout::watch_row_width());
    split = if on_right {
        split.child(detail).child(aside)
    } else {
        split.child(aside).child(detail)
    };
    // Its confirmations (Move to Trash, Replace, Stage, Reload) mount above
    // the whole app from `confirm::layer`.
    root.child(split)
}

/// "Reload from disk": a clean doc reloads at once; unsaved edits ask first,
/// since the reload replaces them.
fn ask_reload(st: &mut State) {
    match st.editor.doc.as_ref() {
        Some(doc) if doc.dirty() => st.editor.files.reload_prompt = Some(doc.path.clone()),
        Some(_) => navigation::request_doc_reload(st),
        None => {}
    }
}

/// The reload confirmation's Reload: only for the doc it asked about.
fn confirm_reload(st: &mut State) {
    let asked = st.editor.files.reload_prompt.take();
    let same = st
        .editor
        .doc
        .as_ref()
        .is_some_and(|d| Some(&d.path) == asked.as_ref());
    if same && st.editor.doc_reload.is_none() {
        navigation::request_doc_reload(st);
    }
}

/// The file filter's `on_change`: rebuild the tree for the new text and show it.
/// A search's text, mode, and results stay stored; editing the search box again
/// shows them.
fn on_filter_change(st: &mut State) {
    st.editor.rebuild_file_model();
    st.editor.files.search.open = false;
}

fn tree_toolbar(s: &State, ink: &Ink, k: &Kit) -> El {
    let heading = if s.editor.files.search.open {
        "Search results"
    } else {
        "Files"
    };
    let bar = row()
        .w_full()
        .h(30.0)
        .gap(2.0)
        .items_center()
        .child(
            theme::txt(heading, T12M, ink.text)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(toolbar_icon(&theme::FILE_PLUS, "New File", ink, |st, _| {
            let dir = selected_dir(st);
            ask_for_new(st, &dir, false);
        }))
        .child(toolbar_icon(
            &theme::FOLDER_PLUS,
            "New Folder",
            ink,
            |st, _| {
                let dir = selected_dir(st);
                ask_for_new(st, &dir, true);
            },
        ))
        .child(
            toolbar_icon(&theme::MORE, "File actions", ink, |st, _| {
                st.editor.files.actions_open = !st.editor.files.actions_open;
            })
            .key(FILES_ACTIONS_KEY)
            .expanded(s.editor.files.actions_open),
        );
    let mut controls = col()
        .w_full()
        .px(8.0)
        .pt(4.0)
        .pb(6.0)
        .gap(5.0)
        .child(bar)
        .child(
            rune_kit::TextInput::new(&s.editor.files.filter)
                .placeholder("Filter files")
                .on_edit(|st: &mut State| &mut st.editor.files.filter)
                .on_change(|st: &mut State, _: &mut Tx| on_filter_change(st))
                .build(k)
                .w_full(),
        );
    if !s.editor.files.search.open
        && let Some(checkout) = &s.editor.checkout
    {
        let name = checkout
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Checkout");
        let hot = s.editor.files.drag.as_ref().is_some_and(|drag| {
            drag.target.as_deref() == Some("")
                && s.editor.checkout_key.as_deref() == Some(drag.checkout_key.as_str())
        });
        let tone = if hot { ink.accent } else { ink.muted };
        controls = controls.child(
            row()
                .key(CHECKOUT_ROOT_KEY)
                .role("button")
                .label(format!("Checkout root: {name}"))
                .help("Go to the top of Files. Drop an entry here to move it to the checkout root.")
                .focusable(true)
                .focus_ring(2.0, 1.0, ink.accent)
                .on_press(|st: &mut State, tx: &mut Tx| {
                    if let Some(first) = tree_get(st).visible_id(0) {
                        tx.scroll_into_view_in("files", first);
                    }
                })
                .h(30.0)
                .w_full()
                .px(8.0)
                .gap(7.0)
                .items_center()
                .radius(6.0)
                .fill(if hot {
                    ink.accent.alpha(0.16)
                } else {
                    ink.panel
                })
                .border(
                    1.0,
                    if hot {
                        ink.accent.alpha(0.75)
                    } else {
                        ink.border
                    },
                )
                .hover_border(tone)
                .child(theme::ic(&rune_kit::glyphs::FOLDER_OPEN, 15.0, tone))
                .child(
                    theme::txt(name, T12M, if hot { tone } else { ink.text })
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(theme::txt(
                    if hot { "Move here" } else { "Root" },
                    T11M_LH,
                    tone,
                )),
        );
        if s.editor.files.truncated {
            controls = controls.child(theme::txt(
                "File list limited to 20,000 entries.",
                theme::T11,
                ink.muted,
            ));
        }
    }
    controls
}

/// The always-visible search box with its search mode and index status;
/// in Text mode, its `Aa`/`ab`/`.*` toggles, the path filters and the
/// replace row.
fn search_row(s: &State, ink: &Ink, k: &Kit) -> El {
    let search = &s.editor.files.search;
    let text_mode = search.mode == SearchMode::Content;
    let placeholder = if text_mode {
        "Search in files"
    } else {
        "Search by context"
    };
    // Wraps: in a narrow pane the toggles and the mode switch drop to a
    // second line instead of running past its edge.
    let mut bar = row()
        .w_full()
        .min_h(38.0)
        .py(5.0)
        .px(10.0)
        .gap(6.0)
        .flex_wrap()
        .items_center();
    bar = bar.child(
        rune_kit::TextInput::new(&s.editor.files.search_edit)
            .placeholder(placeholder)
            .leading_icon(&rune_kit::glyphs::SEARCH)
            .on_edit(|st: &mut State| -> &mut rune::edit::TextEdit {
                &mut st.editor.files.search_edit
            })
            .on_change(|st: &mut State, tx: &mut Tx| {
                crate::editor::search::on_query_change(st, tx);
            })
            .build(k)
            .grow(1.0)
            .shrink()
            // Measured from nothing, so the bar wraps only when the
            // toggles and the box's 90 pt really don't fit.
            .flex_basis(0.0)
            .min_w(90.0)
            .max_w(400.0),
    );
    if text_mode {
        let o = search.options;
        bar = bar
            .child(
                theme::search_toggle("Aa", "Match case", "", o.case_sensitive, ink).on_press(
                    |st: &mut State, tx: &mut Tx| {
                        crate::editor::search::toggle(st, tx, |o| &mut o.case_sensitive)
                    },
                ),
            )
            .child(
                theme::search_toggle("ab", "Match whole word", "", o.whole_word, ink).on_press(
                    |st: &mut State, tx: &mut Tx| {
                        crate::editor::search::toggle(st, tx, |o| &mut o.whole_word)
                    },
                ),
            )
            .child(
                theme::search_toggle(".*", "Use regular expression", "", o.regex, ink).on_press(
                    |st: &mut State, tx: &mut Tx| {
                        crate::editor::search::toggle(st, tx, |o| &mut o.regex)
                    },
                ),
            )
            .child(
                theme::search_toggle(
                    "⋯",
                    "Files to include and exclude",
                    "",
                    search.filters_open,
                    ink,
                )
                .on_press(|st: &mut State, tx: &mut Tx| {
                    let search = &mut st.editor.files.search;
                    search.filters_open = !search.filters_open;
                    if !search.filters_open {
                        st.editor.files.search_fields.include.replace_text("");
                        st.editor.files.search_fields.exclude.replace_text("");
                        crate::editor::search::rearm(st, tx);
                    }
                }),
            )
            .child(
                theme::search_toggle("⇄", "Replace in files", "", search.replace_open, ink)
                    .on_press(|st: &mut State| {
                        let search = &mut st.editor.files.search;
                        search.replace_open = !search.replace_open;
                    }),
            );
    }
    bar = bar.child(mode_switch(search.mode, k));
    let status = if search.mode == SearchMode::Concept {
        status_line(&search.index)
    } else {
        None
    };
    if let Some(text) = status {
        let color = if matches!(search.index, IndexStatus::Failed(_)) {
            ink.danger
        } else {
            ink.muted
        };
        bar = bar.child(
            theme::txt(&text, T11M_LH, color)
                .min_w(0.0)
                .shrink()
                .truncate_middle(),
        );
    }
    let mut rows = col()
        .w_full()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
        .child(bar);
    if text_mode && search.filters_open {
        rows = rows.child(filter_row(s, ink, k));
    }
    if text_mode && search.replace_open {
        rows = rows.child(replace_row(s, ink, k));
    }
    rows
}

/// Text search's path filters: comma-separated globs.
fn filter_row(s: &State, ink: &Ink, k: &Kit) -> El {
    let input = |edit: &rune::edit::TextEdit,
                 placeholder: &'static str,
                 get: fn(&mut State) -> &mut rune::edit::TextEdit| {
        rune_kit::TextInput::new(edit)
            .placeholder(placeholder)
            .on_edit(get)
            .on_change(|st: &mut State, tx: &mut Tx| crate::editor::search::rearm(st, tx))
            .build(k)
            .grow(1.0)
            .shrink()
            .min_w(80.0)
            .max_w(320.0)
    };
    row()
        .w_full()
        .px(10.0)
        .pb(6.0)
        .gap(6.0)
        .items_center()
        .child(theme::txt("Include", T11M_LH, ink.muted).shrink())
        .child(input(
            &s.editor.files.search_fields.include,
            "e.g. src/**, *.rs",
            |st| &mut st.editor.files.search_fields.include,
        ))
        .child(theme::txt("Exclude", T11M_LH, ink.muted).shrink())
        .child(input(
            &s.editor.files.search_fields.exclude,
            "e.g. dist, *.min.js",
            |st| &mut st.editor.files.search_fields.exclude,
        ))
}

/// The replacement field and Replace all (which asks first).
fn replace_row(s: &State, ink: &Ink, k: &Kit) -> El {
    let search = &s.editor.files.search;
    let ready = search
        .results
        .as_ref()
        .is_some_and(|r| !r.matches.is_empty())
        && search.issued.is_some()
        && !search.replacing
        && !search.searching;
    let label = if search.replacing {
        "Replacing…"
    } else {
        "Replace all"
    };
    let mut button = theme::btn_sm(label, None, true, ink);
    if ready {
        button = button.on_press(|st: &mut State| crate::editor::search::ask_replace(st));
    } else {
        button = button.opacity(0.5);
    }
    row()
        .w_full()
        .px(10.0)
        .pb(6.0)
        .gap(6.0)
        .items_center()
        .child(theme::txt("Replace", T11M_LH, ink.muted).shrink())
        .child(
            rune_kit::TextInput::new(&s.editor.files.search_fields.replace)
                .placeholder(if search.options.regex {
                    "Replace with ($1 for a group)"
                } else {
                    "Replace with"
                })
                .on_edit(|st: &mut State| -> &mut rune::edit::TextEdit {
                    &mut st.editor.files.search_fields.replace
                })
                .build(k)
                .grow(1.0)
                .shrink()
                .min_w(90.0)
                .max_w(400.0),
        )
        .child(button)
}

/// The `Text | Context` switch: a radio group named `Search mode` whose
/// selected option is exposed. `Text` is `SearchMode::Content`, `Context` is
/// `SearchMode::Concept`.
fn mode_switch(mode: SearchMode, k: &Kit) -> El {
    rune_kit::SegmentedControl::new(
        &["Text", "Context"],
        Some(usize::from(mode == SearchMode::Concept)),
    )
    .label("Search mode")
    .fit()
    .on_pick(|st: &mut State, index: usize, tx: &mut Tx| {
        let mode = if index == 0 {
            SearchMode::Content
        } else {
            SearchMode::Concept
        };
        crate::editor::search::set_mode(st, tx, mode);
    })
    .build(k)
}

fn status_line(status: &IndexStatus) -> Option<String> {
    match status {
        IndexStatus::Idle => None,
        IndexStatus::Building { total: 0, .. } => Some("Indexing…".into()),
        IndexStatus::Building { done, total } => Some(format!("Indexing {done}/{total} files")),
        IndexStatus::Truncated => Some(format!(
            "Indexed the first {} files",
            app_core::code_index::MAX_INDEXED_FILES
        )),
        IndexStatus::Failed(reason) => Some(format!("Context search unavailable: {reason}")),
    }
}

/// One icon-only toolbar button, labelled and with a tooltip.
fn toolbar_icon(
    icon: &'static rune::Icon,
    label: &'static str,
    ink: &Ink,
    on_press: fn(&mut State, &mut Tx),
) -> El {
    rune::el()
        .key(format!("files-tool:{label}"))
        .size(28.0, 28.0)
        .radius(8.0)
        .center()
        .role("button")
        .label(label)
        .child(theme::ic(icon, 16.0, ink.text))
        .hover(ink.text.alpha(0.08))
        .press(ink.text.alpha(0.12))
        .press_scale(0.95)
        .motion(theme::STATE_SPRING)
        .help(label)
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .on_press(on_press)
}

/// The folder a new entry goes in: the selected folder, the folder of the
/// selected file, or the checkout root (`""`).
fn selected_dir(s: &State) -> String {
    s.editor
        .files
        .model
        .cursor()
        .map(|id| entry_dir(tree_get(s), id))
        .unwrap_or_default()
}

/// `id` itself when it is a folder, else the folder it sits in.
fn entry_dir(model: &TreeModel<FileNode<FileMark>>, id: &str) -> String {
    match (is_folder(model, id), id.rsplit_once('/')) {
        (true, _) => id.to_string(),
        (false, Some((dir, _))) => dir.to_string(),
        (false, None) => String::new(),
    }
}

fn is_folder(model: &TreeModel<FileNode<FileMark>>, id: &str) -> bool {
    model
        .get(id)
        .is_some_and(|n| n.dir || matches!(n.data, Some(FileMark::IgnoredDir | FileMark::EmptyDir)))
}

/// Start naming a new file or folder in `dir`, in a field on a new row of
/// the tree itself. A name with `/` makes the folders on the way.
fn ask_for_new(s: &mut State, dir: &str, folder: bool) {
    if s.editor.checkout.is_none() {
        return;
    }
    // The new row has to be seen: a filter or a search would hide it.
    if !s.editor.files.filter.text.is_empty() {
        s.editor.files.filter = rune::edit::TextEdit::new("");
    }
    s.editor.files.search.open = false;
    keyboard::clear_edit_focuses(s);
    let mut edit = rune::edit::TextEdit::new("");
    edit.focused = true;
    let kind = InlineKind::New {
        dir: dir.to_string(),
        folder,
    };
    s.editor.files.scroll_to = Some(kind.row_id());
    s.editor.files.inline = Some(InlineEdit { kind, edit });
    s.editor.rebuild_file_model();
}

/// Enter in the tree's name field: create or rename, then close the field.
pub fn submit_inline(s: &mut State) {
    let Some(inline) = s.editor.files.inline.take() else {
        return;
    };
    let name = inline.edit.text.trim().to_string();
    s.editor.rebuild_file_model();
    match inline.kind {
        InlineKind::New { dir, folder } => submit_new(s, &dir, folder, &name),
        InlineKind::Rename { id } => {
            submit_rename(s, &id, &name);
            tree_get_mut(s).select(&id);
        }
    }
}

/// Escape in the tree's name field: drop the field and its blank row.
pub fn cancel_inline(s: &mut State) {
    if s.editor.files.inline.take().is_some() {
        s.editor.rebuild_file_model();
    }
}

/// The field a new name is typed in, drawn in place of a tree row's label.
fn inline_field(s: &State, ink: &Ink) -> Option<(String, El)> {
    let inline = s.editor.files.inline.as_ref()?;
    let placeholder = match &inline.kind {
        InlineKind::New { folder: false, .. } => "File name, or path/with/folders",
        InlineKind::New { folder: true, .. } => "Folder name",
        InlineKind::Rename { .. } => "New name",
    };
    let field = rune::text_input(&inline.edit, T12.lh(18.0))
        .single_line()
        .key("files-inline-name")
        .label(placeholder)
        .placeholder(placeholder, ink.muted)
        .color(ink.text)
        .caret(ink.text, ink.accent.alpha(0.3))
        .h(20.0)
        .px(4.0)
        .radius(4.0)
        .fill(ink.bg)
        .border(1.0, ink.accent)
        .on_edit(|st: &mut State| -> &mut rune::edit::TextEdit {
            let files = &mut st.editor.files;
            if files.inline.is_none() {
                // The field outlived its state for a frame: type into a
                // throwaway rather than nowhere.
                files.inline = Some(InlineEdit {
                    kind: InlineKind::Rename { id: String::new() },
                    edit: rune::edit::TextEdit::new(""),
                });
            }
            &mut files.inline.as_mut().unwrap().edit
        })
        .on_input_key(|st: &mut State, ev: &KeyEvent, _tx: &mut Tx| -> bool {
            match ev.key {
                rune::Key::Enter => {
                    submit_inline(st);
                    true
                }
                rune::Key::Escape => {
                    cancel_inline(st);
                    true
                }
                _ => false,
            }
        });
    Some((inline.kind.row_id(), field))
}

/// Send the create. The new entry opens in the tree once the list re-reads.
pub fn submit_new(s: &mut State, dir: &str, folder: bool, name: &str) {
    s.close_sidebar_input();
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    let req = Req::CreateEntry {
        dir: dir.to_string(),
        name: name.to_string(),
        folder,
    };
    if !s.editor.enqueue_write(checkout, key, req) {
        files_queue_full(s);
    }
}

/// Re-issue the file list for the current checkout (manual refresh).
pub fn refresh_files(s: &mut State) {
    let Some(checkout) = s.editor.checkout.clone() else {
        return;
    };
    let Some(key) = s.editor.checkout_key.clone() else {
        return;
    };
    s.editor.files.loading = true;
    s.editor.files.error = None;
    if !s.editor.enqueue_read(checkout, key, Req::FileList) {
        // The queue refused: no reply will ever clear the flag — settle it
        // here and say why instead of pinning "Loading files…" forever.
        s.editor.files.loading = false;
        files_queue_full(s);
    }
}

/// Queue-refusal surfacing, mirroring `changes::queue_full`: the section
/// error plus the global notice. The draft/doc/identity are untouched.
fn files_queue_full(s: &mut State) {
    let text = "Backend queue is full — try again".to_string();
    s.editor.files.error = Some(text.clone());
    s.editor.notice = Some(crate::editor::state::Notice { text, stale: false });
}

fn tree_pane(s: &State, ink: &Ink, k: &Kit) -> El {
    if s.editor.files.model_checkout != s.editor.checkout_key || tree_get(s).is_empty() {
        let (label, tone) = if s.editor.files.loading {
            ("Loading files…".to_string(), ink.muted)
        } else if let Some(err) = &s.editor.files.error {
            (err.clone(), ink.danger)
        } else if !s.editor.files.filter.text.is_empty() {
            ("No matching files".to_string(), ink.muted)
        } else {
            ("No files".to_string(), ink.muted)
        };
        return col()
            .grow(1.0)
            .min_w(0.0)
            .px(12.0)
            .items_center()
            .justify_center()
            .child(theme::msg_center(&label, T12, tone));
    }
    let dim = ink.muted;
    let accent = ink.accent;
    let drop_target = s
        .editor
        .files
        .drag
        .as_ref()
        .filter(|drag| s.editor.checkout_key.as_deref() == Some(drag.checkout_key.as_str()))
        .and_then(|drag| drag.target.clone());
    let inline = inline_field(s, ink);
    let drop_in = s.editor.files.drop_target.clone();
    let tree = Tree::new(tree_get, tree_get_mut, FileNode::label)
        .row(move |node, row| {
            let mut item = TreeItem::file(node, row);
            if let Some((id, field)) = &inline
                && id == row.id
            {
                if node.name.is_empty() {
                    // The blank row for a new entry: a file or folder icon.
                    item = match node.data {
                        Some(FileMark::EmptyDir) => item.icon(&rune_kit::glyphs::FOLDER),
                        _ => item.icon(&rune_kit::glyphs::FILE_TEXT),
                    };
                }
                return item.editor(field.clone());
            }
            if drop_in.as_deref() == Some(row.id) {
                return item
                    .icon_color(accent)
                    .label_color(accent)
                    .trailing(theme::txt("Copy here", T11M_LH, accent).mr(5.0));
            }
            let item = match node.data {
                Some(FileMark::Tracked) | None => item,
                // Ignored by Git: dimmed like VS Code; a collapsed ignored
                // directory keeps its folder icon.
                Some(FileMark::Ignored) => item.label_color(dim).icon_color(dim),
                Some(FileMark::IgnoredDir) => item
                    .icon(&rune_kit::glyphs::FOLDER)
                    .label_color(dim)
                    .icon_color(dim),
                // A folder made here that holds nothing yet.
                Some(FileMark::EmptyDir) => item.icon(&rune_kit::glyphs::FOLDER),
            };
            if drop_target.as_deref() == Some(row.id) {
                item.icon_color(accent)
                    .label_color(accent)
                    .trailing(theme::txt("Move here", T11M_LH, accent).mr(5.0))
            } else {
                item
            }
        })
        // Press/double-press still route through these — `.on_key` below
        // replaces only the kit's key dispatch, not the row click handlers.
        .on_select(|st: &mut State, id: &str, tx: &mut Tx| {
            // Desktop parity: activating a file row opens it — a plain click
            // moves the cursor (this callback) and Enter/double-click routes
            // through `on_open`. Both land in the draft guard via `open_doc`.
            tree_activate(st, id, tx);
        })
        .on_open(|st: &mut State, id: &str, tx: &mut Tx| {
            // Re-activating the already-selected file (Enter/Space or a
            // double-click) still opens — same-file requests only reveal.
            tree_activate(st, id, tx);
        })
        .on_row_drag(file_drag)
        .style(TreeStyle::from_kit(k))
        .build(s, k)
        .on_key(tree_key)
        // A row has no handler of its own for this press, so it lands here:
        // the element under the pointer names the row.
        .on_secondary_press(|_: &mut State, p: rune::PointerPress, tx: &mut Tx| {
            tx.element_at(p.x, p.y, move |st: &mut State, picked, _tx: &mut Tx| {
                // Below the last row the menu is the checkout root's.
                let id = picked
                    .and_then(|e| row_id(tree_get(st), e.path()))
                    .unwrap_or_default();
                if !id.is_empty() {
                    tree_get_mut(st).select(&id);
                }
                st.editor.files.menu = Some(FileMenu { id, x: p.x, y: p.y });
            });
        });
    // Files dragged in from Finder or Explorer are copied into the folder
    // under the pointer (a file's own folder), or the root below the rows.
    let root_hover = s.editor.files.drop_target.as_deref() == Some("");
    let mut tree = col()
        .key("files-drop")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(tree.grow(1.0).min_h(0.0))
        .on_drop_files(
            |st: &mut State, paths: &[std::path::PathBuf], tx: &mut Tx| {
                let paths = paths.to_vec();
                let at = tx.drop_point();
                st.editor.files.drop_target = None;
                let Some(at) = at else {
                    copy_paths(st, paths, "");
                    return;
                };
                tx.element_at_with(
                    at.window_x,
                    at.window_y,
                    rune::Pick::default().interactive(true),
                    move |st: &mut State, picked, _| {
                        let dir = drop_dir(st, picked.as_ref());
                        copy_paths(st, paths, &dir);
                    },
                );
            },
        )
        .on_drop_move(|_: &mut State, at: rune::PointerEvent, tx: &mut Tx| {
            tx.element_at_with(
                at.window_x,
                at.window_y,
                rune::Pick::default().interactive(true),
                |st: &mut State, picked, _| {
                    let dir = drop_dir(st, picked.as_ref());
                    if st.editor.files.drop_target.as_deref() != Some(dir.as_str()) {
                        st.editor.files.drop_target = Some(dir);
                    }
                },
            );
        })
        .on_drop_hover(|st: &mut State, over: bool, _tx: &mut Tx| {
            if !over {
                st.editor.files.drop_target = None;
            } else if st.editor.files.drop_target.is_none() {
                st.editor.files.drop_target = Some(String::new());
            }
        });
    if root_hover {
        tree = tree.outline(1.0, -1.0, accent);
    }
    tree
}

/// The folder a file drop lands in: the folder row under the pointer, the
/// folder of a file row, or the root.
fn drop_dir(s: &State, picked: Option<&rune::Picked>) -> String {
    match files_row(s, picked) {
        Some(id) => entry_dir(tree_get(s), &id),
        None => String::new(),
    }
}

/// The tree row an element path belongs to: `…/rows/<row id>/<part>`. A row id
/// holds slashes of its own, so Rune writes it as one `#!` segment with `%2F`
/// for `/` and `%25` for `%`; decode it back to the model's id.
fn row_id(model: &TreeModel<FileNode<FileMark>>, path: &str) -> Option<String> {
    let segment = path.split_once("/rows/")?.1.split('/').next()?;
    let id = match segment.strip_prefix("#!") {
        Some(escaped) => escaped.replace("%2F", "/").replace("%25", "%"),
        None => segment.to_string(),
    };
    model.contains(&id).then_some(id)
}

fn file_drag(s: &mut State, id: &str, drag: &mut rune::Drag, tx: &mut Tx) {
    let [x, y] = drag.window_point();
    match drag.phase {
        rune::Phase::Down => {
            s.editor.files.drag = s.editor.checkout_key.clone().map(|key| FileDrag {
                checkout_key: key,
                source: id.to_owned(),
                target: None,
            });
        }
        rune::Phase::Move => {
            tx.element_at_with(
                x,
                y,
                rune::Pick::default().interactive(true),
                |st: &mut State, picked, _| {
                    let Some(drag) = st.editor.files.drag.as_ref() else {
                        return;
                    };
                    let target = move_target(st, drag, picked.as_ref());
                    st.editor.files.drag.as_mut().unwrap().target = target;
                },
            );
        }
        rune::Phase::Up => {
            if let Some(active) = s.editor.files.drag.take()
                && !drag.cancelled()
                && drag.dx.hypot(drag.dy) >= 4.0
            {
                tx.element_at_with(
                    x,
                    y,
                    rune::Pick::default().interactive(true),
                    move |st: &mut State, picked, _| {
                        if let Some(target) = move_target(st, &active, picked.as_ref())
                            && let Some(checkout) = &st.editor.checkout
                        {
                            let directory = checkout.join(target);
                            submit_move(st, &active.checkout_key, &active.source, directory);
                        }
                    },
                );
            }
        }
    }
}

fn files_row(s: &State, picked: Option<&rune::Picked>) -> Option<String> {
    let path = picked?.path();
    path.contains("/files/viewport/rows/").then_some(())?;
    row_id(tree_get(s), path)
}

fn move_target(s: &State, drag: &FileDrag, picked: Option<&rune::Picked>) -> Option<String> {
    if s.view != crate::View::Editor
        || s.editor.section != Section::Files
        || s.editor.checkout_key.as_deref() != Some(drag.checkout_key.as_str())
        || s.editor.files.model_checkout != s.editor.checkout_key
        || s.editor.files.search.open
    {
        return None;
    }
    let parent = drag.source.rsplit_once('/').map(|(dir, _)| dir);
    if picked?.key() == Some(CHECKOUT_ROOT_KEY) {
        return parent.map(|_| String::new());
    }
    files_row(s, picked).filter(|target| {
        is_folder(tree_get(s), target)
            && *target != drag.source
            && !target.starts_with(&format!("{}/", drag.source))
            && parent != Some(target.as_str())
            && !target
                .split('/')
                .any(|part| part.eq_ignore_ascii_case(".git"))
    })
}

/// The row context menu: copy the path, show it in Finder, rename it.
pub fn menu_layer(s: &State, layer: &mut Vec<El>) -> Option<El> {
    if s.view != crate::View::Editor || s.editor.section != Section::Files {
        return None;
    }
    if s.editor.files.actions_open {
        let can_move = s.editor.files.model_checkout == s.editor.checkout_key
            && tree_get(s).cursor().is_some()
            && !s.editor.files.search.open;
        return Some(
            Menu::new("files-actions-menu")
                .anchor(FILES_ACTIONS_KEY)
                .placement(Placement::BottomEnd)
                .open(true)
                .on_close(|st: &mut State| st.editor.files.actions_open = false)
                .item(
                    MenuItem::new("Move…")
                        .icon(&rune_kit::glyphs::FOLDER_OPEN)
                        .disabled(!can_move)
                        .on_select_tx(|st: &mut State, tx: &mut Tx| {
                            st.editor.files.actions_open = false;
                            if let Some(id) = tree_get(st).cursor().map(str::to_owned) {
                                choose_move_folder(st, &id, tx);
                            }
                        }),
                )
                .separator()
                .item(
                    MenuItem::new("Refresh")
                        .icon(&theme::REFRESH)
                        .on_select(|st: &mut State| {
                            st.editor.files.actions_open = false;
                            refresh_files(st);
                        }),
                )
                .item(
                    MenuItem::new("Collapse All")
                        .icon(&theme::COLLAPSE_ALL)
                        .on_select(|st: &mut State| {
                            st.editor.files.actions_open = false;
                            tree_get_mut(st).collapse_all();
                        }),
                )
                .build(&s.editor.kit, layer),
        );
    }
    let menu = s.editor.files.menu.as_ref()?;
    let checkout = s.editor.checkout.as_ref()?;
    if menu.id.is_empty() {
        return Some(root_menu(s, menu, checkout, layer));
    }
    if !tree_get(s).contains(&menu.id) {
        return None;
    }
    let absolute = checkout.join(&menu.id);
    let (new_dir, new_dir2) = (
        entry_dir(tree_get(s), &menu.id),
        entry_dir(tree_get(s), &menu.id),
    );
    let (full, relative, reveal_path, id, trash_id) = (
        absolute.to_string_lossy().into_owned(),
        menu.id.clone(),
        absolute,
        menu.id.clone(),
        menu.id.clone(),
    );
    let at = rune::PointerPress {
        x: menu.x,
        y: menu.y,
    };
    let move_id = id.clone();
    let (dup_id, cut_id, copy_id) = (id.clone(), id.clone(), id.clone());
    let paste_dir = entry_dir(tree_get(s), &id);
    let can_paste = clipboard(s).is_some();
    // Wide enough for "Move to Trash…" beside its shortcut.
    let mut row_menu = context_menu("files-row", rune::el(), Some(at))
        .min_width(230.0)
        .item(
            MenuItem::new("Copy Path").on_select_tx(move |st: &mut State, tx: &mut Tx| {
                st.editor.files.menu = None;
                tx.copy(full.clone());
                st.notice = Some("Copied to clipboard".into());
            }),
        )
        .item(MenuItem::new("Copy Relative Path").on_select_tx(
            move |st: &mut State, tx: &mut Tx| {
                st.editor.files.menu = None;
                tx.copy(relative.clone());
                st.notice = Some("Copied to clipboard".into());
            },
        ))
        .item(
            MenuItem::new("Reveal in Finder").on_select(move |st: &mut State| {
                st.editor.files.menu = None;
                reveal(&reveal_path);
            }),
        );
    if !s.editor.folder_project && tree_get(s).get(&menu.id).is_some_and(|node| !node.dir) {
        let history_id = id.clone();
        row_menu = row_menu.item(MenuItem::new("Show History").on_select_tx(
            move |st: &mut State, tx: &mut Tx| {
                st.editor.files.menu = None;
                crate::editor::history::open_file_history(st, &history_id, tx);
            },
        ));
    }
    Some(
        row_menu
            .separator()
            .item(MenuItem::new("New File…").on_select(move |st: &mut State| {
                st.editor.files.menu = None;
                ask_for_new(st, &new_dir, false);
            }))
            .item(
                MenuItem::new("New Folder…").on_select(move |st: &mut State| {
                    st.editor.files.menu = None;
                    ask_for_new(st, &new_dir2, true);
                }),
            )
            .separator()
            .item(MenuItem::new("Rename…").shortcut(rename_label()).on_select(
                move |st: &mut State| {
                    st.editor.files.menu = None;
                    ask_for_rename(st, &id);
                },
            ))
            .item(
                MenuItem::new("Duplicate")
                    .shortcut(theme::primary_chord_label("D", false))
                    .on_select(move |st: &mut State| {
                        st.editor.files.menu = None;
                        duplicate(st, &dup_id);
                    }),
            )
            .separator()
            .item(
                MenuItem::new("Cut")
                    .shortcut(theme::primary_chord_label("X", false))
                    .on_select(move |st: &mut State| {
                        st.editor.files.menu = None;
                        put_on_clipboard(st, &cut_id, true);
                    }),
            )
            .item(
                MenuItem::new("Copy")
                    .shortcut(theme::primary_chord_label("C", false))
                    .on_select(move |st: &mut State| {
                        st.editor.files.menu = None;
                        put_on_clipboard(st, &copy_id, false);
                    }),
            )
            .item(
                MenuItem::new("Paste")
                    .shortcut(theme::primary_chord_label("V", false))
                    .disabled(!can_paste)
                    .on_select_tx(move |st: &mut State, tx: &mut Tx| {
                        st.editor.files.menu = None;
                        paste(st, &paste_dir, tx);
                    }),
            )
            .item(
                MenuItem::new("Move…").on_select_tx(move |st: &mut State, tx: &mut Tx| {
                    st.editor.files.menu = None;
                    choose_move_folder(st, &move_id, tx);
                }),
            )
            .separator()
            .item(
                MenuItem::new("Move to Trash…")
                    .shortcut(trash_label())
                    .danger(true)
                    .on_select(move |st: &mut State| {
                        st.editor.files.menu = None;
                        ask_trash(st, &trash_id);
                    }),
            )
            .on_close(|st: &mut State| st.editor.files.menu = None)
            .build(&s.editor.kit, layer),
    )
}

/// F2 off macOS; ⌘↵ there, where F2 needs the fn key on most keyboards.
fn rename_label() -> String {
    if cfg!(target_os = "macos") {
        theme::primary_chord_label("↵", false)
    } else {
        "F2".to_string()
    }
}

fn trash_label() -> String {
    if cfg!(target_os = "macos") {
        theme::primary_chord_label("⌫", false)
    } else {
        "Delete".to_string()
    }
}

/// The menu for the space below the rows: what to do in the checkout root.
fn root_menu(s: &State, menu: &FileMenu, checkout: &std::path::Path, layer: &mut Vec<El>) -> El {
    let at = rune::PointerPress {
        x: menu.x,
        y: menu.y,
    };
    let root = checkout.to_path_buf();
    context_menu("files-root", rune::el(), Some(at))
        .item(MenuItem::new("New File…").on_select(|st: &mut State| {
            st.editor.files.menu = None;
            ask_for_new(st, "", false);
        }))
        .item(MenuItem::new("New Folder…").on_select(|st: &mut State| {
            st.editor.files.menu = None;
            ask_for_new(st, "", true);
        }))
        .item(
            MenuItem::new("Paste")
                .shortcut(theme::primary_chord_label("V", false))
                .disabled(clipboard(s).is_none())
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    st.editor.files.menu = None;
                    paste(st, "", tx);
                }),
        )
        .separator()
        .item(
            MenuItem::new("Reveal in Finder").on_select(move |st: &mut State| {
                st.editor.files.menu = None;
                reveal(&root);
            }),
        )
        .item(MenuItem::new("Refresh").on_select(|st: &mut State| {
            st.editor.files.menu = None;
            refresh_files(st);
        }))
        .item(MenuItem::new("Collapse All").on_select(|st: &mut State| {
            st.editor.files.menu = None;
            tree_get_mut(st).collapse_all();
        }))
        .on_close(|st: &mut State| st.editor.files.menu = None)
        .build(&s.editor.kit, layer)
}

/// Show `path` selected in the system file manager.
// ponytail: macOS `open -R`, Windows `explorer /select,`; elsewhere the
// folder opens, with no selection.
pub(crate) fn reveal(path: &std::path::Path) {
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("explorer");
        c.arg(format!("/select,{}", path.display()));
        c
    };
    #[cfg(not(windows))]
    let mut command = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    if let Ok(mut child) = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// A file operation may not move a registered project or an ancestor of one.
fn blocks_project_root(s: &State, path: &str) -> bool {
    let Some(checkout) = &s.editor.checkout else {
        return false;
    };
    let target = checkout.join(path);
    s.editor
        .projects
        .iter()
        .any(|project| Path::new(&project.project.root).starts_with(&target))
}

/// Rename in place: the row's label turns into a field holding the name,
/// with the part before the extension selected, as file managers do.
fn ask_for_rename(s: &mut State, id: &str) {
    if !allow_path_change(s, id, "renaming") {
        return;
    }
    cancel_inline(s);
    keyboard::clear_edit_focuses(s);
    let name = id.rsplit('/').next().unwrap_or(id);
    let mut edit = rune::edit::TextEdit::new(name);
    let stem = match name.rfind('.') {
        Some(i) if i > 0 && !is_folder(tree_get(s), id) => i,
        _ => name.len(),
    };
    edit.set_selection(0, stem);
    edit.focused = true;
    s.editor.files.inline = Some(InlineEdit {
        kind: InlineKind::Rename { id: id.to_string() },
        edit,
    });
}

fn choose_move_folder(s: &mut State, id: &str, tx: &mut Tx) {
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    if !allow_path_change(s, id, "moving") {
        return;
    }
    let id = id.to_owned();
    tx.open_folder(
        rune::file_dialog::FileDialogOptions {
            title: format!("Move {} to a folder", id.rsplit('/').next().unwrap_or(&id)),
            directory: Some(checkout),
            ..Default::default()
        },
        move |st: &mut State, result: rune::file_dialog::FileDialogResult, _tx: &mut Tx| {
            match result {
                Ok(Some(directory)) => submit_move(st, &key, &id, directory),
                Ok(None) => {}
                Err(e) => st.notice = Some(e.to_string()),
            }
        },
    );
}

fn submit_move(s: &mut State, key: &str, id: &str, directory: std::path::PathBuf) {
    if s.view != crate::View::Editor
        || s.editor.section != Section::Files
        || s.editor.checkout_key.as_deref() != Some(key)
        || s.editor.files.model_checkout.as_deref() != Some(key)
        || !tree_get(s).contains(id)
        || !allow_path_change(s, id, "moving")
    {
        return;
    }
    if let Some(checkout) = s.editor.checkout.clone()
        && !s.editor.enqueue_write(
            checkout,
            key.to_owned(),
            Req::MovePath {
                path: id.to_owned(),
                directory,
            },
        )
    {
        files_queue_full(s);
    }
}

fn allow_path_change(s: &mut State, id: &str, action: &str) -> bool {
    if blocks_project_root(s, id) {
        s.notice = Some(
            "This folder contains a registered project; remove it from the sidebar instead.".into(),
        );
        return false;
    }
    let under = format!("{id}/");
    if s.editor
        .dirty_paths()
        .iter()
        .any(|p| p == id || p.starts_with(&under))
    {
        s.notice = Some(format!(
            "save or discard the changes in {id} before {action} it"
        ));
        return false;
    }
    true
}

/// The Files section's open confirmation: Move to Trash, Replace in files,
/// Stage with conflict markers, or Reload from disk.
pub(crate) fn confirm(s: &State) -> Option<Confirm> {
    if s.view != crate::View::Editor || s.editor.section != Section::Files {
        return None;
    }
    trash_confirm(s)
        .or_else(|| replace_confirm(s))
        .or_else(|| stage_confirm(s))
        .or_else(|| reload_confirm(s))
}

/// Move to Trash: names the entry, and says it can be put back.
fn trash_confirm(s: &State) -> Option<Confirm> {
    let id = s.editor.files.delete_prompt.clone()?;
    let name = id.rsplit('/').next().unwrap_or(&id).to_string();
    let folder = tree_get(s).get(&id).is_some_and(|n| n.dir);
    Some(
        Confirm::new(
            "files-trash",
            format!("Move {} to the Trash?", confirm::short(&name)),
            confirm::dismiss(|st: &mut State| st.editor.files.delete_prompt = None),
        )
        .detail(id.clone())
        .line(if folder {
            "The folder and everything in it go to the Trash. You can put them back from there."
        } else {
            "You can put it back from the Trash."
        })
        .cancel_key("files-trash-cancel")
        .choice(
            "Move to Trash",
            Tone::Danger,
            confirm::act(move |st: &mut State| {
                st.editor.files.delete_prompt = None;
                submit_trash(st, &id);
            }),
        )
        .key("files-trash-confirm")
        .enter_confirms(),
    )
}

/// Replace all: how many matches in how many files, and that it writes the
/// files on disk.
fn replace_confirm(s: &State) -> Option<Confirm> {
    let prompt = s.editor.files.search.replace_prompt.as_ref()?;
    let files = prompt.paths.len();
    let with = if prompt.replacement.is_empty() {
        "nothing (delete them)".to_string()
    } else {
        format!("“{}”", prompt.replacement)
    };
    let mut body = format!(
        "{} {} of “{}” are replaced with {with}. This changes the files on disk.",
        prompt.matches,
        if prompt.matches == 1 {
            "match"
        } else {
            "matches"
        },
        prompt.query.query,
    );
    if prompt.truncated {
        body.push_str(" Only the files listed in the results are changed.");
    }
    Some(
        Confirm::new(
            "files-replace",
            format!(
                "Replace in {files} {}?",
                if files == 1 { "file" } else { "files" }
            ),
            confirm::dismiss(|st: &mut State| st.editor.files.search.replace_prompt = None),
        )
        .line(body)
        .choice(
            "Replace",
            Tone::Danger,
            confirm::act(crate::editor::search::confirm_replace),
        ),
    )
}

/// Stage with conflict markers: the Stage button is what lets
/// marker-containing text into the index.
fn stage_confirm(s: &State) -> Option<Confirm> {
    let id = s.editor.files.stage_prompt.clone()?;
    let name = id.rsplit('/').next().unwrap_or(&id).to_string();
    Some(
        Confirm::new(
            "files-stage",
            format!("Stage {} with conflict markers?", confirm::short(&name)),
            confirm::dismiss(|st: &mut State| st.editor.files.stage_prompt = None),
        )
        .detail(id)
        .line("It still contains conflict markers. Staging marks the conflict resolved as it is.")
        .choice("Stage", Tone::Warning, confirm::act(confirm_stage)),
    )
}

/// Reload from disk over unsaved edits: Undo brings them back.
fn reload_confirm(s: &State) -> Option<Confirm> {
    let path = s.editor.files.reload_prompt.clone()?;
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    Some(
        Confirm::new(
            "files-reload",
            format!("Reload {} from disk?", confirm::short(&name)),
            confirm::dismiss(|st: &mut State| st.editor.files.reload_prompt = None),
        )
        .detail(path)
        .line("Your unsaved edits are replaced with the file on disk. Undo brings them back.")
        .choice("Reload", Tone::Warning, confirm::act(confirm_reload))
        .enter_confirms(),
    )
}

/// Send the delete. An open draft under the entry — in any tab — blocks
/// it, so nothing unsaved goes away with the file.
fn submit_trash(s: &mut State, id: &str) {
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    if !allow_path_change(s, id, "deleting") {
        return;
    }
    let req = Req::TrashPath {
        path: id.to_string(),
    };
    if !s.editor.enqueue_write(checkout, key, req) {
        files_queue_full(s);
    }
}

/// Send the rename. A name that did not change closes the prompt; an open
/// draft under the entry — in any tab — blocks it, so the rename never
/// strands unsaved text.
pub fn submit_rename(s: &mut State, id: &str, name: &str) {
    s.close_sidebar_input();
    let name = name.trim();
    if name.is_empty() || id.rsplit('/').next() == Some(name) {
        return;
    }
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    if !allow_path_change(s, id, "renaming") {
        return;
    }
    let req = Req::RenamePath {
        path: id.to_string(),
        new_name: name.to_string(),
    };
    if !s.editor.enqueue_write(checkout, key, req) {
        files_queue_full(s);
    }
}

pub(super) fn reveal_path(s: &mut State, path: &str, tx: &mut Tx) {
    if s.editor.checkout_key.is_none() {
        return;
    }
    s.editor.mark_followed();
    s.editor.files.search.open = false;
    let warm = s.editor.files.model_checkout == s.editor.checkout_key;
    if !s.editor.files.filter.text.is_empty() {
        s.editor.files.filter = rune::edit::TextEdit::new("");
        if warm {
            s.editor.rebuild_file_model();
        }
    }
    if s.editor.section == Section::Changes {
        crate::editor::acp::cancel(s);
    }
    s.editor.section = Section::Files;
    s.editor.visited.insert(Section::Files);
    if warm && s.editor.files.model.reveal(path, tx) {
        s.editor.files.reveal = None;
    } else {
        refresh_files(s);
        s.editor.files.reveal = s.editor.files.loading.then(|| path.to_owned());
    }
}

/// What a tree activation means: directories only toggle via the tree's own
/// key path; files open through the draft guard. Shared by cursor-move
/// (`on_select`) and Enter/Space (`on_open`) — both had identical bodies.
fn tree_activate(st: &mut State, id: &str, tx: &mut Tx) {
    if st
        .editor
        .files
        .inline
        .as_ref()
        .is_some_and(|i| i.kind.row_id() == id)
    {
        return;
    }
    if st.editor.files.inline.is_some() {
        // A press elsewhere in the tree leaves the name being typed.
        cancel_inline(st);
    }
    if is_openable(st, id) {
        open_doc(st, id, None, tx);
    } else if st
        .editor
        .files
        .model
        .get(id)
        .is_some_and(|n| n.data == Some(FileMark::IgnoredDir))
    {
        open_ignored_dir(st, id);
    }
}

/// An ignored directory is a leaf until opened: ask for its entries, which
/// replace it in the tree. One whose entries were read stays as it is.
fn open_ignored_dir(s: &mut State, dir: &str) {
    if s.editor.files.ignored_open.contains_key(dir) {
        return;
    }
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    let req = Req::IgnoredChildren {
        dir: dir.to_string(),
    };
    if !s.editor.enqueue_write(checkout, key, req) {
        files_queue_full(s);
    }
}

/// A file row opens; a folder toggles, and an ignored directory (a leaf row)
/// has nothing to open.
fn is_openable(st: &State, id: &str) -> bool {
    st.editor.files.model.get(id).is_some_and(|n| {
        !n.dir && !matches!(n.data, Some(FileMark::IgnoredDir | FileMark::EmptyDir))
    })
}

/// Composite tree key handler. `.on_key` replaces the tree's built-in
/// dispatch, so global nav keys (`j`/`k`/`1`–`4`) preempt typeahead first —
/// then the same `handle_key` + select/open mapping rune-kit runs is
/// reproduced here (`rune-kit tree/view.rs`): cursor moves fire the old
/// `on_select` open, `Open` fires the old `on_open`.
fn tree_key(st: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if st.editor.files.inline.is_some() {
        // The name field has the keys; whatever it leaves stays out of the
        // tree's typeahead.
        return false;
    }
    if file_chord(st, ev, tx) {
        return true;
    }
    if keyboard::preempt_tree_key(st, ev) && keyboard::on_key(st, ev, tx) {
        return true;
    }
    let m = tree_get_mut(st);
    let before = m.cursor().map(str::to_string);
    let out = m.handle_key(ev, FileNode::label, tx);
    let after = m.cursor().map(str::to_string);
    match out {
        TreeKey::Ignored => false,
        TreeKey::Handled => {
            if before != after
                && let Some(id) = after
            {
                tree_activate(st, &id, tx);
            }
            true
        }
        TreeKey::Open(id) => {
            tree_activate(st, &id, tx);
            true
        }
    }
}

/// The tree's file chords, on the row under the cursor: F2 (or Enter on
/// macOS's ⌘↵) renames, Delete / ⌘⌫ moves to the Trash, ⌘C / ⌘X / ⌘V copy,
/// cut and paste, ⌘D duplicates.
fn file_chord(st: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !files_ready(st) {
        return false;
    }
    let cursor = tree_get(st).cursor().map(str::to_owned);
    let m = ev.mods;
    let plain = !m.cmd && !m.ctrl && !m.alt && !m.shift;
    match (&ev.key, cursor) {
        (rune::Key::Function(2), Some(id)) if plain => ask_for_rename(st, &id),
        (rune::Key::Enter, Some(id)) if m.cmd && !m.shift && !m.alt => ask_for_rename(st, &id),
        (rune::Key::Delete, Some(id)) if plain || m.cmd => ask_trash(st, &id),
        (rune::Key::Backspace, Some(id)) if m.cmd && !m.shift && !m.alt => ask_trash(st, &id),
        (_, Some(id)) if ev.is_command('c') && !m.shift && !m.alt => {
            put_on_clipboard(st, &id, false)
        }
        (_, Some(id)) if ev.is_command('x') && !m.shift && !m.alt => {
            put_on_clipboard(st, &id, true)
        }
        (_, Some(id)) if ev.is_command('d') && !m.shift && !m.alt => duplicate(st, &id),
        (_, cursor) if ev.is_command('v') && !m.shift && !m.alt => {
            let dir = cursor.map_or_else(String::new, |id| entry_dir(tree_get(st), &id));
            paste(st, &dir, tx);
        }
        _ => return false,
    }
    true
}

/// The tree lists the checkout in view and no search covers it.
fn files_ready(s: &State) -> bool {
    s.editor.files.model_checkout == s.editor.checkout_key
        && s.editor.checkout_key.is_some()
        && !s.editor.files.search.open
}

fn ask_trash(s: &mut State, id: &str) {
    if allow_path_change(s, id, "deleting") {
        s.editor.files.delete_prompt = Some(id.to_string());
    }
}

fn put_on_clipboard(s: &mut State, id: &str, cut: bool) {
    let Some(key) = s.editor.checkout_key.clone() else {
        return;
    };
    if cut && !allow_path_change(s, id, "moving") {
        return;
    }
    let name = id.rsplit('/').next().unwrap_or(id);
    s.notice = Some(if cut {
        format!("Cut {name}: paste it in another folder")
    } else {
        format!("Copied {name}")
    });
    s.editor.files.clipboard = Some(FileClip {
        checkout_key: key,
        ids: vec![id.to_string()],
        cut,
    });
}

/// The entries on the tree's clipboard, when they belong to this checkout.
fn clipboard(s: &State) -> Option<&FileClip> {
    s.editor
        .files
        .clipboard
        .as_ref()
        .filter(|c| s.editor.checkout_key.as_deref() == Some(c.checkout_key.as_str()))
}

/// Paste into `dir`: a copy is copied (a taken name gets ` copy`), a cut
/// is moved and leaves the clipboard.
fn paste(s: &mut State, dir: &str, _tx: &mut Tx) {
    let Some(clip) = clipboard(s).cloned() else {
        return;
    };
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    if clip.cut {
        s.editor.files.clipboard = None;
        for id in &clip.ids {
            if id.rsplit_once('/').map_or("", |(d, _)| d) != dir {
                submit_move(s, &key, id, checkout.join(dir));
            }
        }
        return;
    }
    let sources = clip.ids.iter().map(|id| checkout.join(id)).collect();
    copy_paths(s, sources, dir);
}

/// ⌘D: a copy beside the entry, named ` copy`.
fn duplicate(s: &mut State, id: &str) {
    let Some(checkout) = s.editor.checkout.clone() else {
        return;
    };
    let dir = id.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    copy_paths(s, vec![checkout.join(id)], &dir);
}

fn copy_paths(s: &mut State, sources: Vec<std::path::PathBuf>, dir: &str) {
    let (Some(checkout), Some(key)) = (s.editor.checkout.clone(), s.editor.checkout_key.clone())
    else {
        return;
    };
    let req = Req::CopyPaths {
        sources,
        dir: dir.to_string(),
    };
    if !s.editor.enqueue_write(checkout, key, req) {
        files_queue_full(s);
    }
}

fn tree_get(s: &State) -> &TreeModel<FileNode<FileMark>> {
    &s.editor.files.model
}
fn tree_get_mut(s: &mut State) -> &mut TreeModel<FileNode<FileMark>> {
    &mut s.editor.files.model
}

/// Open `path` in the editor pane. Same-file requests only queue a reveal —
/// no reload. Everything routes through the draft guard first.
pub fn open_doc(s: &mut State, path: &str, line: Option<u64>, tx: &mut Tx) {
    if crate::editor::media::opens_externally(path) && changed_layer(s, path) != Some("conflict") {
        if let Some(checkout) = &s.editor.checkout {
            crate::panes::open_url(&checkout.join(path).to_string_lossy());
        }
        return;
    }
    navigation::navigate(
        s,
        PendingNav::OpenDoc {
            path: path.to_string(),
            line,
        },
        tx,
    );
}

/// The PendingNav::OpenDoc arm: issue the bounded, generation-tagged file
/// read for the current checkout.
pub fn request_doc_load(s: &mut State, path: &str, line: Option<u64>) {
    let Some(checkout) = s.editor.checkout.clone() else {
        return;
    };
    let Some(key) = s.editor.checkout_key.clone() else {
        return;
    };
    s.editor.doc_seq += 1;
    let token = s.editor.doc_seq;
    if s.editor.enqueue_read(
        checkout,
        key,
        Req::File {
            path: path.to_string(),
            token,
            line,
        },
    ) {
        // `doc_load` is armed only for an accepted job: a refused queue
        // sends no reply, so a pre-set token would wedge every later File
        // reply behind `doc_load == Some(token)` forever.
        s.editor.doc_load = Some((token, path.to_string()));
    } else {
        s.editor.doc_load = None;
        files_queue_full(s);
    }
}

/// The Changes layer `path` currently sits in, freshest data for THIS
/// checkout only — desktop `layerFor` priority: conflict, staged, unstaged,
/// untracked. `None` when changes data is absent, belongs to another
/// checkout, or the path has no entry.
fn changed_layer(s: &State, path: &str) -> Option<&'static str> {
    let changes = &s.editor.changes;
    if changes.checkout.is_none() || changes.checkout != s.editor.checkout_key {
        return None;
    }
    let data = changes.data.as_ref()?;
    let has = |entries: &[app_core::git_view::StatusEntry]| entries.iter().any(|e| e.path == path);
    if has(&data.conflicts) {
        Some("conflict")
    } else if has(&data.staged) {
        Some("staged")
    } else if has(&data.unstaged) {
        Some("unstaged")
    } else if has(&data.untracked) {
        Some("untracked")
    } else {
        None
    }
}

/// Enqueue a save for the open doc (guard already passed).
pub fn save_active_doc(s: &mut State) {
    if let Some(err) = s.editor.doc.as_ref().and_then(|d| d.validate_save()) {
        if let Some(doc) = s.editor.doc.as_mut() {
            doc.save_error = Some(err);
        }
        // A failed validation counts as a failed save: resume nothing.
        s.editor.save_resume = None;
        return;
    }
    navigation::enqueue_save(s);
}

/// Save first, then stage only this file after the worker rechecks its contents.
fn mark_resolved(s: &mut State) {
    let Some(doc) = s.editor.doc.as_ref() else {
        return;
    };
    if changed_layer(s, &doc.path) != Some("conflict")
        || doc.validate_save().is_some()
        || s.editor.changes.busy.is_some()
    {
        return;
    }
    let (markers, path) = (
        crate::editor::conflict::has_markers(&doc.code.edit.text),
        doc.path.clone(),
    );
    // Only the dialog's Stage arms `allow_markers`: a flag left by a
    // confirmed attempt whose save failed must not ride into this press.
    if let Some(doc) = s.editor.doc.as_mut() {
        doc.stage_with_markers = false;
    }
    // Leftover markers still stage, but only after the confirmation — the
    // dialog owns it, so nothing is saved or enqueued yet.
    if markers {
        s.editor.files.stage_prompt = Some(path);
        return;
    }
    save_then_stage(s);
}

/// The confirmation dialog's Stage: arm `allow_markers` through the doc
/// flag, then run the same save-then-stage `mark_resolved` does.
fn confirm_stage(s: &mut State) {
    s.editor.files.stage_prompt = None;
    let Some(doc) = s.editor.doc.as_ref() else {
        return;
    };
    if changed_layer(s, &doc.path) != Some("conflict")
        || doc.validate_save().is_some()
        || s.editor.changes.busy.is_some()
    {
        return;
    }
    if let Some(doc) = s.editor.doc.as_mut() {
        doc.stage_with_markers = true;
    }
    save_then_stage(s);
}

/// The tail Mark Resolved and the dialog's Stage share: a dirty draft
/// saves first and `resolve_after_save` stages the saved file; a clean
/// doc stages immediately. `stage_with_markers` rides into
/// `allow_markers` on the request either way.
fn save_then_stage(s: &mut State) {
    if s.editor.doc.as_ref().is_some_and(|d| d.dirty()) {
        save_active_doc(s);
        if let Some(doc) = s.editor.doc.as_mut() {
            doc.resolve_after_save = doc.saving;
        }
    } else {
        stage_resolved_doc(&mut s.editor);
    }
}

pub fn stage_resolved_doc(ed: &mut crate::editor::state::EditorState) {
    let Some(doc) = ed.doc.as_mut() else {
        return;
    };
    let req = Req::StageResolved {
        path: doc.path.clone(),
        expected: doc.original.clone(),
        // True only when the confirmation dialog's Stage armed it.
        allow_markers: std::mem::take(&mut doc.stage_with_markers),
    };
    crate::editor::changes::write_paths(ed, "resolve", req);
}

/// The editor's tab strip: one pill per open tab in open order, hidden
/// with no document. The strip scrolls horizontally when the tabs outgrow
/// the column instead of wrapping — `doc_bar` below it already wraps.
fn tab_bar(s: &State, ink: &Ink) -> El {
    let Some(active) = s.editor.doc.as_ref() else {
        return col().w_full().h(0.0);
    };
    // A document installed without a tab (never through `open_doc`, but a
    // direct slot write) still earns the row it would have had.
    let order = if s.editor.tabs.order.is_empty() {
        vec![active.path.clone()]
    } else {
        s.editor.tabs.order.clone()
    };
    let mut strip = row().items_center().gap(4.0);
    for path in &order {
        strip = strip.child(doc_tab(s, ink, &order, path));
    }
    strip
        .w_full()
        .h(32.0)
        .px(6.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
        .fill(ink.panel)
        .scroll_x()
}

/// One tab: `•` when its document is dirty (active or parked), the file
/// name — enough of its parent path to stay unique — and a × close button.
/// The whole pill is the switch, the full path its help.
fn doc_tab(s: &State, ink: &Ink, order: &[String], path: &str) -> El {
    let active = s.editor.doc.as_ref().is_some_and(|d| d.path == *path);
    let dirty = if active {
        s.editor.doc.as_ref().is_some_and(|d| d.dirty())
    } else {
        s.editor.tabs.parked_doc(path).is_some_and(|d| d.dirty())
    };
    let label = tab_label(order, path);
    let (switch, close) = (path.to_string(), path.to_string());
    let marker = if dirty { "•" } else { "" };
    let pill = row()
        .key(format!("doc-tab:{path}"))
        .h(24.0)
        .gap(5.0)
        .items_center()
        .pl(9.0)
        .pr(4.0)
        .radius(6.0)
        .fill(if active { ink.bg } else { ink.bg.alpha(0.5) })
        .hover_group()
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .role("tab")
        .label(if dirty {
            format!("{label}, unsaved")
        } else {
            label.clone()
        })
        .help(path.to_string())
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(
            theme::txt(marker, T12M, ink.warning)
                .key(format!("doc-tab-dirty:{path}"))
                .min_w(8.0),
        )
        .child(
            theme::txt(&label, T12, if active { ink.text } else { ink.muted })
                .max_w(200.0)
                .truncate_middle(),
        )
        .child(
            rune::el()
                .key(format!("doc-tab-close:{path}"))
                .size(16.0, 16.0)
                .center()
                .radius(4.0)
                .role("button")
                .label(format!("Close {label}"))
                .help(format!("Close {path}"))
                .hover_group()
                .hover_alone()
                .hover(ink.text.alpha(0.12))
                .press(ink.text.alpha(0.18))
                .child(theme::ic(&theme::X, 9.0, ink.muted).group_color(ink.text))
                .on_press(move |st: &mut State, tx: &mut Tx| {
                    navigation::navigate(
                        st,
                        PendingNav::CloseTab {
                            path: close.clone(),
                        },
                        tx,
                    );
                }),
        );
    pill.on_press(move |st: &mut State, tx: &mut Tx| {
        navigation::navigate(
            st,
            PendingNav::SwitchTab {
                path: switch.clone(),
            },
            tx,
        );
    })
}

/// The label a tab shows: the file name, or the shortest tail of the path
/// (`dir/name`, `grand/dir/name`, …) that no other open tab shares.
fn tab_label(order: &[String], path: &str) -> String {
    let tail = |p: &str, n: usize| {
        p.rsplit('/')
            .take(n)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("/")
    };
    let mut depth = 1;
    loop {
        let label = tail(path, depth);
        if order.iter().all(|p| p == path || tail(p, depth) != label) {
            return label;
        }
        depth += 1;
    }
}

/// The open file's path bar: name, dirty state, markdown preview toggle,
/// save/discard for the dirty draft, "Show changes" for a path that has a
/// change layer, and "Reload from disk" under a save error (rendered in the
/// error banner below, matching the desktop alert row).
fn doc_bar(s: &State, ink: &Ink) -> El {
    let Some(doc) = s.editor.doc.as_ref() else {
        return col().w_full().h(0.0);
    };
    let dirty = doc.dirty();
    // Desktop `markdown = text !== null && isMarkdownPath(path)`: any text
    // document with an .md/.markdown/.mdx name (case-insensitive) gets the
    // preview toggle — editable or not — and non-editable markdown can
    // still render its preview while raw stays selectable text.
    let is_md = doc.kind == DocKind::Text && draft::is_markdown_path(&doc.path);
    // `flex_wrap` + `min_h`: at the 760px minimum window the editor column
    // can be ~230px — buttons wrap to a second line instead of painting
    // past the window edge (the doc-bar overflow defect).
    let mut bar = row()
        .w_full()
        .min_h(30.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .border_sides([0.0, 0.0, 1.0, 0.0], ink.border);
    bar = bar.child(if dirty {
        theme::txt("•", T12M, ink.warning)
    } else {
        theme::txt("", T12M, ink.muted)
    });
    // Desktop shows the checkout-relative path alone (no separate basename
    // label) — one flexible, truncating path keeps every button reachable.
    bar = bar.child(
        theme::txt(&doc.path, T12TN, ink.muted)
            .max_w(380.0)
            .truncate_middle()
            .help_when_truncated(doc.path.clone()),
    );
    if is_md {
        bar = bar.child(
            theme::btn_sm(
                if doc.markdown_preview {
                    "Markdown"
                } else {
                    "Preview"
                },
                None,
                doc.markdown_preview,
                ink,
            )
            .on_press(|st: &mut State| {
                if let Some(d) = st.editor.doc.as_mut() {
                    d.markdown_preview = !d.markdown_preview;
                }
            }),
        );
    }
    bar = bar.child(rune::spacer());
    if doc.editable() {
        // Desktop: Save renders whenever the file is editable, disabled
        // unless the draft is dirty, validation passes and no save is in
        // flight (`disabled={!draft || saving || draftTooLarge || draftHasNul}`).
        let can_save = dirty && doc.validate_save().is_none();
        bar = bar.child(
            theme::btn_sm(if doc.saving { "Saving…" } else { "Save" }, None, true, ink)
                .disabled(!can_save)
                .on_press(|st: &mut State, _tx: &mut Tx| {
                    // `.disabled` is ARIA/focus only — the press still fires,
                    // so re-check the same gate the button showed.
                    let ok = st
                        .editor
                        .doc
                        .as_ref()
                        .is_some_and(|d| d.dirty() && d.validate_save().is_none());
                    if ok {
                        save_active_doc(st);
                    }
                }),
        );
    }
    if dirty {
        bar = bar.child(
            theme::btn_sm("Discard", None, true, ink)
                .disabled(doc.saving)
                .on_press(|st: &mut State| {
                    // Same guard as Save: no discard while a save reply is
                    // in flight — `mark_saved` would race the restored text.
                    if let Some(doc) = st.editor.doc.as_mut()
                        && !doc.saving
                    {
                        doc.discard();
                    }
                }),
        );
    }
    if let Some(layer) = changed_layer(s, &doc.path) {
        if layer == "conflict" {
            // Enabled whenever the doc can be saved and no write is in
            // flight — leftover markers open the confirmation, not a
            // refusal.
            let can_resolve = doc.validate_save().is_none() && s.editor.changes.busy.is_none();
            bar = bar.child(
                theme::btn_sm("Mark Resolved", None, true, ink)
                    .disabled(!can_resolve)
                    .on_press(|st: &mut State| mark_resolved(st)),
            );
        }
        let path = doc.path.clone();
        bar = bar.child(theme::btn_sm("Show changes", None, true, ink).on_press(
            move |st: &mut State, tx: &mut Tx| {
                navigation::navigate(
                    st,
                    PendingNav::ShowChanges {
                        layer: layer.to_string(),
                        path: path.clone(),
                    },
                    tx,
                );
            },
        ));
    }
    bar
}

/// The code surface: line-number gutter + `text_input` bound to the open
/// doc's `TextEdit`. Read-only kinds render selectable text instead.
fn editor_pane(s: &State, ink: &Ink, k: &Kit) -> El {
    let Some(doc) = s.editor.doc.as_ref() else {
        // Wraps inside the column: a narrow editor pane must not push the
        // hint past the window.
        return col()
            .grow(1.0)
            .min_w(0.0)
            .px(12.0)
            .items_center()
            .justify_center()
            .child(theme::msg_center(
                "Open a file from the tree or search",
                T12,
                ink.muted,
            ));
    };
    let mut pane = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).fill(ink.bg);
    if !doc.editable() && doc.media.is_none() {
        // One concise reason per document — a truncated text file IS the
        // cap notice; stacking "read only — read only" over a second
        // "…— read only" banner was the duplicate-label defect.
        let reason = match doc.kind {
            DocKind::Text if doc.truncated => {
                "file exceeds the 1 MiB preview cap — read only".to_string()
            }
            DocKind::Binary => "binary file — read only".to_string(),
            DocKind::NonUtf8 => "non-UTF-8 file — read only".to_string(),
            DocKind::Missing => "file missing — read only".to_string(),
            DocKind::Unreadable => "unreadable — read only".to_string(),
            DocKind::Text => "read only".to_string(),
        };
        pane = pane.child(
            row()
                .w_full()
                .h(26.0)
                .px(10.0)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
                .child(theme::line(&reason, T11M_LH, ink.warning)),
        );
    }
    if changed_layer(s, &doc.path) == Some("conflict") {
        let kind = s.editor.changes.data.as_ref().and_then(|d| {
            d.conflicts
                .iter()
                .find(|e| e.path == doc.path)
                .map(|e| e.status)
        });
        if !doc.editable() || kind.is_some_and(crate::editor::changes::needs_whole_file_choice) {
            // Missing, binary, non-UTF-8 and truncated files can't be
            // resolved inline — offer the conflict kind's whole-file
            // actions (the same items the row's context menu carries).
            // Deletion and addition kinds get the same row even for an
            // editable file: Git leaves only one side on disk, so there
            // is no merged text to edit.
            pane = pane.child(
                theme::txt("Choose how to resolve this file.", T12, ink.warning)
                    .px(10.0)
                    .py(6.0),
            );
            let actions = kind
                .map(crate::editor::changes::conflict_actions)
                .unwrap_or(&[]);
            if !actions.is_empty() {
                let mut buttons = row().w_full().px(10.0).pb(6.0).gap(8.0);
                for &(action, label) in actions {
                    let (path, act) = (doc.path.clone(), action);
                    buttons = buttons.child(theme::btn_sm(label, None, true, ink).on_press(
                        move |st: &mut State| {
                            crate::editor::changes::resolve_conflict(st, &path, act);
                        },
                    ));
                }
                pane = pane.child(buttons);
            }
        } else if crate::editor::conflict::has_unparsed_markers(
            &doc.code.edit.text,
            &doc.code.conflicts,
        ) {
            pane = pane.child(
                theme::txt(
                    "Incomplete or unsupported conflict markers: edit them manually before marking resolved.",
                    T12,
                    ink.warning,
                )
                .px(10.0)
                .py(6.0),
            );
        }
    }
    if let Some(notice) = &doc.disk_notice {
        // The disk-check verdict — same row style as the save failure.
        // Overwrite exists only for a text drift: a deleted or non-text
        // file has nothing the buffer can be written over.
        let text = match notice {
            draft::DiskNotice::Changed => "File changed on disk",
            draft::DiskNotice::Deleted => "File deleted on disk",
            draft::DiskNotice::NotText => "File is no longer text",
        };
        let changed = *notice == draft::DiskNotice::Changed;
        let mut row_ = row()
            .w_full()
            .h(30.0)
            .px(10.0)
            .gap(8.0)
            .items_center()
            .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
            .child(
                theme::txt(text, T11M_LH, ink.warning)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate_middle(),
            );
        if changed {
            row_ = row_.child(
                theme::btn_sm("Overwrite", None, false, ink)
                    .disabled(doc.saving)
                    .on_press(|st: &mut State| {
                        // `.disabled` is ARIA-only — re-check the gate:
                        // the write only makes sense for a text drift.
                        let ok = st.editor.doc.as_ref().is_some_and(|d| {
                            !d.saving && d.disk_notice == Some(draft::DiskNotice::Changed)
                        });
                        if ok {
                            navigation::enqueue_overwrite(st);
                        }
                    }),
            );
        }
        row_ = row_.child(
            theme::btn_sm("Reload from disk", None, false, ink)
                .disabled(!changed || s.editor.doc_reload.is_some())
                .on_press(|st: &mut State| {
                    // One reload in flight, and only a text drift has
                    // disk content worth reloading.
                    let ok = st.editor.doc_reload.is_none()
                        && st
                            .editor
                            .doc
                            .as_ref()
                            .is_some_and(|d| d.disk_notice == Some(draft::DiskNotice::Changed));
                    if ok {
                        ask_reload(st);
                    }
                }),
        );
        pane = pane.child(row_);
    }
    if let Some(err) = &doc.save_error {
        // The Changed notice row already says it: one row, not two.
        let covered =
            doc.disk_notice == Some(draft::DiskNotice::Changed) && err.contains("changed on disk");
        if !covered {
            pane = pane.child(
                row()
                    .w_full()
                    .h(30.0)
                    .px(10.0)
                    .gap(8.0)
                    .items_center()
                    .border_sides([0.0, 0.0, 1.0, 0.0], ink.border)
                    .child(
                        theme::txt(&format!("save failed: {err}"), T11M_LH, ink.danger)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate_middle(),
                    )
                    // Desktop alert row: the draft survives until the reload
                    // reply lands; the button is the escape hatch that replaces
                    // baseline AND buffer with fresh disk content.
                    .child(
                        theme::btn_sm("Reload from disk", None, false, ink)
                            .disabled(s.editor.doc_reload.is_some())
                            .on_press(|st: &mut State| {
                                // One reload in flight at a time — a second
                                // press would only supersede the first token.
                                if st.editor.doc_reload.is_none() {
                                    ask_reload(st);
                                }
                            }),
                    ),
            );
        }
    }
    // Desktop surface pick: rendered preview whenever the doc is markdown
    // and preview is toggled — editable or read-only — else the editable
    // code surface, else selectable read-only text.
    let is_md = doc.kind == DocKind::Text && draft::is_markdown_path(&doc.path);
    if let Some(media) = &doc.media {
        pane.child(crate::editor::media::view(media, ink))
    } else if is_md && doc.markdown_preview {
        pane.child(markdown_surface(s, k).grow(1.0).min_h(0.0))
    } else if doc.kind == DocKind::Text {
        // A truncated text file is read-only, but it is still code: the code
        // surface draws it in the monospace face with line numbers and its
        // own find bar (`code.read_only` keeps every edit path off).
        pane.child(editor_surface(s, ink, k).grow(1.0).min_h(0.0))
    } else {
        pane.child(read_only_surface(s, ink, k).grow(1.0).min_h(0.0))
    }
}

/// Gutter + scroll-synced text input. `TextEdit` owns selection/undo/IME;
/// the gutter re-derives line numbers from `edit.text` each frame.
fn editor_surface(s: &State, ink: &Ink, k: &Kit) -> El {
    let code = crate::editor::code::Code::<State>::new(code_get, code_get_mut)
        .register(|s: &mut State| &mut s.editor.vim_register)
        // The tab chords get first refusal: `Tab` would indent and `⌘⌥→`
        // would word-move before `AppSpec::on_key` ever saw them.
        .preempt_key(crate::editor::keyboard::on_key)
        .on_changed(code_changed)
        .on_save(|st: &mut State, _tx: &mut Tx| {
            save_active_doc(st);
        })
        .on_vim_command(|st: &mut State, cmd: VimCommand, tx: &mut Tx| match cmd {
            VimCommand::Save => save_active_doc(st),
            VimCommand::Close => {
                if let Some(path) = st.editor.doc.as_ref().map(|d| d.path.clone()) {
                    navigation::navigate(st, PendingNav::CloseTab { path }, tx);
                }
            }
            VimCommand::SaveClose => {
                let Some(path) = st.editor.doc.as_ref().map(|d| d.path.clone()) else {
                    return;
                };
                let dirty = st.editor.doc.as_ref().is_some_and(|d| d.dirty());
                if dirty {
                    st.editor.save_resume = Some(navigation::Guard {
                        pending: PendingNav::CloseTab { path: path.clone() },
                        doc_path: path,
                        queue: Vec::new(),
                        quitting: false,
                    });
                }
                save_active_doc(st);
            }
            VimCommand::Line(_) => {}
        })
        .on_go_to(
            |st: &mut State, req: crate::editor::code::GoToRequest, tx: &mut Tx| {
                navigation::start_go_to(st, req, tx);
            },
        )
        .on_indent(|st: &mut State, choice, _tx: &mut Tx| {
            st.editor.set_indent_choice(choice);
        })
        .on_blame(|st: &mut State, enabled, _tx: &mut Tx| {
            crate::editor::blame::set_enabled(&mut st.editor, enabled);
        })
        .on_blame_open(|st: &mut State, commit: &str, tx: &mut Tx| {
            crate::editor::blame::open_commit(st, commit, tx);
        })
        .on_send(|st: &mut State, tx: &mut Tx| {
            crate::editor::snapshot::send(st, tx);
        })
        .on_secondary(|st: &mut State, p: rune::PointerPress, _tx: &mut Tx| {
            st.editor.files.code_menu = Some((p.x, p.y));
        })
        .status_extra(|st: &State, ink: &Ink| {
            // The language server behind suggestions and the underlines.
            let Some((server, state)) = st.editor.lsp_status_label() else {
                return rune::el();
            };
            let (label, tone) = match state {
                app_core::lsp::LspState::Running => (server, ink.muted),
                app_core::lsp::LspState::Starting => (format!("{server} starting…"), ink.muted),
                app_core::lsp::LspState::Error => (format!("{server} stopped"), ink.warning),
                app_core::lsp::LspState::Off => (format!("{server} off"), ink.muted),
            };
            theme::txt(&label, theme::T128, tone).key("goko-code-lsp")
        });
    let code = if s.editor.folder_project {
        code
    } else {
        code.on_history(|st: &mut State, tx: &mut Tx| {
            if let Some(path) = st.editor.doc.as_ref().map(|d| d.path.clone()) {
                crate::editor::history::open_file_history(st, &path, tx);
            }
        })
    };
    code.build(s, ink, k)
}

fn close_code_menu(st: &mut State) {
    st.editor.files.code_menu = None;
}

/// The code surface's context menu. It replaces the field's built-in one, so
/// it carries the edit actions too, then the snapshot actions with their chords.
pub fn code_menu_layer(s: &State, layer: &mut Vec<El>) -> Option<El> {
    if s.view != crate::View::Editor {
        return None;
    }
    let (x, y) = s.editor.files.code_menu?;
    let selected = !code_get(s).edit.selected().is_empty();
    Some(
        context_menu(
            "code-surface",
            rune::el(),
            Some(rune::PointerPress { x, y }),
        )
        .item(
            MenuItem::new("Cut")
                .shortcut(crate::theme::primary_chord_label("X", false))
                .disabled(!selected)
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    close_code_menu(st);
                    let code = code_get_mut(st);
                    tx.copy(code.edit.selected().to_owned());
                    code.edit.insert("");
                    code.text_edited();
                    code_changed(st, tx);
                }),
        )
        .item(
            MenuItem::new("Copy")
                .shortcut(crate::theme::primary_chord_label("C", false))
                .disabled(!selected)
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    close_code_menu(st);
                    tx.copy(code_get(st).edit.selected().to_owned());
                }),
        )
        .item(
            MenuItem::new("Paste")
                .shortcut(crate::theme::primary_chord_label("V", false))
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    close_code_menu(st);
                    tx.read_clipboard(|st: &mut State, clip, tx: &mut Tx| {
                        let code = code_get_mut(st);
                        code.edit.insert(clip.text());
                        code.text_edited();
                        code_changed(st, tx);
                    });
                }),
        )
        .item(
            MenuItem::new("Select All")
                .shortcut(crate::theme::primary_chord_label("A", false))
                .on_select(|st: &mut State| {
                    close_code_menu(st);
                    let edit = &mut code_get_mut(st).edit;
                    let end = edit.text.len();
                    edit.set_selection(0, end);
                }),
        )
        .separator()
        .item(
            MenuItem::new("Copy Snapshot")
                .shortcut(crate::theme::primary_chord_label("C", true))
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    close_code_menu(st);
                    crate::editor::snapshot::copy_unfocused(st, tx);
                }),
        )
        .item(
            MenuItem::new("Send Snapshot to Terminal")
                .shortcut(crate::theme::primary_chord_label("↵", true))
                .on_select_tx(|st: &mut State, tx: &mut Tx| {
                    close_code_menu(st);
                    crate::editor::snapshot::send(st, tx);
                }),
        )
        .on_close(close_code_menu)
        .build(&s.editor.kit, layer),
    )
}

/// The bookkeeping after the open code changed, whether through the field or
/// a menu's Cut or Paste.
pub(crate) fn code_changed(st: &mut State, tx: &mut Tx) {
    // CodeState::text_edited already ran (revision/find/gutter); arm the
    // syntax-highlight debounce for the new revision.
    crate::editor::highlight::mark_edit(&mut st.editor);
    // The blame annotations describe the file on disk — a dirty
    // buffer hides the column until the save lands.
    crate::editor::blame::sync_visibility(&mut st.editor);
    crate::editor::line_changes::sync_visibility(&mut st.editor);
    tx.wake_after(std::time::Duration::from_millis(150));
}

/// `Code` view accessors: the open document's code surface, or the scratch
/// state when no doc is mounted (the view only builds with a doc anyway).
fn code_get(s: &State) -> &crate::editor::code::CodeState {
    s.editor
        .doc
        .as_ref()
        .map(|d| &d.code)
        .unwrap_or(&s.editor.scratch_code)
}
fn code_get_mut(s: &mut State) -> &mut crate::editor::code::CodeState {
    s.editor
        .doc
        .as_mut()
        .map(|d| &mut d.code)
        .unwrap_or(&mut s.editor.scratch_code)
}

/// A press on a preview link: web links go to the OS, anything else is a file
/// in the checkout and opens in the editor.
fn open_markdown_link(s: &mut State, url: &str, tx: &mut Tx) {
    if is_web_link(url) {
        crate::panes::open_url(url);
    } else if let Some(path) = s.editor.doc.as_ref().and_then(|d| local_link(&d.path, url)) {
        open_doc(s, &path, None, tx);
    } else if !url.starts_with(['#', '?']) {
        // `#`/`?` are in-page anchors: they name no file, and there is no
        // scrolling support yet, so they stay silent.
        s.notice = Some("That link does not name a file in this checkout".into());
    }
}

fn is_web_link(url: &str) -> bool {
    url.starts_with("//")
        || url
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|h| h.contains(':'))
}

/// The checkout path a markdown link names, from the doc at `from`: relative
/// to its directory, or to the checkout root when it starts with `/`. `None`
/// for a `#anchor` (no in-page scrolling yet) or a path climbing out of the checkout.
fn local_link(from: &str, url: &str) -> Option<String> {
    // `uri_path` decodes `%20` and drops `?query`/`#fragment`.
    let path = crate::file_preview::uri_path(&format!("file:///{url}"))?;
    let path = path.to_string_lossy();
    // Nothing before the `#`/`?`: it names no file, and would join to the directory.
    if path == "/" {
        return None;
    }
    let base = if url.starts_with('/') {
        ""
    } else {
        go_to_definition::dirname(from)
    };
    go_to_definition::join(base, &path)
}

/// Rendered markdown for `.md` previews (raw source stays in `doc.code.edit`).
fn markdown_surface(s: &State, k: &Kit) -> El {
    let text = s
        .editor
        .doc
        .as_ref()
        .map(|d| d.code.edit.text.clone())
        .unwrap_or_default();
    rune_kit::markdown::Markdown::new(text)
        .on_link_tx(open_markdown_link)
        .build(k)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(s.ink.bg)
        .scroll_bar(k)
}

/// Non-editable kinds show the text read-only (scrollable/selectable).
fn read_only_surface(s: &State, ink: &Ink, k: &Kit) -> El {
    let text = s
        .editor
        .doc
        .as_ref()
        .map(|d| d.code.edit.text.clone())
        .unwrap_or_default();
    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .h_full()
        .fill(ink.bg)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(
            rune::text(text)
                .font(theme::T12.lh(18.0))
                .color(ink.text)
                .selectable(true)
                .px(12.0)
                .py(8.0),
        )
        .scroll_bar(k)
}

/// Right-hand pane while content search is open: results grouped by file,
/// each line with its matches marked, opening the file on the match.
fn search_results(s: &State, ink: &Ink, k: &Kit) -> El {
    let pane = col().grow(1.0).min_w(0.0).h_full().min_h(0.0).fill(ink.bg);
    let search = &s.editor.files.search;
    if search.searching {
        return pane.child(theme::txt("Searching…", T12, ink.muted).px(10.0).py(6.0));
    }
    if let Some(err) = &search.error {
        return pane.child(theme::msg(err, T12, ink.danger).px(10.0).py(6.0));
    }
    let Some(results) = &search.results else {
        return pane.child(
            theme::txt("Type at least 2 characters", T12, ink.muted)
                .px(10.0)
                .py(6.0),
        );
    };
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let summary = if results.matches.is_empty() {
        "No results".to_string()
    } else {
        let mut text = format!(
            "{} in {}",
            plural(
                results.match_count.max(results.matches.len()),
                "match",
                "matches"
            ),
            plural(results.files, "file", "files"),
        );
        if results.truncated {
            text.push_str(&format!(" (first {} lines shown)", results.matches.len()));
        }
        text
    };
    let mut list = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .key(keyboard::nav_scroll_scope(
            crate::editor::state::Section::Files,
        ))
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .child(theme::txt(&summary, T11M_LH, ink.muted).px(10.0).pt(4.0));
    // Group by path (first-seen order): a file header row followed by
    // indented `line: preview` rows.
    let mut groups: Vec<(&str, Vec<&app_core::git_view::GitViewSearchMatch>)> = Vec::new();
    for m in &results.matches {
        match groups.last_mut() {
            Some((p, ms)) if *p == m.path.as_str() => ms.push(m),
            _ => match groups.iter_mut().find(|(p, _)| *p == m.path.as_str()) {
                Some((_, ms)) => ms.push(m),
                None => groups.push((m.path.as_str(), vec![m])),
            },
        }
    }
    let wash = ink.accent.alpha(0.30);
    for (path, matches) in groups {
        let folded = search.folded.contains(path);
        let count: usize = matches.iter().map(|m| m.ranges.len().max(1)).sum();
        let (dir, name) = match path.rfind('/') {
            Some(i) => (&path[..i], &path[i + 1..]),
            None => ("", path),
        };
        let toggle_path = path.to_string();
        list = list.child(
            row()
                .w_full()
                .px(10.0)
                .pt(6.0)
                .pb(2.0)
                .gap(6.0)
                .items_center()
                .role("button")
                .label(format!("{path}, {count} matches"))
                .hover(ink.text.alpha(0.06))
                .on_press(move |st: &mut State| {
                    let folded = &mut st.editor.files.search.folded;
                    if !folded.remove(&toggle_path) {
                        folded.insert(toggle_path.clone());
                    }
                })
                .child(theme::txt(if folded { "▸" } else { "▾" }, T12, ink.muted))
                .child(theme::txt(name, T12M, ink.accent).shrink())
                .child(
                    theme::txt(dir, T11M_LH, ink.muted)
                        .min_w(0.0)
                        .grow(1.0)
                        .truncate_middle()
                        .help_when_truncated(path.to_string()),
                )
                .child(theme::txt(&count.to_string(), T11M_LH, ink.muted)),
        );
        if folded {
            continue;
        }
        for m in matches {
            let file = path.to_string();
            let line = m.line;
            let (column, len) = (m.column, m.len);
            let row_key = keyboard::search_row_key(&file, line);
            let nav_cur = keyboard::nav_active(s, crate::editor::state::Section::Files, &row_key);
            let spans: Vec<rune::Span> = m
                .ranges
                .iter()
                .filter(|(a, b)| a < b && (*b as usize) <= m.text.len())
                .map(|&(a, b)| {
                    let mut span = rune::Span::new(a as usize, b as usize);
                    span.bg = Some(wash);
                    span
                })
                .collect();
            list = list.child(
                row()
                    .w_full()
                    .px(10.0)
                    .pl(22.0)
                    .py(4.0)
                    .gap(8.0)
                    .items_center()
                    .key(row_key)
                    .fill(if nav_cur {
                        ink.accent.alpha(0.14)
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover(ink.text.alpha(0.06))
                    .role("button")
                    .label(format!("{}:{}", file, line))
                    .focusable(true)
                    .focus_ring(2.0, 1.0, ink.accent)
                    .child(theme::txt(&line.to_string(), T12TN, ink.muted).shrink())
                    .child(
                        theme::txt(&m.text, T12, ink.text)
                            .spans(spans)
                            .min_w(0.0)
                            .grow(1.0)
                            .truncate(),
                    )
                    .on_press(move |st: &mut State, tx: &mut Tx| {
                        open_search_match(st, &file, line, column, len, tx);
                    }),
            );
        }
    }
    pane.child(list.scroll_bar(k))
}

/// Open a search result with its match selected on its line.
pub(crate) fn open_search_match(
    s: &mut State,
    path: &str,
    line: u64,
    column: u32,
    len: u32,
    tx: &mut Tx,
) {
    s.editor.reveal_match = (len > 0).then(|| (path.to_string(), line, column, len));
    open_doc(s, path, Some(line), tx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::code::{BLAME_NOTE_KEY, CODE_STYLE, FIELD_KEY, VIM_CARET_KEY};
    use rune::{Cx, El, Env, Key, KeyEvent, Mods, Runtime};
    use std::path::PathBuf;

    /// A file row's menu offers file history; a directory row's does not.
    #[test]
    fn a_file_row_menu_offers_show_history() {
        fn labels(id: &str) -> Vec<String> {
            let mut s = scene();
            s.editor.files.menu = Some(crate::editor::state::FileMenu {
                id: id.into(),
                x: 10.0,
                y: 10.0,
            });
            let mut rt = Runtime::new(
                s,
                |s, cx| {
                    let content = files_only(s, cx);
                    let mut layer = Vec::new();
                    menu_layer(s, &mut layer);
                    rune_kit::root(content, layer)
                },
                (900.0, 700.0),
                Env::new(true, 2.0),
            );
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);
            rt.elements()
                .iter()
                .filter(|e| !e.exiting && e.role == "menuitem")
                .filter_map(|e| e.label.clone())
                .collect()
        }

        assert!(
            labels("src/a.rs").iter().any(|l| l == "Show History"),
            "file row offers Show History"
        );
        assert!(
            !labels("src").iter().any(|l| l == "Show History"),
            "directory row does not offer Show History"
        );
    }

    /// Files section with a populated tree: root file + two folders, one
    /// checkout selected, no document open.
    fn scene() -> State {
        let mut s = State::new(crate::test_handle());
        s.view = crate::View::Editor;
        s.editor.project_id = Some("p1".into());
        let co = PathBuf::from("/tmp/goko-files-qa");
        s.editor.checkout = Some(co.clone());
        s.editor.checkout_key = Some(crate::editor::state::checkout_key("p1", &co));
        s.editor.section = crate::editor::state::Section::Files;
        s.editor.files.paths = [
            "README.md",
            "docs/guide.md",
            "src/a.rs",
            "src/b.rs",
            "top.txt",
        ]
        .iter()
        .map(|p| p.to_string())
        .collect();
        s.editor.files.search.open = false;
        s.editor.rebuild_file_model();
        s
    }

    fn files_only(s: &State, _cx: &mut Cx<State>) -> El {
        crate::confirm::with_layer(s, files_view(s, &s.ink, &s.editor.kit))
    }

    fn click(rt: &mut Runtime<State>, x: f32, y: f32) {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    fn type_text(rt: &mut Runtime<State>, text: &str) {
        for ch in text.chars() {
            rt.key(KeyEvent {
                key: Key::Text(ch.to_string()),
                mods: Mods::default(),
            });
        }
        rt.frame(1.0 / 60.0);
    }

    fn backspace(rt: &mut Runtime<State>, n: usize) {
        for _ in 0..n {
            rt.key(KeyEvent {
                key: Key::Backspace,
                mods: Mods::default(),
            });
        }
        rt.frame(1.0 / 60.0);
    }

    fn labels(rt: &Runtime<State>) -> Vec<String> {
        rt.elements().into_iter().filter_map(|e| e.label).collect()
    }

    fn textboxes(rt: &Runtime<State>) -> Vec<rune::ElementInfo> {
        let mut v: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.role == "textbox")
            .collect();
        v.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        v
    }

    /// The filter field must be a real editable TextEdit (`on_edit`): typed
    /// text lands in state and rebuilds the tree model — the inert-field
    /// regression this guards against.
    #[test]
    fn ignored_entries_join_the_tree_dimmed_and_an_ignored_dir_is_not_openable() {
        let mut s = scene();
        s.editor.files.ignored = vec![".env".into(), ".git/".into(), "target/".into()];
        s.editor.rebuild_file_model();
        let m = &s.editor.files.model;
        assert_eq!(m.get(".env").unwrap().data, Some(FileMark::Ignored));
        assert_eq!(m.get("target").unwrap().data, Some(FileMark::IgnoredDir));
        assert_eq!(m.get(".git").unwrap().data, Some(FileMark::IgnoredDir));
        assert_eq!(m.get("top.txt").unwrap().data, Some(FileMark::Tracked));
        assert!(is_openable(&s, ".env"), "an ignored file opens");
        assert!(!is_openable(&s, "target"), "an ignored directory is a leaf");
        assert!(!is_openable(&s, "src"), "a folder toggles instead");
        s.editor.files.filter = rune::edit::TextEdit::new(".env".to_string());
        s.editor.rebuild_file_model();
        assert!(
            s.editor.files.model.get("target").is_none(),
            "the filter applies"
        );
        assert!(s.editor.files.model.get(".env").is_some());
    }

    #[test]
    fn filter_input_types_and_filters_tree() {
        let mut rt = Runtime::new(scene(), files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let tb = textboxes(&rt)
            .into_iter()
            .next()
            .expect("filter textbox mounted");
        let r = tb.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);

        type_text(&mut rt, "README");
        assert_eq!(rt.state.editor.files.filter.text, "README");
        let ls = labels(&rt);
        assert!(ls.iter().any(|l| l == "README.md"), "match stays: {ls:?}");
        assert!(
            !ls.iter()
                .any(|l| l == "src" || l == "docs" || l == "top.txt"),
            "non-matches hide: {ls:?}"
        );

        backspace(&mut rt, 6);
        assert_eq!(rt.state.editor.files.filter.text, "");
        let ls = labels(&rt);
        assert!(
            ls.iter().any(|l| l == "src"),
            "cleared filter restores: {ls:?}"
        );
        assert!(ls.iter().any(|l| l == "top.txt"), "{ls:?}");
    }

    #[test]
    fn newly_opened_empty_file_accepts_typing_on_first_line_and_blank_body() {
        for blank_body in [false, true] {
            let mut s = scene();
            let (backend, jobs) = crate::editor::backend::channel_backend();
            s.editor.backend = backend;
            let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
            rt.frame(0.0);
            rt.update(|s, _| {
                s.editor.apply_reply(crate::editor::backend::Reply {
                    req: Req::CreateEntry {
                        dir: "".into(),
                        name: "new.rs".into(),
                        folder: false,
                    },
                    generation: 0,
                    checkout_key: s.editor.checkout_key.clone(),
                    result: Ok(crate::editor::backend::ReplyData::Created("new.rs".into())),
                })
            });
            let read = jobs
                .try_iter()
                .find(|j| matches!(&j.req, Req::File { path, .. } if path == "new.rs"))
                .unwrap();
            rt.update(|s, _| {
                s.editor.apply_reply(crate::editor::backend::Reply {
                    req: read.req,
                    generation: read.generation,
                    checkout_key: read.checkout_key,
                    result: Ok(crate::editor::backend::ReplyData::File(
                        app_core::git_view::GitViewFile {
                            path: "new.rs".into(),
                            kind: "text",
                            text: Some(String::new()),
                            truncated: false,
                            size: 0,
                        },
                    )),
                })
            });
            for _ in 0..20 {
                rt.frame(1.0 / 60.0);
            }
            let viewport = rt
                .elements()
                .into_iter()
                .find(|e| {
                    e.key.as_deref()
                        == Some(
                            rt.state
                                .editor
                                .doc
                                .as_ref()
                                .unwrap()
                                .code
                                .scroll_key()
                                .as_str(),
                        )
                })
                .unwrap();
            let field = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(crate::editor::code::FIELD_KEY))
                .unwrap();
            assert!(rt.state.editor.doc.as_ref().unwrap().editable());
            assert!(!rt.state.editor.doc.as_ref().unwrap().code.read_only);
            let y = if blank_body {
                viewport.rect[1] + viewport.rect[3] / 2.0
            } else {
                field.rect[1] + 8.0
            };
            click(&mut rt, viewport.rect[0] + 40.0, y);
            type_text(&mut rt, "hello");
            assert_eq!(
                rt.state.editor.doc.as_ref().unwrap().code.edit.text,
                "hello",
                "blank_body={blank_body}, empty field bounds {:?}, viewport {:?}",
                field.rect,
                viewport.rect
            );
        }
    }

    /// Editing the file filter shows the tree again and leaves the search
    /// text, mode, and results stored, so editing the search box brings them back.
    #[test]
    fn editing_the_filter_shows_the_tree_and_keeps_the_search() {
        use app_core::git_view::{GitViewSearch, GitViewSearchMatch};
        let mut s = scene();
        s.editor.files.search.open = true;
        s.editor.files.search.mode = SearchMode::Concept;
        s.editor.files.search_edit.text = "needle".into();
        s.editor.files.search.query = "needle".into();
        s.editor.files.search.results = Some(GitViewSearch {
            matches: vec![GitViewSearchMatch {
                path: "src/a.rs".into(),
                line: 1,
                text: "needle".into(),
                ..Default::default()
            }],
            truncated: false,
            ..Default::default()
        });
        s.editor.files.filter.text = "src".into();
        on_filter_change(&mut s);
        assert!(!s.editor.files.search.open);
        assert_eq!(s.editor.files.search.mode, SearchMode::Concept);
        assert_eq!(s.editor.files.search_edit.text, "needle");
        assert!(s.editor.files.search.results.is_some());
        assert!(
            s.editor.files.model.visible_len() > 0,
            "the tree was rebuilt for the filter"
        );
    }

    /// The search box is editable with no toggle to press first: typing
    /// records the query and arms the debounce (`search.pending`), proving
    /// `on_edit` works.
    #[test]
    fn search_input_types_and_arms_debounce() {
        let s = scene();
        let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // Each TextInput mounts a wrapper + field, both role="textbox" —
        // 2 inputs = 4 elements; the search box is found by its placeholder.
        assert_eq!(textboxes(&rt).len(), 4, "filter + search inputs mounted");
        let r = textbox_named(&rt, "Search in files").rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);

        type_text(&mut rt, "fn main");
        assert_eq!(rt.state.editor.files.search_edit.text, "fn main");
        let pending = rt
            .state
            .editor
            .files
            .search
            .pending
            .as_ref()
            .map(|(q, _)| q.clone());
        assert_eq!(pending.as_deref(), Some("fn main"));
    }

    fn textbox_named(rt: &Runtime<State>, name: &str) -> rune::ElementInfo {
        textboxes(rt)
            .into_iter()
            .rfind(|e| e.label.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("textbox {name} mounted"))
    }

    fn radio(rt: &Runtime<State>, name: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.role == "radio" && e.label.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("radio {name} mounted"))
    }

    /// Let layout motion finish: an element that left the tree stays mounted
    /// for a few frames while it animates out.
    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn tree_rows(rt: &Runtime<State>) -> usize {
        rt.elements()
            .iter()
            .filter(|e| e.role == "treeitem")
            .count()
    }

    #[test]
    fn the_search_row_is_always_visible_with_a_text_context_switch() {
        let s = scene();
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // No toggle: the box and the switch are there before anything is pressed.
        let els = rt.elements();
        assert!(
            !els.iter().any(|e| e.label.as_deref() == Some("Search")),
            "no Search toggle button"
        );
        assert!(
            els.iter()
                .any(|e| e.role == "radiogroup" && e.label.as_deref() == Some("Search mode")),
            "the switch is a radio group named Search mode"
        );
        assert!(radio(&rt, "Text").item_selected, "Text is the default");
        assert!(!radio(&rt, "Context").item_selected);
        textbox_named(&rt, "Search in files");

        let r = radio(&rt, "Context").rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        assert_eq!(rt.state.editor.files.search.mode, SearchMode::Concept);
        assert!(radio(&rt, "Context").item_selected);
        assert!(!radio(&rt, "Text").item_selected);
        textbox_named(&rt, "Search by context");

        for (status, text) in [
            (IndexStatus::Building { done: 0, total: 0 }, "Indexing…"),
            (
                IndexStatus::Building { done: 3, total: 9 },
                "Indexing 3/9 files",
            ),
            (IndexStatus::Truncated, "Indexed the first 20000 files"),
            (
                IndexStatus::Failed("boom".into()),
                "Context search unavailable: boom",
            ),
        ] {
            rt.update(|s, _| s.editor.files.search.index = status);
            rt.frame(1.0 / 60.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| el.text.as_deref() == Some(text)),
                "missing {text}"
            );
        }
        rt.update(|s, _| s.editor.files.search.index = IndexStatus::Idle);
        settle(&mut rt);
        assert!(!rt.elements().iter().any(|el| {
            el.text.as_deref().is_some_and(|text| {
                text.starts_with("Indexing") || text.starts_with("Context search unavailable")
            })
        }));
    }

    #[test]
    fn the_aside_follows_the_box_edited_last() {
        let s = scene();
        let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(tree_rows(&rt) > 0, "the tree shows by default");

        // Typing in the search box and letting the debounce fire shows the results.
        let r = textbox_named(&rt, "Search in files").rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        type_text(&mut rt, "main");
        rt.update(|s, tx| {
            crate::editor::search::poll(s, 1.0, tx);
        });
        settle(&mut rt);
        assert!(rt.state.editor.files.search.open);
        assert_eq!(tree_rows(&rt), 0, "the results replace the tree");

        // Typing in the file filter brings the tree back and keeps the search.
        let f = textbox_named(&rt, "Filter files").rect;
        click(&mut rt, f[0] + f[2] / 2.0, f[1] + f[3] / 2.0);
        type_text(&mut rt, "a");
        settle(&mut rt);
        assert!(!rt.state.editor.files.search.open);
        assert!(tree_rows(&rt) > 0, "the filtered tree shows");
        assert_eq!(rt.state.editor.files.search_edit.text, "main");
    }

    /// Desktop parity: a single click on a file row opens it — the press
    /// selects AND fires `on_select`, which routes through the draft guard
    /// into `request_doc_load` (bounded, generation-tagged read).
    #[test]
    fn single_click_file_row_requests_doc_load() {
        let mut rt = Runtime::new(scene(), files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // "src" starts closed; expand it first so a.rs is reachable, then
        // click the file row itself.
        let dir = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "treeitem" && e.label.as_deref() == Some("src"))
            .expect("src dir row mounted");
        let r = dir.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.frame(0.0);

        let file = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "treeitem" && e.label.as_deref() == Some("a.rs"))
            .expect("a.rs row visible after expand");
        let r = file.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);

        assert!(
            rt.state.editor.doc_load.is_some(),
            "single click issued the doc read"
        );
        assert_eq!(
            rt.state.editor.files.model.cursor(),
            Some("src/a.rs"),
            "row stayed selected"
        );
    }

    // -- refused-queue regressions: flags must never stick ---------------
    //
    // `project_id = None` makes `enqueue_read` return `false` deterministically
    // — the same contract a full or disconnected queue gives. No reply will
    // ever arrive, so `loading`/`doc_load` must be settled by the caller.

    #[test]
    fn rejected_refresh_clears_loading_and_surfaces_error() {
        let mut s = scene();
        s.editor.project_id = None;
        refresh_files(&mut s);
        assert!(!s.editor.files.loading, "refusal clears loading");
        assert!(s.editor.files.error.is_some(), "refusal sets files.error");
        assert!(s.editor.notice.is_some(), "refusal raises the notice bar");
    }

    #[test]
    fn accepted_refresh_arms_loading() {
        let mut s = scene();
        refresh_files(&mut s);
        assert!(s.editor.files.loading, "accepted read arms loading");
        assert!(s.editor.files.error.is_none());
        assert!(s.editor.notice.is_none());
    }

    #[test]
    fn rejected_doc_load_keeps_doc_and_arms_no_token() {
        let mut s = scene();
        let file = app_core::git_view::GitViewFile {
            path: "src/a.rs".into(),
            kind: "text",
            text: Some("fn main() {}\n".into()),
            truncated: false,
            size: 12,
        };
        s.editor.doc = Some(crate::editor::draft::OpenDoc::new("src/a.rs", &file));
        s.editor.project_id = None;

        request_doc_load(&mut s, "src/b.rs", None);
        assert!(
            s.editor.doc_load.is_none(),
            "refused read arms no dangling doc_load token"
        );
        let doc = s.editor.doc.as_ref().expect("old doc retained");
        assert_eq!(doc.path, "src/a.rs", "previous document untouched");
        assert!(s.editor.files.error.is_some());
        assert!(s.editor.notice.is_some());
    }

    #[test]
    fn accepted_doc_load_arms_token() {
        let mut s = scene();
        request_doc_load(&mut s, "src/a.rs", Some(3));
        assert!(s.editor.doc_load.is_some(), "accepted read arms doc_load");
        assert!(s.editor.files.error.is_none());
        assert!(s.editor.notice.is_none());
    }

    // -- doc-bar seams: Show changes layer, reload-from-disk, markdown ---

    fn open_text_doc(s: &mut State, path: &str, text: &str) {
        let file = app_core::git_view::GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        };
        s.editor.doc = Some(crate::editor::draft::OpenDoc::new(path, &file));
    }

    /// ⌘⇧C copies the selection's whole lines with their path and range.
    #[test]
    fn the_snapshot_chord_copies_the_selected_lines() {
        let mut s = scene();
        open_text_doc(
            &mut s,
            "src/a.rs",
            "fn one() {}\nfn two() {}\nfn three() {}\n",
        );
        {
            let doc = s.editor.doc.as_mut().unwrap();
            doc.code.edit.focused = true;
            let start = doc.code.edit.text.find("fn two").unwrap();
            let end = start + "fn two() {}".len();
            doc.code.edit.set_selection(start, end);
        }
        let mut rt = kb_runtime(s);
        let clip = rune::clipboard::memory();
        rt.use_clipboard(&clip);
        rt.key(KeyEvent {
            key: Key::Command('c'),
            mods: Mods {
                cmd: true,
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(
            clip.text().map(|t| t.to_string()).as_deref(),
            Some("src/a.rs:2 (rust)\n\n```rust\nfn two() {}\n```\n")
        );
        assert_eq!(
            rt.state.notice.as_deref(),
            Some("Snapshot copied to clipboard")
        );
    }

    /// The footer chip is mounted and reports the missing session instead of
    /// writing bytes.
    #[test]
    fn the_send_chip_reports_a_missing_session() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        let mut rt = kb_runtime(s);
        let chip = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Send snapshot to terminal") && !e.exiting)
            .expect("send chip mounted");
        click(
            &mut rt,
            chip.rect[0] + chip.rect[2] / 2.0,
            chip.rect[1] + chip.rect[3] / 2.0,
        );
        assert_eq!(
            rt.state.notice.as_deref(),
            Some("No live terminal session to send to")
        );
    }

    fn status(path: &str) -> app_core::git_view::StatusEntry {
        app_core::git_view::StatusEntry {
            path: path.into(),
            orig_path: None,
            status: "modified",
            added: None,
            removed: None,
        }
    }

    fn changes_data() -> app_core::git_view::GitViewChanges {
        app_core::git_view::GitViewChanges {
            branch: Some("main".into()),
            head: "abc1234".into(),
            conflicts: vec![],
            staged: vec![status("src/a.rs")],
            unstaged: vec![status("src/b.rs")],
            untracked: vec![status("new.txt")],
            ahead: None,
            operation: None,
            merge_message: None,
        }
    }

    #[test]
    fn media_conflict_uses_guarded_file_load_instead_of_external_open() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        let mut data = changes_data();
        data.conflicts.push(status("asset.pdf"));
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.update(|s, tx| crate::editor::changes::activate_entry(s, "conflict", "asset.pdf", tx));
        let queued: Vec<_> = jobs.try_iter().collect();
        assert!(
            queued
                .iter()
                .any(|j| matches!(&j.req, Req::File { path, .. } if path == "asset.pdf"))
        );
    }

    #[test]
    fn mark_resolved_requires_marker_free_editable_conflict_and_saves_before_stage() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_text_doc(
            &mut s,
            "src/a.rs",
            "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\n",
        );
        let mut data = changes_data();
        data.conflicts.push(status("src/a.rs"));
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        mark_resolved(&mut s);
        assert_eq!(
            s.editor.files.stage_prompt.as_deref(),
            Some("src/a.rs"),
            "markers open the stage confirmation"
        );
        assert!(
            jobs.try_recv().is_err(),
            "the confirmation owns it: nothing is saved or enqueued"
        );
        s.editor.files.stage_prompt = None; // Cancel
        let doc = s.editor.doc.as_mut().unwrap();
        doc.code.edit.set_selection(0, doc.code.edit.text.len());
        doc.code.edit.insert("resolved\n");
        doc.code.text_edited();
        mark_resolved(&mut s);
        let job = jobs.try_recv().unwrap();
        assert!(matches!(job.req, Req::SaveFile { text, .. } if text == "resolved\n"));
        assert!(s.editor.doc.as_ref().unwrap().resolve_after_save);
        assert!(jobs.try_recv().is_err(), "stage waits for save reply");
        mark_resolved(&mut s);
        assert!(
            jobs.try_recv().is_err(),
            "second press while saving ignored"
        );
    }

    /// Leftover markers don't block Mark Resolved — they ask first: the
    /// dialog opens, nothing is saved or enqueued, and Cancel dismisses
    /// without a job. Stage then runs the same save-then-stage flow with
    /// `allow_markers: true` on the request.
    #[test]
    fn mark_resolved_with_markers_opens_the_confirmation() {
        let button = |rt: &Runtime<State>, label: &str| {
            rt.elements()
                .into_iter()
                .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("{label} mounted"))
        };
        let press = |rt: &mut Runtime<State>, label: &str| {
            let b = button(rt, label);
            click(rt, b.rect[0] + b.rect[2] / 2.0, b.rect[1] + b.rect[3] / 2.0);
        };

        // A dirty draft with the markers still in: the dialog, not a refusal.
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_text_doc(
            &mut s,
            "src/a.rs",
            "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\n",
        );
        let mut data = changes_data();
        data.conflicts.push(status("src/a.rs"));
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        s.editor.doc.as_mut().unwrap().code.edit.insert("edited\n");
        let mut rt = kb_runtime(s);

        press(&mut rt, "Mark Resolved");
        assert_eq!(
            rt.state.editor.files.stage_prompt.as_deref(),
            Some("src/a.rs"),
            "markers open the confirmation"
        );
        assert!(
            jobs.try_iter().next().is_none(),
            "nothing is saved or enqueued while the dialog is open"
        );
        press(&mut rt, "Cancel");
        assert!(rt.state.editor.files.stage_prompt.is_none());
        assert!(jobs.try_iter().next().is_none(), "cancel enqueues nothing");

        // Stage: a dirty doc saves first, and the landed save stages it —
        // with `allow_markers` carried through from the confirmation.
        press(&mut rt, "Mark Resolved");
        press(&mut rt, "Stage");
        assert!(rt.state.editor.files.stage_prompt.is_none());
        let save = jobs
            .try_iter()
            .find(|j| matches!(&j.req, Req::SaveFile { .. }))
            .expect("a dirty doc saves first");
        assert!(rt.state.editor.doc.as_ref().unwrap().resolve_after_save);
        rt.update(|s, _| {
            s.editor.apply_reply(crate::editor::backend::Reply {
                req: save.req,
                generation: save.generation,
                checkout_key: save.checkout_key,
                result: Ok(crate::editor::backend::ReplyData::Saved(
                    app_core::git_view::GitViewFile {
                        path: "src/a.rs".into(),
                        kind: "text",
                        text: Some(
                            "edited\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\n".into(),
                        ),
                        truncated: false,
                        size: 60,
                    },
                )),
            })
        });
        assert!(
            jobs.try_iter().any(|j| matches!(
                &j.req,
                Req::StageResolved { path, allow_markers: true, .. } if path == "src/a.rs"
            )),
            "the confirmed stage sends allow_markers"
        );

        // A clean doc stages directly — no save — still carrying
        // `allow_markers` from the confirmation.
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_text_doc(
            &mut s,
            "src/a.rs",
            "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\n",
        );
        let mut data = changes_data();
        data.conflicts.push(status("src/a.rs"));
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        let mut rt = kb_runtime(s);
        press(&mut rt, "Mark Resolved");
        press(&mut rt, "Stage");
        assert!(
            jobs.try_iter().any(|j| matches!(
                &j.req,
                Req::StageResolved { path, allow_markers: true, .. } if path == "src/a.rs"
            )),
            "clean doc stages directly with allow_markers"
        );
    }

    /// A marker-free conflict — even a `Title\n=======\n` setext heading,
    /// which is never a marker — skips the dialog and stages with
    /// `allow_markers: false`.
    #[test]
    fn mark_resolved_without_markers_needs_no_dialog() {
        for text in ["resolved\n", "Title\n=======\nbody\n"] {
            let mut s = scene();
            let (backend, jobs) = crate::editor::backend::channel_backend();
            s.editor.backend = backend;
            open_text_doc(&mut s, "src/a.rs", text);
            let mut data = changes_data();
            data.conflicts.push(status("src/a.rs"));
            s.editor.changes.data = Some(data);
            s.editor.changes.checkout = s.editor.checkout_key.clone();
            mark_resolved(&mut s);
            assert!(
                s.editor.files.stage_prompt.is_none(),
                "marker-free text opens no dialog: {text:?}"
            );
            assert!(
                jobs.try_iter().any(|j| matches!(
                    &j.req,
                    Req::StageResolved { path, allow_markers: false, .. } if path == "src/a.rs"
                )),
                "clean marker-free doc stages directly: {text:?}"
            );
        }
    }

    /// A missing conflict file can't be resolved inline: the pane explains
    /// the choice and offers the kind's whole-file buttons, which enqueue
    /// `Req::Resolve` just like the row menu items do.
    #[test]
    fn missing_file_conflict_shows_the_resolve_buttons_in_the_pane() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        s.editor.doc = Some(crate::editor::draft::OpenDoc::new(
            "src/gone.rs",
            &app_core::git_view::GitViewFile {
                path: "src/gone.rs".into(),
                kind: "missing",
                text: None,
                truncated: false,
                size: 0,
            },
        ));
        let mut data = changes_data();
        data.conflicts.push(app_core::git_view::StatusEntry {
            path: "src/gone.rs".into(),
            orig_path: None,
            status: "deleted-by-us",
            added: None,
            removed: None,
        });
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Choose how to resolve this file.")),
            "the pane explains the choice"
        );
        let button = |rt: &Runtime<State>, label: &str| {
            rt.elements()
                .into_iter()
                .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("{label} mounted"))
        };
        button(&rt, "Keep their version");
        let delete = button(&rt, "Delete file");
        click(
            &mut rt,
            delete.rect[0] + delete.rect[2] / 2.0,
            delete.rect[1] + delete.rect[3] / 2.0,
        );
        assert!(
            jobs.try_iter().any(|j| matches!(
                &j.req,
                Req::Resolve { path, action } if path == "src/gone.rs" && action == "delete"
            )),
            "Delete file enqueues the delete resolve"
        );
    }

    /// A deletion/addition conflict still resolves as a whole-file choice
    /// when the file Git left on disk is editable text: the pane explains
    /// the choice and offers the kind's buttons, like the missing-file
    /// case — there is no merged text to edit inline.
    #[test]
    fn deletion_conflict_shows_the_resolve_buttons_for_an_editable_file() {
        for (status, keep) in [
            ("deleted-by-them", "Keep our version"),
            ("added-by-them", "Keep their version"),
        ] {
            let mut s = scene();
            let (backend, jobs) = crate::editor::backend::channel_backend();
            s.editor.backend = backend;
            open_text_doc(&mut s, "src/one.rs", "the surviving side\n");
            let mut data = changes_data();
            data.conflicts.push(app_core::git_view::StatusEntry {
                path: "src/one.rs".into(),
                orig_path: None,
                status,
                added: None,
                removed: None,
            });
            s.editor.changes.data = Some(data);
            s.editor.changes.checkout = s.editor.checkout_key.clone();
            let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
            rt.frame(0.0);
            rt.frame(1.0 / 60.0);

            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Choose how to resolve this file.")),
                "{status}: the pane explains the choice"
            );
            let button = |rt: &Runtime<State>, label: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| !e.exiting && e.role == "button" && e.label.as_deref() == Some(label))
                    .unwrap_or_else(|| panic!("{status}: {label} mounted"))
            };
            button(&rt, keep);
            let delete = button(&rt, "Delete file");
            click(
                &mut rt,
                delete.rect[0] + delete.rect[2] / 2.0,
                delete.rect[1] + delete.rect[3] / 2.0,
            );
            assert!(
                jobs.try_iter().any(|j| matches!(
                    &j.req,
                    Req::Resolve { path, action } if path == "src/one.rs" && action == "delete"
                )),
                "{status}: Delete file enqueues the delete resolve"
            );
        }
    }

    /// An editable `both-modified` file keeps the inline editor: no
    /// whole-file buttons and no choice line — the conflict text is what
    /// the user edits.
    #[test]
    fn editable_modified_conflict_shows_no_whole_file_buttons() {
        let mut s = scene();
        let (backend, _jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_text_doc(
            &mut s,
            "src/a.rs",
            "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> side\n",
        );
        let mut data = changes_data();
        data.conflicts.push(app_core::git_view::StatusEntry {
            path: "src/a.rs".into(),
            orig_path: None,
            status: "both-modified",
            added: None,
            removed: None,
        });
        s.editor.changes.data = Some(data);
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        for want in [
            "Choose how to resolve this file.",
            "Use Current",
            "Use Incoming",
        ] {
            assert!(
                !rt.elements().iter().any(|e| {
                    e.text.as_deref() == Some(want) || e.label.as_deref() == Some(want)
                }),
                "an editable both-modified pane never shows {want:?}"
            );
        }
    }

    /// `path_is_dirty` answers for the open document only: the same path
    /// with a dirty draft is true; a clean doc, another path, or no doc
    /// is false.
    #[test]
    fn path_is_dirty_tracks_the_active_document() {
        let mut s = scene();
        assert!(!s.editor.path_is_dirty("src/a.rs"), "no doc → false");
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        assert!(!s.editor.path_is_dirty("src/a.rs"), "clean → false");
        assert!(!s.editor.path_is_dirty("src/b.rs"), "other path → false");
        s.editor.doc.as_mut().unwrap().code.edit.insert("edited\n");
        assert!(s.editor.path_is_dirty("src/a.rs"), "dirty draft → true");
        assert!(
            !s.editor.path_is_dirty("src/b.rs"),
            "still only the active path"
        );
        s.editor.doc.as_mut().unwrap().discard();
        assert!(!s.editor.path_is_dirty("src/a.rs"), "discarded → false");
    }

    /// `layerFor` parity: conflict > staged > unstaged > untracked, exact
    /// path match, and only while the data belongs to THIS checkout.
    #[test]
    fn changed_layer_priority_and_checkout_freshness() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        assert!(
            changed_layer(&s, "src/a.rs").is_none(),
            "no data → no layer"
        );

        s.editor.changes.data = Some(changes_data());
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        assert_eq!(changed_layer(&s, "src/a.rs"), Some("staged"));
        assert_eq!(changed_layer(&s, "src/b.rs"), Some("unstaged"));
        assert_eq!(changed_layer(&s, "new.txt"), Some("untracked"));
        assert_eq!(changed_layer(&s, "other.rs"), None, "path must match");

        // A conflict entry wins over staged for the same path.
        s.editor
            .changes
            .data
            .as_mut()
            .unwrap()
            .conflicts
            .push(status("src/a.rs"));
        assert_eq!(changed_layer(&s, "src/a.rs"), Some("conflict"));

        // Data stamped for another checkout never leaks into this bar.
        s.editor.changes.checkout = Some("deadbeef".into());
        assert!(changed_layer(&s, "src/a.rs").is_none());
        s.editor.changes.checkout = None;
        assert!(changed_layer(&s, "src/a.rs").is_none());
    }

    /// Reload arms `doc_reload` only on an accepted enqueue and never
    /// touches the draft before the reply lands.
    #[test]
    fn accepted_reload_arms_token_and_keeps_draft() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        s.editor.doc.as_mut().unwrap().save_error = Some("disk conflict".into());
        navigation::request_doc_reload(&mut s);
        assert!(s.editor.doc_reload.is_some(), "accepted reload arms token");
        let doc = s.editor.doc.as_ref().unwrap();
        assert_eq!(doc.code.edit.text, "fn main() {}\n", "draft untouched");
        assert_eq!(doc.save_error.as_deref(), Some("disk conflict"));
    }

    /// Reload from disk over unsaved edits asks first; Cancel keeps them and
    /// Reload sends the read. A clean doc reloads without asking.
    #[test]
    fn reload_over_unsaved_edits_asks_first() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        ask_reload(&mut s);
        assert!(
            s.editor.files.reload_prompt.is_none(),
            "clean doc: no question"
        );
        assert!(s.editor.doc_reload.is_some());

        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        s.editor.doc.as_mut().unwrap().code.edit.insert("edited\n");
        ask_reload(&mut s);
        assert_eq!(s.editor.files.reload_prompt.as_deref(), Some("src/a.rs"));
        assert!(
            s.editor.doc_reload.is_none(),
            "nothing sent before the answer"
        );
        s.editor.files.reload_prompt = None; // Cancel
        assert!(s.editor.doc_reload.is_none());
        ask_reload(&mut s);
        confirm_reload(&mut s);
        assert!(s.editor.files.reload_prompt.is_none());
        assert!(s.editor.doc_reload.is_some(), "Reload sends the read");
    }

    #[test]
    fn rejected_reload_arms_no_token_and_keeps_draft() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        s.editor.doc.as_mut().unwrap().save_error = Some("disk conflict".into());
        s.editor.project_id = None; // enqueue_read refuses deterministically
        navigation::request_doc_reload(&mut s);
        assert!(s.editor.doc_reload.is_none(), "refusal arms no token");
        let doc = s.editor.doc.as_ref().unwrap();
        assert_eq!(doc.path, "src/a.rs");
        assert_eq!(doc.code.edit.text, "fn main() {}\n");
        assert!(s.editor.notice.is_some(), "refusal surfaces a notice");
    }

    fn blamed_scene() -> State {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\nfn two() {}\n");
        let doc = s.editor.doc.as_mut().unwrap();
        doc.code.blame_visible = true;
        doc.code.blame = Some(crate::editor::blame::Blame {
            lines: ["Alice", "Bob"]
                .map(|author| crate::editor::blame::BlameLine {
                    author: author.into(),
                    time: crate::editor::blame::now_ms(),
                    ..Default::default()
                })
                .into(),
        });
        s
    }

    /// A dirty draft hides the annotation; nothing is drawn in its place.
    #[test]
    fn a_dirty_draft_hides_the_blame_annotation() {
        let mut s = blamed_scene();
        s.editor.doc.as_mut().unwrap().code.blame_visible = false;
        let mut rt = Runtime::new(s, files_only, (1200.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let els = rt.elements();
        assert!(
            !els.iter().any(|e| e.key.as_deref() == Some(BLAME_NOTE_KEY)),
            "a hidden annotation was mounted"
        );
        assert!(
            !els.iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.contains("Alice")),
            "a dirty draft must not show the stale annotation"
        );
    }

    /// The inline-blame annotation and its toggle chip are part of the code
    /// surface: the caret's line is annotated after its last character.
    #[test]
    fn the_blame_annotation_renders_at_the_end_of_the_caret_line() {
        let s = blamed_scene();
        let mut rt = Runtime::new(s, files_only, (1200.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let els = rt.elements();
        let ls: Vec<&str> = els.iter().filter_map(|e| e.label.as_deref()).collect();
        assert!(ls.contains(&"Blame"), "the blame chip is missing: {ls:?}");
        let field = els
            .iter()
            .find(|e| e.key.as_deref() == Some(FIELD_KEY))
            .expect("the code field is missing");
        let note = els
            .iter()
            .find(|e| e.key.as_deref() == Some(BLAME_NOTE_KEY))
            .expect("the blame annotation is missing");
        let expected_x = field.rect[0] + rune::text::advance("fn main() {}", CODE_STYLE);
        assert!(
            (note.rect[0] - expected_x).abs() < 1.0,
            "annotation starts after the line: {:?} vs {expected_x}",
            note.rect
        );
        assert!(
            (note.rect[1] - field.rect[1]).abs() < 1.0,
            "annotation sits on the caret's line: {:?} vs {:?}",
            note.rect,
            field.rect
        );
        assert!(
            note.text.as_deref().is_some_and(|t| t.contains("Alice")),
            "the annotation names the author: {:?}",
            note.text
        );
    }

    /// Moving the caret moves the annotation to that line's end.
    #[test]
    fn the_blame_annotation_follows_the_caret_line() {
        let mut s = blamed_scene();
        let line_two = s
            .editor
            .doc
            .as_ref()
            .unwrap()
            .code
            .edit
            .text
            .find("fn two")
            .unwrap();
        s.editor.doc.as_mut().unwrap().code.edit.set_caret(line_two);
        let mut rt = Runtime::new(s, files_only, (1200.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let els = rt.elements();
        let field = els
            .iter()
            .find(|e| e.key.as_deref() == Some(FIELD_KEY))
            .expect("the code field is missing");
        let note = els
            .iter()
            .find(|e| e.key.as_deref() == Some(BLAME_NOTE_KEY))
            .expect("the blame annotation is missing");
        let expected_x = field.rect[0] + rune::text::advance("fn two() {}", CODE_STYLE);
        assert!(
            (note.rect[0] - expected_x).abs() < 1.0,
            "annotation starts after the second line: {:?} vs {expected_x}",
            note.rect
        );
        assert!(
            (note.rect[1] - (field.rect[1] + CODE_STYLE.line_px())).abs() < 1.0,
            "annotation moved to the second line: {:?} vs {:?}",
            note.rect,
            field.rect
        );
        assert!(
            note.text.as_deref().is_some_and(|t| t.contains("Bob")),
            "the annotation names the second line's author: {:?}",
            note.text
        );
    }

    /// The doc bar mounts Show changes / Reload from disk / Save at the
    /// narrow 760px editor width, and Show changes routes through the guard
    /// into `changes::select_entry` + the Changes section.
    #[test]
    fn doc_bar_buttons_present_and_show_changes_navigates() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        s.editor.changes.data = Some(changes_data());
        s.editor.changes.checkout = s.editor.checkout_key.clone();
        s.editor.doc.as_mut().unwrap().save_error = Some("disk conflict".into());
        let mut rt = Runtime::new(s, files_only, (760.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let ls = labels(&rt);
        for want in ["Save", "Show changes", "Reload from disk"] {
            assert!(ls.iter().any(|l| l == want), "missing {want}: {ls:?}");
        }
        // Clean doc → Save renders disabled; `.disabled` is ARIA/focus-only
        // on ElementInfo, so the press-guard re-check in doc_bar is what a
        // stray click hits (covered by the state tests above).

        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Show changes"))
            .expect("show changes button");
        let r = btn.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.frame(0.0);
        assert_eq!(
            rt.state.editor.section,
            crate::editor::state::Section::Changes,
            "Show changes lands on the Changes section"
        );
        assert_eq!(
            rt.state.editor.changes.layer.as_deref(),
            Some("staged"),
            "patch pane targeted the staged layer"
        );
        assert_eq!(
            rt.state.editor.changes.patch_path.as_deref(),
            Some("src/a.rs")
        );
    }

    /// Clicking Reload from disk issues `Req::ReloadFile` through the
    /// navigation seam — `doc_reload` arms, the draft stays put.
    #[test]
    fn reload_button_issues_reload_file() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "fn main() {}\n");
        s.editor.doc.as_mut().unwrap().save_error = Some("disk conflict".into());
        let mut rt = Runtime::new(s, files_only, (760.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Reload from disk"))
            .expect("reload button");
        let r = btn.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.frame(0.0);
        assert!(rt.state.editor.doc_reload.is_some(), "reload token armed");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "fn main() {}\n",
            "draft preserved until the reply"
        );
    }

    /// The disk-check row: Overwrite exists only for a text drift, Reload
    /// is its pair there and inert on a deleted or non-text file (the
    /// press-guard re-check is what a stray click on an ARIA-disabled
    /// button hits). A matching save failure folds into the one row.
    #[test]
    fn notice_row_offers_overwrite_only_for_a_changed_file() {
        // Text elements expose `text`, buttons `label`.
        let shown = |rt: &Runtime<State>, want: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(want))
        };
        // Changed + the matching save error: one row, Overwrite + Reload.
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        open_text_doc(&mut s, "src/a.rs", "original\n");
        {
            let doc = s.editor.doc.as_mut().unwrap();
            doc.code.edit.text = "buffer wins".into();
            doc.disk_notice = Some(draft::DiskNotice::Changed);
            doc.save_error = Some("the file changed on disk; reload it before saving".into());
        }
        let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let ls = labels(&rt);
        assert!(shown(&rt, "File changed on disk"), "{ls:?}");
        assert!(ls.iter().any(|l| l == "Overwrite"), "{ls:?}");
        assert!(ls.iter().any(|l| l == "Reload from disk"), "{ls:?}");
        assert!(
            !rt.elements()
                .iter()
                .filter_map(|e| e.text.as_deref())
                .any(|t| t.starts_with("save failed")),
            "the matching save error folds into the notice row: {ls:?}"
        );
        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Overwrite"))
            .expect("overwrite button");
        let r = btn.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        let job = jobs
            .try_iter()
            .find(|j| matches!(&j.req, Req::OverwriteFile { .. }))
            .expect("OverwriteFile enqueued");
        assert!(
            matches!(&job.req, Req::OverwriteFile { path, text } if path == "src/a.rs" && text == "buffer wins"),
            "the buffer text is written, not the baseline"
        );
        // Deleted and no-longer-text: their text, no Overwrite, an inert
        // Reload.
        for (notice, want) in [
            (draft::DiskNotice::Deleted, "File deleted on disk"),
            (draft::DiskNotice::NotText, "File is no longer text"),
        ] {
            let mut s = scene();
            let (backend, jobs) = crate::editor::backend::channel_backend();
            s.editor.backend = backend;
            open_text_doc(&mut s, "src/a.rs", "original\n");
            s.editor.doc.as_mut().unwrap().disk_notice = Some(notice);
            let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
            rt.frame(0.0);
            let ls = labels(&rt);
            assert!(shown(&rt, want), "{want}: {ls:?}");
            assert!(!ls.iter().any(|l| l == "Overwrite"), "{want}: {ls:?}");
            let btn = rt
                .elements()
                .into_iter()
                .find(|e| e.label.as_deref() == Some("Reload from disk"))
                .expect("reload button mounted disabled");
            let r = btn.rect;
            click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            assert!(
                jobs.try_iter()
                    .all(|j| !matches!(&j.req, Req::ReloadFile { .. })),
                "{want}: the inert reload sends nothing"
            );
        }
    }

    #[test]
    fn markdown_links_resolve_against_the_open_doc() {
        let at = |url| local_link("docs/a.md", url);
        assert_eq!(at("b.md").as_deref(), Some("docs/b.md"));
        assert_eq!(at("./sub/b.md#top").as_deref(), Some("docs/sub/b.md"));
        assert_eq!(at("../README.md").as_deref(), Some("README.md"));
        assert_eq!(at("/src/x.rs?plain=1").as_deref(), Some("src/x.rs"));
        assert_eq!(at("my%20file.md").as_deref(), Some("docs/my file.md"));
        assert_eq!(at("#top"), None);
        assert_eq!(at("../../x.md"), None);
    }

    #[test]
    fn web_links_are_recognised() {
        for url in ["https://x.dev/a", "mailto:a@b.c", "//cdn.x/y"] {
            assert!(is_web_link(url), "{url}");
        }
        for url in ["b.md", "../a.md", "/a.md", "#top", "docs/a:b.md"] {
            assert!(!is_web_link(url), "{url}");
        }
    }

    /// `.MDX` (any case) gets the Preview toggle like `.md`; toggling flips
    /// `markdown_preview` and the button label.
    #[test]
    fn markdown_mdx_case_insensitive_toggle() {
        let mut s = scene();
        open_text_doc(&mut s, "docs/README.MDX", "# Title\n");
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Preview"))
            .expect("Preview toggle for .MDX");
        let r = btn.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.frame(0.0);
        assert!(
            rt.state.editor.doc.as_ref().unwrap().markdown_preview,
            "preview toggled on"
        );
        let ls = labels(&rt);
        assert!(ls.iter().any(|l| l == "Markdown"), "label flipped: {ls:?}");
    }

    /// A truncated (read-only) markdown file still gets the preview toggle
    /// — desktop shows Preview/Raw for any text markdown doc.
    #[test]
    fn read_only_markdown_still_previews() {
        let mut s = scene();
        let file = app_core::git_view::GitViewFile {
            path: "big.md".into(),
            kind: "text",
            text: Some("# Heading\nbody\n".into()),
            truncated: true,
            size: 4096,
        };
        s.editor.doc = Some(crate::editor::draft::OpenDoc::new("big.md", &file));
        assert!(!s.editor.doc.as_ref().unwrap().editable());
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);

        let btn = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Preview"))
            .expect("Preview toggle on read-only markdown");
        let r = btn.rect;
        click(&mut rt, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        rt.frame(0.0);
        assert!(
            rt.state.editor.doc.as_ref().unwrap().markdown_preview,
            "read-only markdown previews"
        );
    }

    /// A truncated text file uses the code surface: the monospace code text
    /// with the line-number gutter, not the proportional read-only text.
    #[test]
    fn truncated_text_uses_the_code_surface() {
        let mut s = scene();
        let file = app_core::git_view::GitViewFile {
            path: "big.log".into(),
            kind: "text",
            text: Some("one\ntwo\nthree\n".into()),
            truncated: true,
            size: 2 * 1024 * 1024,
        };
        s.editor.doc = Some(crate::editor::draft::OpenDoc::new("big.log", &file));
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let keys: Vec<String> = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.key.clone())
            .collect();
        assert!(
            keys.iter().any(|k| k == crate::editor::code::TEXT_KEY),
            "read-only code text mounted: {keys:?}"
        );
        assert!(
            !keys.iter().any(|k| k == crate::editor::code::FIELD_KEY),
            "no editable field for a truncated file"
        );
    }

    // -- pane resizing -----------------------------------------------------

    fn pane_grip(rt: &Runtime<State>) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| {
                e.role == "separator" && e.label.as_deref() == Some("Resize file list and editor")
            })
            .expect("files pane grip mounted")
    }

    fn drag_x(rt: &mut Runtime<State>, x0: f32, y: f32, x1: f32) {
        rt.pointer_move(x0, y);
        rt.pointer_down(x0, y);
        rt.frame(1.0 / 60.0);
        for i in 1..=4 {
            rt.pointer_move(x0 + (x1 - x0) * i as f32 / 4.0, y);
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(x1, y);
        rt.frame(1.0 / 60.0);
    }

    /// The grip is a real separator (not a Tab stop), spans the pane height,
    /// and dragging it right widens the persisted aside width.
    #[test]
    fn pane_grip_drags_and_arms_persist() {
        let mut rt = Runtime::new(scene(), files_only, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let g = pane_grip(&rt);
        assert!(!g.focusable, "grip is not a Tab stop (kit parity)");
        assert!(g.rect[3] > 100.0, "grip spans the pane height: {g:?}");
        let (x, y) = (g.rect[0] + g.rect[2] / 2.0, g.rect[1] + g.rect[3] / 2.0);
        drag_x(&mut rt, x, y, x + 80.0);

        let w = rt.state.editor.history.layout.panes.files_aside;
        assert!((w - 360.0).abs() < 1.0, "drag +80px: 280 -> {w}");
        assert!(
            rt.state.editor.history.layout_dirty,
            "layout_dirty arms the settings lane"
        );
        let json = rt.state.editor.history.layout.to_json();
        assert!(json.contains("\"filesAside\":360"), "stored doc: {json}");
    }

    /// Docked right, the grip sits on the aside's leading edge with no tree row
    /// under it, dragging it left widens the list, and an AT Increment widens
    /// it too — the grip's value is the width on either side.
    #[test]
    fn right_docked_grip_clears_the_rows_and_widens_both_ways() {
        let mut s = scene();
        s.list_aside_side = crate::sidebar::Side::Right;
        let mut rt = Runtime::new(s, files_only, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let g = pane_grip(&rt);
        let grip_end = g.rect[0] + g.rect[2];
        let rows = rt.elements().into_iter().filter(|e| e.role == "treeitem");
        assert!(
            rows.clone().count() > 0 && rows.into_iter().all(|e| e.rect[0] >= grip_end),
            "no tree row starts under the grip at {:?}",
            g.rect
        );

        let (x, y) = (g.rect[0] + g.rect[2] / 2.0, g.rect[1] + g.rect[3] / 2.0);
        drag_x(&mut rt, x, y, x - 80.0);
        let dragged = rt.state.editor.history.layout.panes.files_aside;
        assert!(
            (dragged - 360.0).abs() < 1.0,
            "drag left +80px: 280 -> {dragged}"
        );

        assert!(rt.accessibility_action("files-pane-grip", rune::a11y::Action::Increment, None));
        rt.frame(1.0 / 60.0);
        let stepped = rt.state.editor.history.layout.panes.files_aside;
        assert!(
            (stepped - dragged - f64::from(pane_layout::GRIP_STEP)).abs() < 1.0,
            "Increment widens by one step: {dragged} -> {stepped}"
        );
    }

    /// Dragging past either bound clamps: the static PANE_MIN..=PANE_MAX
    /// range AND the viewport max (row width - SIBLING_MIN).
    #[test]
    fn pane_drag_clamps_min_and_viewport() {
        // 500px row leaves 260px for the aside (500 - SIBLING_MIN 240).
        let mut rt = Runtime::new(scene(), files_only, (500.0, 400.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.editor.pane_row_w > 400.0, "row measured");

        let g = pane_grip(&rt);
        let (x, y) = (g.rect[0] + g.rect[2] / 2.0, g.rect[1] + g.rect[3] / 2.0);
        drag_x(&mut rt, x, y, x + 500.0);
        let expected = pane_layout::max_width(rt.state.editor.pane_row_w);
        assert!(
            (rt.state.editor.history.layout.panes.files_aside - expected as f64).abs() < 1.0,
            "right drag clamps to viewport max {expected}"
        );
        assert!(expected <= 260.0, "narrow row caps the aside: {expected}");

        // The grip moved with the aside — re-query before the next drag.
        let g = pane_grip(&rt);
        let (x, y) = (g.rect[0] + g.rect[2] / 2.0, g.rect[1] + g.rect[3] / 2.0);
        drag_x(&mut rt, x, y, x - 900.0);
        assert_eq!(
            rt.state.editor.history.layout.panes.files_aside,
            pane_layout::PANE_MIN as f64,
            "left drag clamps to PANE_MIN"
        );
    }

    /// At the 760px QA viewport the grip stays inside the window and a
    /// modest drag still lands inside the persisted bounds.
    #[test]
    fn pane_grip_fits_760_viewport() {
        let mut rt = Runtime::new(scene(), files_only, (760.0, 480.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        let g = pane_grip(&rt);
        assert!(
            g.rect[0] >= 0.0 && g.rect[0] + g.rect[2] <= 760.5,
            "grip inside viewport: {:?}",
            g.rect
        );
        let (x, y) = (g.rect[0] + g.rect[2] / 2.0, g.rect[1] + g.rect[3] / 2.0);
        drag_x(&mut rt, x, y, x - 60.0);
        let w = rt.state.editor.history.layout.panes.files_aside;
        assert!(
            (pane_layout::PANE_MIN as f64..=pane_layout::PANE_MAX as f64).contains(&w),
            "dragged width {w} stays in static bounds"
        );
    }

    /// A restored oversized width re-clamps through flex on a narrow row:
    /// the stored value stays the user's choice while the rendered aside
    /// yields to the SIBLING_MIN detail floor.
    #[test]
    fn restored_oversized_width_clamps_on_narrow_row() {
        let mut s = scene();
        s.editor
            .history
            .layout
            .panes
            .set(PaneKind::FilesAside, 480.0);
        let mut rt = Runtime::new(s, files_only, (500.0, 400.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        // Stored intent is preserved…
        assert!((rt.state.editor.history.layout.panes.files_aside - 480.0).abs() < f64::EPSILON);
        // …and the viewport max the grip advertises is the clamped one.
        let g = pane_grip(&rt);
        assert!(
            g.rect[0] + g.rect[2] <= 500.5,
            "clamped aside keeps the grip on-screen: {:?}",
            g.rect
        );
    }

    // ---- keyboard seams ----------------------------------------------------

    /// Runtime with the app-level keyboard handler attached, like `main.rs`.
    fn kb_runtime(s: State) -> Runtime<State> {
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.on_key = Some(crate::editor::keyboard::on_key);
        rt.frame(0.0);
        rt
    }

    fn key_text(rt: &mut Runtime<State>, t: &str) {
        rt.key(KeyEvent {
            key: Key::Text(t.to_string()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
    }

    fn texts(rt: &Runtime<State>) -> Vec<String> {
        rt.elements().into_iter().filter_map(|e| e.text).collect()
    }

    fn vim_scene(text: &str) -> State {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", text);
        s.editor.apply_vim_enabled(true);
        s.editor.doc.as_mut().unwrap().code.edit.focused = true;
        s
    }

    #[test]
    fn vim_motions_chip_and_block_caret_route_only_when_enabled() {
        let mut rt = kb_runtime(vim_scene("one two\nthree four\n"));
        key_text(&mut rt, "l");
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().code.edit.focus, 1);
        key_text(&mut rt, "w");
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().code.edit.focus, 4);
        assert!(texts(&rt).iter().any(|t| t == "NORMAL"));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(VIM_CARET_KEY)),
            "the block caret mounts outside Insert"
        );
        key_text(&mut rt, "2");
        assert!(texts(&rt).iter().any(|t| t == "2"), "pending count shows");
        key_text(&mut rt, "l");
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().code.edit.focus, 6);
        assert!(!texts(&rt).iter().any(|t| t == "2"));
    }

    #[test]
    fn vim_insert_passes_typing_and_escape_keeps_focus() {
        let mut rt = kb_runtime(vim_scene("ab\n"));
        key_text(&mut rt, "i");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.vim.mode,
            crate::editor::vim::Mode::Insert
        );
        assert!(texts(&rt).iter().any(|t| t == "INSERT"));
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(VIM_CARET_KEY) && !e.exiting),
            "Insert uses the native bar caret"
        );
        type_text(&mut rt, "xy");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "xyab\n"
        );
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.code.vim.mode, crate::editor::vim::Mode::Normal);
        assert!(doc.code.edit.focused, "Escape must not blur the field");
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "xyab\n",
            "Tab in Normal is consumed"
        );
    }

    #[test]
    fn vim_off_keeps_native_typing_and_hides_the_chip() {
        let mut s = scene();
        open_text_doc(&mut s, "src/a.rs", "one two\n");
        s.editor.doc.as_mut().unwrap().code.edit.focused = true;
        let mut rt = kb_runtime(s);
        key_text(&mut rt, "l");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "lone two\n",
            "with Vim off the field types the key natively"
        );
        assert!(texts(&rt).iter().all(|t| t != "NORMAL"));
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(VIM_CARET_KEY) && !e.exiting)
        );
    }

    #[test]
    fn vim_dd_is_one_undo_step_and_fills_the_register() {
        let mut rt = kb_runtime(vim_scene("one\ntwo\nthree\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(4);
        key_text(&mut rt, "d");
        key_text(&mut rt, "d");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "one\nthree\n"
        );
        assert_eq!(rt.state.editor.vim_register.text, "two\n");
        assert!(rt.state.editor.vim_register.linewise);
        key_text(&mut rt, "u");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "one\ntwo\nthree\n",
            "one undo restores the whole delete"
        );
    }

    #[test]
    fn vim_yy_and_p_paste_the_register() {
        let mut rt = kb_runtime(vim_scene("one\ntwo\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(0);
        key_text(&mut rt, "y");
        key_text(&mut rt, "y");
        key_text(&mut rt, "p");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "one\none\ntwo\n"
        );
    }

    #[test]
    fn vim_paste_falls_back_to_the_clipboard() {
        let mut rt = kb_runtime(vim_scene("ab"));
        let clip = rune::clipboard::memory();
        clip.set_text("XY");
        rt.use_clipboard(&clip);
        key_text(&mut rt, "p");
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "aXYb",
            "an empty register reads the system clipboard"
        );
    }

    #[test]
    fn vim_normal_rejects_an_ime_commit() {
        let mut rt = kb_runtime(vim_scene("ab\n"));
        rt.ime(rune::Ime::Commit("x".into()));
        rt.frame(0.0);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.code.edit.text, "ab\n", "Normal mode never edits");
        assert_eq!(doc.code.edit.focus, 0);
        assert_eq!(doc.code.vim.mode, crate::editor::vim::Mode::Normal);
    }

    #[test]
    fn vim_visual_shows_the_chip_and_range() {
        let mut rt = kb_runtime(vim_scene("one two\n"));
        key_text(&mut rt, "v");
        key_text(&mut rt, "e");
        assert!(texts(&rt).iter().any(|t| t == "VISUAL"));
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.code.vim_visual_range(), Some(0..3));
        assert_eq!(doc.code.edit.focus, 2, "the caret stays on the character");
        key_text(&mut rt, "d");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            " two\n"
        );
        assert!(texts(&rt).iter().any(|t| t == "NORMAL"));
    }

    #[test]
    fn vim_search_opens_without_moving_and_commits_on_enter() {
        let mut rt = kb_runtime(vim_scene("foo bar foo baz\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(0);
        key_text(&mut rt, "/");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert!(doc.code.find.open);
        assert_eq!(doc.code.edit.focus, 0, "opening does not move the caret");
        assert!(doc.code.find.query.focused);
        type_text(&mut rt, "foo");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.focus,
            0,
            "typing does not jump either"
        );
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert!(!doc.code.find.open);
        assert_eq!(doc.code.edit.focus, 8, "Enter lands on the next match");
    }

    #[test]
    fn vim_search_escape_restores_the_caret() {
        let mut rt = kb_runtime(vim_scene("foo bar foo\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(4);
        key_text(&mut rt, "/");
        type_text(&mut rt, "foo");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert!(!doc.code.find.open);
        assert_eq!(doc.code.edit.focus, 4);
        assert!(doc.code.edit.focused);
    }

    #[test]
    fn vim_n_and_star_repeat_the_search() {
        let mut rt = kb_runtime(vim_scene("foo bar foo baz\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(0);
        key_text(&mut rt, "/");
        type_text(&mut rt, "foo");
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().code.edit.focus, 8);
        key_text(&mut rt, "n");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.focus,
            0,
            "n wraps forward"
        );
        key_text(&mut rt, "N");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.focus,
            8,
            "N goes back"
        );

        let mut rt = kb_runtime(vim_scene("foo bar foo baz\n"));
        rt.state.editor.doc.as_mut().unwrap().code.edit.set_caret(0);
        key_text(&mut rt, "*");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.code.find.query.text, "foo");
        assert_eq!(doc.code.edit.focus, 8);
    }

    fn vim_command(rt: &mut Runtime<State>, text: &str) {
        key_text(rt, ":");
        type_text(rt, text);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
    }

    #[test]
    fn vim_command_bar_opens_and_escape_closes() {
        let mut rt = kb_runtime(vim_scene("one\ntwo\n"));
        key_text(&mut rt, ":");
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some(crate::editor::code::VIM_CMD_KEY)),
            "the command bar mounts"
        );
        assert!(!rt.state.editor.doc.as_ref().unwrap().code.edit.focused);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert!(doc.code.vim_cmd.is_none());
        assert!(doc.code.edit.focused, "Escape returns focus to the code");
    }

    #[test]
    fn vim_quit_raises_the_guard_or_closes_the_tab() {
        let mut rt = kb_runtime(vim_scene("one\n"));
        key_text(&mut rt, "i");
        type_text(&mut rt, "x");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        vim_command(&mut rt, "q");
        assert!(rt.state.editor.guard.is_some(), "a dirty tab asks first");

        let mut rt = kb_runtime(vim_scene("one\n"));
        vim_command(&mut rt, "q");
        assert!(rt.state.editor.doc.is_none(), "a clean tab closes outright");
    }

    #[test]
    fn vim_write_requests_a_save() {
        let mut rt = kb_runtime(vim_scene("one\n"));
        key_text(&mut rt, "i");
        type_text(&mut rt, "x");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        vim_command(&mut rt, "w");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert!(doc.code.vim_cmd.is_none(), "the bar closes");
        assert!(
            doc.saving || doc.save_error.is_some() || !doc.dirty(),
            "the save was attempted"
        );
    }

    #[test]
    fn vim_write_quit_resumes_the_close_after_saving() {
        let mut rt = kb_runtime(vim_scene("one\n"));
        key_text(&mut rt, "i");
        type_text(&mut rt, "x");
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        vim_command(&mut rt, "wq");
        assert!(
            rt.state.editor.save_resume.is_some(),
            "the close waits for the save"
        );
        assert!(rt.state.editor.guard.is_none());
    }

    #[test]
    fn vim_line_command_reveals_the_line() {
        let text: String = (1..=12).map(|i| format!("line {i}\n")).collect();
        let mut rt = kb_runtime(vim_scene(&text));
        vim_command(&mut rt, "12");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        let line = doc.code.edit.line_range(11);
        assert_eq!(doc.code.edit.range(), (line.start, line.end));
    }

    #[test]
    fn vim_unknown_command_keeps_the_bar_open() {
        let mut rt = kb_runtime(vim_scene("one\n"));
        vim_command(&mut rt, "bogus");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        let cmd = doc.code.vim_cmd.as_ref().expect("the bar stays open");
        assert_eq!(cmd.error.as_deref(), Some("Unknown command: :bogus"));
    }

    fn tree_row(rt: &Runtime<State>, name: &str) -> rune::runtime::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.role == "treeitem" && e.label.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("tree row {name} mounted"))
    }

    fn files_runtime(s: State) -> Runtime<State> {
        let mut rt = Runtime::new(
            s,
            |s, cx| {
                let content = files_only(s, cx);
                let mut layer = Vec::new();
                menu_layer(s, &mut layer);
                rune_kit::root(content, layer)
            },
            (900.0, 700.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    fn chord(c: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        }
    }

    fn plain(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            mods: rune::Mods::default(),
        }
    }

    /// F2 turns the row into a field with the name before the extension
    /// selected; typing replaces it and Enter renames. Escape leaves a new
    /// entry's blank row without sending anything.
    #[test]
    fn rename_and_new_happen_in_the_row_itself() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        let mut rt = files_runtime(s);
        click_tree_row(&mut rt, "src");
        click_tree_row(&mut rt, "a.rs");
        while jobs.try_iter().next().is_some() {}
        rt.key(plain(Key::Function(2)));
        rt.frame(1.0 / 60.0);
        let inline = rt.state.editor.files.inline.as_ref().expect("rename field");
        assert_eq!(
            inline.kind,
            InlineKind::Rename {
                id: "src/a.rs".into()
            }
        );
        assert_eq!(inline.edit.range(), (0, 1), "the stem is selected");
        rt.key(plain(Key::Text("z".into())));
        rt.frame(1.0 / 60.0);
        rt.key(plain(Key::Enter));
        rt.frame(1.0 / 60.0);
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::RenamePath { path, new_name } if path == "src/a.rs" && new_name == "z.rs"
        )));

        rt.update(|s, _| ask_for_new(s, "docs", true));
        rt.frame(1.0 / 60.0);
        let row = InlineKind::New {
            dir: "docs".into(),
            folder: true,
        }
        .row_id();
        assert!(tree_get(&rt.state).contains(&row));
        assert!(rt.state.editor.files.model.is_expanded("docs"));
        rt.key(plain(Key::Escape));
        rt.frame(1.0 / 60.0);
        assert!(rt.state.editor.files.inline.is_none());
        assert!(!tree_get(&rt.state).contains(&row));
        assert!(jobs.try_iter().next().is_none(), "Escape sends nothing");
    }

    /// ⌘C / ⌘V copy into the folder under the cursor, ⌘D copies beside,
    /// ⌘X / ⌘V moves, and ⌘⌫ asks before the Trash.
    #[test]
    fn tree_chords_copy_cut_paste_duplicate_and_trash() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        let co = s.editor.checkout.clone().unwrap();
        let mut rt = files_runtime(s);
        click_tree_row(&mut rt, "top.txt");
        while jobs.try_iter().next().is_some() {}
        rt.key(chord('c'));
        rt.frame(1.0 / 60.0);
        click_tree_row(&mut rt, "docs");
        while jobs.try_iter().next().is_some() {}
        rt.key(chord('v'));
        rt.frame(1.0 / 60.0);
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::CopyPaths { sources, dir } if dir == "docs" && sources == &vec![co.join("top.txt")]
        )));
        rt.key(chord('d'));
        rt.frame(1.0 / 60.0);
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::CopyPaths { sources, dir } if dir.is_empty() && sources == &vec![co.join("docs")]
        )));
        click_tree_row(&mut rt, "README.md");
        rt.key(chord('x'));
        rt.frame(1.0 / 60.0);
        click_tree_row(&mut rt, "src");
        while jobs.try_iter().next().is_some() {}
        rt.key(chord('v'));
        rt.frame(1.0 / 60.0);
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::MovePath { path, directory } if path == "README.md" && directory == &co.join("src")
        )));
        assert!(
            rt.state.editor.files.clipboard.is_none(),
            "a cut pastes once"
        );
        click_tree_row(&mut rt, "top.txt");
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.editor.files.delete_prompt.as_deref(),
            Some("top.txt")
        );
    }

    /// A right-click below the last row opens the root's menu; files dropped
    /// from another app are copied into the folder under the drop.
    #[test]
    fn the_space_below_the_rows_has_a_menu_and_takes_dropped_files() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        let mut rt = files_runtime(s);
        let photo = PathBuf::from("/tmp/outside/photo.png");
        let docs = tree_row(&rt, "docs");
        let at = (docs.rect[0] + 30.0, docs.rect[1] + docs.rect[3] / 2.0);
        rt.drag_files(vec![photo.clone()], Some(at));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.editor.files.drop_target.as_deref(), Some("docs"));
        rt.drop_files(vec![photo.clone()], Some(at));
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.editor.files.drop_target.is_none());
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::CopyPaths { sources, dir } if dir == "docs" && sources == &vec![photo.clone()]
        )));

        let last = tree_row(&rt, "top.txt");
        let (x, y) = (last.rect[0] + 20.0, last.rect[1] + last.rect[3] + 60.0);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        assert_eq!(
            rt.state.editor.files.menu.as_ref().map(|m| m.id.as_str()),
            Some("")
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.label.as_deref() == Some("New Folder…"))
        );
    }

    /// Click the tree row labelled `name`; the press also moves DOM focus to
    /// the tree root (the nearest focusable ancestor), which is what routes
    /// later keys through the composite `tree_key` handler.
    fn click_tree_row(rt: &mut Runtime<State>, name: &str) {
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "treeitem" && e.label.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("tree row {name} mounted"));
        click(rt, e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
        rt.frame(0.0);
        assert!(
            rt.elements().iter().any(|e| e.focused && e.role == "tree"),
            "tree holds focus after row click"
        );
    }

    /// A right-click anywhere on a nested row names that row — the menu
    /// opens on it with the pointer's position, not on the cursor row.
    #[test]
    fn secondary_press_on_a_row_opens_its_menu() {
        let mut rt = kb_runtime(scene());
        click_tree_row(&mut rt, "docs");
        click_tree_row(&mut rt, "README.md");
        let row = rt
            .elements()
            .into_iter()
            .find(|e| e.role == "treeitem" && e.label.as_deref() == Some("guide.md"))
            .expect("the folder opened");
        let (x, y) = (row.rect[0] + 60.0, row.rect[1] + row.rect[3] / 2.0);
        rt.pointer_move(x, y);
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        rt.frame(1.0 / 60.0);
        let menu = rt.state.editor.files.menu.as_ref().expect("menu opened");
        assert_eq!(menu.id, "docs/guide.md");
        assert_eq!((menu.x, menu.y), (x, y));
        assert_eq!(
            rt.state.editor.files.model.cursor(),
            Some("docs/guide.md"),
            "the row is selected"
        );
    }

    /// Clicking an ignored directory asks for its entries instead of doing
    /// nothing, and a second click on one already read sends no second job.
    #[test]
    fn clicking_an_ignored_directory_reads_its_entries() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        s.editor.files.ignored = vec!["target/".into()];
        s.editor.rebuild_file_model();
        let mut rt = kb_runtime(s);
        click_tree_row(&mut rt, "target");
        let sent: Vec<_> = jobs.try_iter().collect();
        assert!(
            sent.iter()
                .any(|j| matches!(&j.req, Req::IgnoredChildren { dir } if dir == "target")),
            "the directory was requested"
        );
        rt.state
            .editor
            .files
            .ignored_open
            .insert("target".into(), Vec::new());
        click_tree_row(&mut rt, "target");
        assert!(jobs.try_iter().next().is_none(), "already read: no new job");
    }

    /// Move to Trash asks first; confirming sends the job, and an open draft
    /// under the entry blocks it.
    #[test]
    fn move_to_trash_confirms_then_sends_and_a_draft_blocks_it() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        s.editor.files.delete_prompt = Some("docs/guide.md".into());
        let mut rt = kb_runtime(s);
        let button = |rt: &Runtime<State>, label: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.label.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("{label} mounted"))
        };
        let cancel = button(&rt, "Cancel");
        click(&mut rt, cancel.rect[0] + 5.0, cancel.rect[1] + 5.0);
        assert!(rt.state.editor.files.delete_prompt.is_none());
        assert!(jobs.try_iter().next().is_none(), "cancel sends nothing");

        rt.state.editor.files.delete_prompt = Some("docs/guide.md".into());
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        // Let the dialog's entrance finish before pressing.
        rt.frame(1.0);
        let confirm = button(&rt, "Move to Trash");
        click(
            &mut rt,
            confirm.rect[0] + confirm.rect[2] / 2.0,
            confirm.rect[1] + confirm.rect[3] / 2.0,
        );
        assert!(rt.state.editor.files.delete_prompt.is_none());
        assert!(
            jobs.try_iter()
                .any(|j| matches!(&j.req, Req::TrashPath { path } if path == "docs/guide.md"))
        );

        let mut doc = crate::editor::draft::OpenDoc::new(
            "docs/guide.md",
            &app_core::git_view::GitViewFile {
                path: "docs/guide.md".into(),
                kind: "text",
                text: Some("x".into()),
                truncated: false,
                size: 1,
            },
        );
        doc.code.edit.text = "edited".into();
        rt.state.editor.doc = Some(doc);
        submit_trash(&mut rt.state, "docs");
        assert!(
            jobs.try_iter().next().is_none(),
            "a draft blocks the delete"
        );
        assert!(
            rt.state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("save or discard"))
        );
    }

    /// Creation is still scoped to the selected folder; overflow actions are
    /// available from the same pane.
    #[test]
    fn the_toolbar_creates_in_the_selected_folder_and_collapses_all() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        let mut rt = Runtime::new(
            s,
            |s, cx| {
                let content = files_only(s, cx);
                let mut layer = Vec::new();
                menu_layer(s, &mut layer);
                rune_kit::root(content, layer)
            },
            (900.0, 700.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let tool = |rt: &Runtime<State>, label: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.role == "button" && e.label.as_deref() == Some(label))
                .unwrap_or_else(|| panic!("{label} button mounted"))
        };
        for label in ["New File", "New Folder", "File actions"] {
            tool(&rt, label);
        }
        click_tree_row(&mut rt, "src");
        click_tree_row(&mut rt, "a.rs");
        let new_file = tool(&rt, "New File");
        click(&mut rt, new_file.rect[0] + 5.0, new_file.rect[1] + 5.0);
        assert_eq!(
            rt.state
                .editor
                .files
                .inline
                .as_ref()
                .map(|i| i.kind.clone()),
            Some(InlineKind::New {
                dir: "src".into(),
                folder: false
            }),
            "a selected file creates beside itself"
        );
        assert!(rt.state.sidebar_input.is_none(), "no prompt in the middle");
        rt.frame(1.0 / 60.0);
        let field = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("files-inline-name"))
            .expect("the name field sits in the tree");
        let src_row = tree_row(&rt, "src");
        assert!(field.rect[1] > src_row.rect[1], "under its folder");
        rt.key(KeyEvent {
            key: rune::Key::Text("util/c.rs".into()),
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        rt.key(KeyEvent {
            key: rune::Key::Enter,
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.state.editor.files.inline.is_none());
        assert!(jobs.try_iter().any(|j| matches!(
            &j.req,
            Req::CreateEntry { dir, name, folder: false } if dir == "src" && name == "util/c.rs"
        )));
        assert!(
            !tree_get(&rt.state).contains(
                &InlineKind::New {
                    dir: "src".into(),
                    folder: false
                }
                .row_id()
            ),
            "the blank row went with the field"
        );
        submit_new(&mut rt.state, "src", true, "   ");
        assert!(
            jobs.try_iter().next().is_none(),
            "an empty name sends nothing"
        );

        assert!(rt.state.editor.files.model.is_expanded("src"));
        let actions = tool(&rt, "File actions");
        click(&mut rt, actions.rect[0] + 12.0, actions.rect[1] + 12.0);
        settle(&mut rt);
        let collapse = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.label.as_deref() == Some("Collapse All"))
            .expect("Collapse All in the actions menu");
        click(&mut rt, collapse.rect[0] + 5.0, collapse.rect[1] + 5.0);
        assert!(!rt.state.editor.files.model.is_expanded("src"));
        assert!(!rt.state.editor.files.actions_open);
    }

    #[test]
    fn a_new_entry_goes_in_the_folder_of_the_row_or_the_root() {
        let s = scene();
        let model = tree_get(&s);
        assert_eq!(entry_dir(model, "src"), "src", "a folder is its own target");
        assert_eq!(entry_dir(model, "src/a.rs"), "src");
        assert_eq!(entry_dir(model, "top.txt"), "", "a root file → the root");
        assert_eq!(selected_dir(&s), "", "nothing selected → the root");
    }

    #[test]
    fn a_row_id_decodes_the_escaped_row_segment_of_the_element_path() {
        let s = scene();
        let model = tree_get(&s);
        let id = |path: &str| row_id(model, path);
        assert_eq!(
            id("#0/files/viewport/rows/#!src%2Fa.rs/label"),
            Some("src/a.rs".into())
        );
        assert_eq!(id("#0/files/viewport/rows/src/icon"), Some("src".into()));
        assert_eq!(id("#0/files/viewport/rows/top.txt"), Some("top.txt".into()));
        assert_eq!(id("#0/files/viewport/rows/#!nope%2Fx/label"), None);
        assert_eq!(id("#0/files/toolbar"), None);
    }

    #[test]
    fn file_drag_submits_one_move_only_on_a_valid_folder_drop() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        let checkout = s.editor.checkout.clone().unwrap();
        let mut rt = kb_runtime(s);
        let point = |rt: &Runtime<State>, label: &str| {
            let row = rt
                .elements()
                .into_iter()
                .find(|e| e.role == "treeitem" && e.label.as_deref() == Some(label))
                .unwrap();
            (row.rect[0] + 60.0, row.rect[1] + row.rect[3] / 2.0)
        };
        let (sx, sy) = point(&rt, "top.txt");
        let (dx, dy) = point(&rt, "docs");
        let (fx, fy) = point(&rt, "README.md");
        for (x, y, target, cancel) in [
            (fx, fy, None, false),
            (dx, dy, Some("docs"), true),
            (dx, dy, Some("docs"), false),
        ] {
            rt.pointer_move(sx, sy);
            rt.pointer_down(sx, sy);
            rt.frame(0.0);
            rt.pointer_move(x, y);
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state
                    .editor
                    .files
                    .drag
                    .as_ref()
                    .and_then(|drag| drag.target.as_deref()),
                target,
            );
            assert!(jobs.try_recv().is_err(), "hover never sends a move");
            if cancel {
                rt.cancel_pointer();
            } else {
                rt.pointer_up(x, y);
            }
            rt.frame(1.0 / 60.0);
            assert!(rt.state.editor.files.drag.is_none());
            if target.is_some() && !cancel {
                assert!(matches!(
                    jobs.try_recv().unwrap().req,
                    Req::MovePath { path, directory } if path == "top.txt" && directory == checkout.join("docs")
                ));
            }
            assert!(jobs.try_recv().is_err(), "at most one write on drop");
        }
        assert!(
            rt.state.editor.doc_load.is_none(),
            "drag does not open a tab"
        );
    }

    #[test]
    fn folders_can_be_nested_or_dragged_out_to_the_pinned_checkout_root() {
        let (backend, jobs) = crate::editor::backend::channel_backend();
        let mut s = scene();
        s.editor.backend = backend;
        s.editor.files.paths = vec!["a/child/grandchild/note.txt".into(), "b/keep.txt".into()];
        s.editor.rebuild_file_model();
        for folder in ["a", "a/child"] {
            s.editor.files.model.set_expanded(folder, true);
        }
        let checkout = s.editor.checkout.clone().unwrap();
        let mut rt = kb_runtime(s);
        let point = |rt: &Runtime<State>, key: &str| {
            let [x, y, w, h] = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing row {key}"))
                .rect;
            (x + w / 2.0, y + h / 2.0)
        };
        for (source, row, target) in [
            ("a", CHECKOUT_ROOT_KEY, None),
            ("a", "a/child", None),
            ("a", "b", Some("b")),
            ("a/child/grandchild", "a", Some("a")),
            ("a/child", CHECKOUT_ROOT_KEY, Some("")),
        ] {
            let (sx, sy) = point(&rt, source);
            let (x, y) = point(&rt, row);
            rt.pointer_move(sx, sy);
            rt.pointer_down(sx, sy);
            rt.frame(0.0);
            rt.pointer_move(x, y);
            rt.frame(1.0 / 60.0);
            assert_eq!(
                rt.state
                    .editor
                    .files
                    .drag
                    .as_ref()
                    .and_then(|d| d.target.as_deref()),
                target
            );
            if target == Some("") {
                assert!(texts(&rt).iter().any(|t| t == "Move here"));
            }
            assert!(jobs.try_recv().is_err(), "hover is not a move");
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            if let Some(target) = target {
                assert!(matches!(
                    jobs.try_recv().unwrap().req,
                    Req::MovePath { path, directory } if path == source && directory == checkout.join(target)
                ));
            }
            assert!(jobs.try_recv().is_err(), "at most one move on drop");
        }
    }

    #[test]
    fn empty_folders_remain_visible_without_any_indexed_files() {
        let mut s = scene();
        s.editor.files.paths.clear();
        s.editor.files.empty_dirs.insert("a".into());
        s.editor.files.empty_dirs.insert("b".into());
        s.editor.rebuild_file_model();
        assert_eq!(tree_rows(&kb_runtime(s)), 2);
    }

    /// `j`/`k` must reach global nav instead of the tree's typeahead: the
    /// highlight cursor moves (the model's own cursor follows via `reveal`)
    /// and no document opens.
    #[test]
    fn tree_jk_preempts_typeahead_without_opening() {
        let mut rt = kb_runtime(scene());
        click_tree_row(&mut rt, "docs"); // folder: selects+opens, never opens a doc
        assert!(rt.state.editor.doc.is_none());

        key_text(&mut rt, "j");
        let nav = rt.state.editor.keyboard.nav.clone().expect("j engaged nav");
        assert_eq!(nav.section, crate::editor::state::Section::Files);
        assert_eq!(nav.index, 0);
        // The tree cursor visibly followed the nav row.
        assert_eq!(rt.state.editor.files.model.cursor(), Some(nav.key.as_str()));
        assert!(
            rt.state.editor.doc.is_none() && rt.state.editor.doc_load.is_none(),
            "j/k never opens a document"
        );

        key_text(&mut rt, "j");
        assert_eq!(rt.state.editor.keyboard.nav.as_ref().unwrap().index, 1);
        key_text(&mut rt, "k");
        assert_eq!(rt.state.editor.keyboard.nav.as_ref().unwrap().index, 0);
    }

    /// `1`–`4` switch sections before the tree can read them as typeahead.
    #[test]
    fn tree_digits_preempt_typeahead() {
        let mut rt = kb_runtime(scene());
        click_tree_row(&mut rt, "docs");
        key_text(&mut rt, "2");
        rt.frame(0.0);
        assert_eq!(
            rt.state.editor.section,
            crate::editor::state::Section::Changes,
            "digit 2 switched sections instead of typeahead"
        );
    }

    /// Letters the nav layer doesn't own stay native typeahead, and arrows
    /// keep the kit dispatch — including the existing select→open parity.
    #[test]
    fn tree_letters_and_arrows_stay_native() {
        let mut rt = kb_runtime(scene());
        click_tree_row(&mut rt, "docs");

        // "t" typeahead-jumps to top.txt and the preserved on_select opens it.
        key_text(&mut rt, "t");
        assert_eq!(
            rt.state.editor.files.model.cursor(),
            Some("top.txt"),
            "letter kept native typeahead"
        );
        assert!(
            rt.state.editor.keyboard.nav.is_none(),
            "typeahead letter is not a nav key"
        );
        assert!(
            rt.state.editor.doc_load.is_some() || rt.state.editor.doc.is_some(),
            "select→open parity preserved on typeahead move"
        );

        // Arrow Up moves the native cursor to the previous visible row.
        rt.state.editor.doc_load = None;
        rt.state.editor.doc = None;
        rt.key(KeyEvent {
            key: Key::Up,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        let cur = rt.state.editor.files.model.cursor().map(str::to_string);
        assert!(
            cur.is_some() && cur.as_deref() != Some("top.txt"),
            "arrow kept native move: {cur:?}"
        );
    }

    #[test]
    fn a_child_repository_root_is_protected_from_the_folder_tree() {
        let mut s = State::new(crate::test_handle());
        s.editor.checkout = Some(std::path::PathBuf::from("/work/folder"));
        s.editor.projects = vec![app_core::projects::ProjectView {
            project: app_core::store::Project {
                id: "child".into(),
                name: "child".into(),
                root: "/work/folder/child".into(),
                workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
                created_at: 0,
            },
            missing: false,
            parent_project_id: None,
        }];
        assert!(blocks_project_root(&s, "child"));
        assert!(!blocks_project_root(&s, "child/deeper"));
        assert!(!blocks_project_root(&s, "other"));
    }

    /// A dirty draft parked in another tab blocks rename and trash of the
    /// entry it sits under, exactly like the active document would.
    #[test]
    fn rename_and_trash_refuse_while_any_tab_under_them_is_dirty() {
        let mut s = scene();
        let (backend, jobs) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        let file = |path: &str, text: &str| app_core::git_view::GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        };
        s.editor.tabs.open(
            &mut s.editor.doc,
            crate::editor::draft::OpenDoc::new("src/a.rs", &file("src/a.rs", "clean")),
        );
        s.editor.tabs.open(
            &mut s.editor.doc,
            crate::editor::draft::OpenDoc::new("top.txt", &file("top.txt", "top")),
        );
        s.editor
            .tabs
            .parked
            .get_mut("src/a.rs")
            .unwrap()
            .code
            .edit
            .insert("dirty");
        while jobs.try_recv().is_ok() {}

        submit_rename(&mut s, "src", "src2");
        assert!(
            jobs.try_iter()
                .all(|j| !matches!(j.req, Req::RenamePath { .. })),
        );
        assert!(
            s.notice
                .as_deref()
                .is_some_and(|n| n.contains("save or discard")),
            "the rename explains the refusal: {:?}",
            s.notice
        );

        s.notice = None;
        submit_trash(&mut s, "src");
        assert!(
            jobs.try_iter()
                .all(|j| !matches!(j.req, Req::TrashPath { .. })),
        );
        assert!(
            s.notice
                .as_deref()
                .is_some_and(|n| n.contains("save or discard")),
            "the trash explains the refusal: {:?}",
            s.notice
        );

        let key = s.editor.checkout_key.clone().unwrap();
        let dest = s.editor.checkout.as_ref().unwrap().join("docs");
        submit_move(&mut s, &key, "src", dest.clone());
        assert!(
            jobs.try_recv().is_err(),
            "a dirty descendant blocks the move"
        );
        // …while a checkout with only clean tabs still submits.
        s.editor.tabs.parked.get_mut("src/a.rs").unwrap().discard();
        submit_move(&mut s, "a different checkout", "src", dest.clone());
        assert!(
            jobs.try_recv().is_err(),
            "a stale picker callback cannot move a file"
        );
        submit_move(&mut s, &key, "src", dest.clone());
        assert!(matches!(
            jobs.try_recv().unwrap().req,
            Req::MovePath { path, directory } if path == "src" && directory == dest
        ));
        s.notice = None;
        submit_trash(&mut s, "src");
        assert!(
            jobs.try_iter()
                .any(|j| matches!(j.req, Req::TrashPath { .. })),
            "clean tabs let the trash through"
        );
    }

    // ---- editor tab bar --------------------------------------------------

    /// Open `path` as a real tab (registered in `tabs`, parked ones kept).
    fn open_tab_doc(s: &mut State, path: &str, text: &str) {
        let file = app_core::git_view::GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        };
        let doc = crate::editor::draft::OpenDoc::new(path, &file);
        s.editor.tabs.open(&mut s.editor.doc, doc);
    }

    fn doc_tabs(rt: &Runtime<State>) -> Vec<rune::ElementInfo> {
        let mut v: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.role == "tab" && e.key.as_deref().is_some_and(|k| k.starts_with("doc-tab:"))
            })
            .collect();
        v.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        v
    }

    /// The strip paints one tab per open path in open order, marks the
    /// dirty one, carries the full path as help, and disambiguates two
    /// files that share a name with their parent directory.
    #[test]
    fn tabs_paint_in_order_with_a_dirty_marker_and_distinct_labels() {
        let mut s = scene();
        open_tab_doc(&mut s, "docs/mod.rs", "d\n");
        open_tab_doc(&mut s, "src/mod.rs", "s\n");
        open_tab_doc(&mut s, "README.md", "r\n");
        // The parked middle tab is the dirty one.
        s.editor
            .tabs
            .parked
            .get_mut("src/mod.rs")
            .unwrap()
            .code
            .edit
            .insert("x");
        let bg = s.ink.bg;
        let rt = kb_runtime(s);

        let tabs = doc_tabs(&rt);
        assert_eq!(tabs.len(), 3, "one pill per open path");
        assert_eq!(
            tabs[0].label.as_deref(),
            Some("docs/mod.rs"),
            "same-named files label with their parent"
        );
        assert_eq!(
            tabs[1].label.as_deref(),
            Some("src/mod.rs, unsaved"),
            "the dirty parked tab is marked and disambiguated"
        );
        assert_eq!(tabs[2].label.as_deref(), Some("README.md"));
        assert_eq!(
            tabs[0].help.as_deref(),
            Some("docs/mod.rs"),
            "the full path is the tab's help"
        );
        assert_eq!(tabs[2].fill, bg, "the active tab is marked");
        let marker = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("doc-tab-dirty:src/mod.rs"))
            .expect("the dirty marker is mounted");
        assert_eq!(marker.text.as_deref(), Some("•"));
        let clean_marker = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("doc-tab-dirty:README.md"))
            .expect("the clean tab keeps its marker slot");
        assert!(
            clean_marker.text.as_deref().is_none_or(|t| t.is_empty()),
            "a clean tab's marker is blank: {:?}",
            clean_marker.text
        );
    }

    /// Clicking a tab activates it through `SwitchTab`; the × closes its
    /// tab through `CloseTab` without touching the active document.
    #[test]
    fn clicking_a_tab_activates_it_and_the_x_closes_its_tab() {
        let mut s = scene();
        open_tab_doc(&mut s, "src/a.rs", "a\n");
        open_tab_doc(&mut s, "src/b.rs", "b\n");
        open_tab_doc(&mut s, "src/c.rs", "c\n"); // active
        let mut rt = kb_runtime(s);

        let tab = doc_tabs(&rt)
            .into_iter()
            .find(|e| e.label.as_deref() == Some("a.rs"))
            .unwrap();
        click(&mut rt, tab.rect[0] + 20.0, tab.rect[1] + tab.rect[3] / 2.0);
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().path, "src/a.rs");
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "a\n",
            "the parked buffer swaps in untouched"
        );

        let close = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("Close b.rs"))
            .expect("the close button mounts");
        click(&mut rt, close.rect[0] + 8.0, close.rect[1] + 8.0);
        assert_eq!(
            rt.state.editor.tabs.order,
            vec!["src/a.rs".to_string(), "src/c.rs".to_string()],
            "the clean parked tab closed"
        );
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().path,
            "src/a.rs",
            "closing another tab leaves the active document alone"
        );
    }

    /// The next/previous chords cycle the tabs with wrap while the code
    /// field is focused — without indenting the buffer or moving the caret
    /// by words.
    #[test]
    fn the_step_chords_wrap_while_the_code_field_is_focused() {
        let mut s = scene();
        open_tab_doc(&mut s, "src/a.rs", "a\n");
        open_tab_doc(&mut s, "src/b.rs", "b\n");
        open_tab_doc(&mut s, "src/c.rs", "c text here\n"); // active
        let mut rt = kb_runtime(s);
        let field = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::editor::code::FIELD_KEY))
            .expect("the code field mounts");
        click(&mut rt, field.rect[0] + 30.0, field.rect[1] + 8.0);
        let caret = rt.state.editor.doc.as_ref().unwrap().code.edit.range();

        let chord = |key: Key, mods: Mods, rt: &mut Runtime<State>| {
            rt.key(KeyEvent { key, mods });
            rt.frame(0.0);
        };
        // `step_chord` binds ⌘⌥←/→ on macOS and Ctrl+PageUp/PageDown elsewhere.
        let ((next, next_mods), (prev, prev_mods)) = if cfg!(target_os = "macos") {
            let cmd_alt = Mods {
                cmd: true,
                alt: true,
                ..Mods::default()
            };
            ((Key::Right, cmd_alt), (Key::Left, cmd_alt))
        } else {
            let ctrl = Mods {
                ctrl: true,
                cmd: true,
                ..Mods::default()
            };
            ((Key::PageDown, ctrl), (Key::PageUp, ctrl))
        };
        chord(next, next_mods, &mut rt);
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().path,
            "src/a.rs",
            "the next chord wraps from the last tab to the first"
        );
        let parked_c = rt.state.editor.tabs.parked_doc("src/c.rs").unwrap();
        assert_eq!(
            parked_c.code.edit.text, "c text here\n",
            "no word-move edit"
        );
        assert_eq!(parked_c.code.edit.range(), caret, "no word-move caret");
        chord(prev, prev_mods, &mut rt);
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().path, "src/c.rs");
        // The shifted-bracket chord steps the same way on macOS, whichever
        // glyph the key report carries.
        if cfg!(target_os = "macos") {
            chord(
                Key::Command('}'),
                Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
                &mut rt,
            );
            assert_eq!(rt.state.editor.doc.as_ref().unwrap().path, "src/a.rs");
            chord(
                Key::Command('['),
                Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
                &mut rt,
            );
            assert_eq!(rt.state.editor.doc.as_ref().unwrap().path, "src/c.rs");
        }
        // A bare Tab still indents — only the chords were taken.
        chord(Key::Tab, Mods::default(), &mut rt);
        assert_ne!(
            rt.state.editor.doc.as_ref().unwrap().code.edit.text,
            "c text here\n",
            "plain Tab still reaches the field's indent"
        );
    }

    /// `⌃Tab` toggles between the two most recently used tabs and does
    /// nothing — consumes without an indent — with fewer than two.
    #[test]
    fn ctrl_tab_toggles_the_most_recent_tabs() {
        let mut s = scene();
        open_tab_doc(&mut s, "src/a.rs", "a\n");
        open_tab_doc(&mut s, "src/b.rs", "b\n");
        open_tab_doc(&mut s, "src/c.rs", "c\n"); // active; recent: c,b,a
        let mut rt = kb_runtime(s);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let ctrl_tab = |rt: &mut Runtime<State>| {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: ctrl,
            });
            rt.frame(0.0);
        };
        ctrl_tab(&mut rt);
        assert_eq!(rt.state.editor.doc.as_ref().unwrap().path, "src/b.rs");
        ctrl_tab(&mut rt);
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().path,
            "src/c.rs",
            "a second ⌃Tab toggles back"
        );

        // One tab: the chord is consumed and nothing happens — no indent.
        rt.state.editor.close_tab("src/b.rs");
        rt.state.editor.close_tab("src/a.rs");
        assert_eq!(rt.state.editor.tabs.order.len(), 1);
        ctrl_tab(&mut rt);
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.path, "src/c.rs");
        assert_eq!(doc.code.edit.text, "c\n", "a lone ⌃Tab inserts nothing");
    }

    /// `⌘W` closes the active clean tab outright and raises the one-file
    /// guard for a dirty one — it never reaches the window close.
    #[test]
    fn cmd_w_closes_a_clean_tab_and_guards_a_dirty_one() {
        let mut s = scene();
        open_tab_doc(&mut s, "src/a.rs", "a\n");
        open_tab_doc(&mut s, "src/b.rs", "b\n");
        open_tab_doc(&mut s, "src/c.rs", "c\n"); // active
        let mut rt = kb_runtime(s);
        let cmd_w = |rt: &mut Runtime<State>| {
            rt.key(KeyEvent {
                key: Key::Command('w'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            });
            rt.frame(0.0);
        };
        cmd_w(&mut rt);
        assert_eq!(
            rt.state.editor.tabs.order,
            vec!["src/a.rs".to_string(), "src/b.rs".to_string()]
        );
        assert_eq!(
            rt.state.editor.doc.as_ref().unwrap().path,
            "src/b.rs",
            "the left neighbour activates — c had no right"
        );

        rt.state.editor.doc.as_mut().unwrap().code.edit.insert("x");
        cmd_w(&mut rt);
        let guard = rt.state.editor.guard.as_ref().expect("dirty ⌘W guards");
        assert!(
            matches!(&guard.pending, PendingNav::CloseTab { path } if path == "src/b.rs"),
            "the guard's pending nav is the close: {:?}",
            guard.pending
        );
        assert_eq!(guard.doc_path, "src/b.rs");
        let doc = rt.state.editor.doc.as_ref().unwrap();
        assert_eq!(doc.path, "src/b.rs");
        assert!(doc.dirty(), "the draft survives the prompt");
    }

    /// With no document open the chords are not consumed — they fall
    /// through to whatever owned them before tabs existed.
    #[test]
    fn tab_chords_fall_through_with_no_document() {
        let mut s = scene();
        let mut tx = Tx::default();
        for ev in [
            KeyEvent {
                key: Key::Command('w'),
                mods: Mods {
                    cmd: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    ctrl: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Right,
                mods: Mods {
                    cmd: true,
                    alt: true,
                    ..Mods::default()
                },
            },
            KeyEvent {
                key: Key::Command('}'),
                mods: Mods {
                    cmd: true,
                    shift: true,
                    ..Mods::default()
                },
            },
        ] {
            assert!(
                !crate::editor::keyboard::on_key(&mut s, &ev, &mut tx),
                "{ev:?} falls through with no document"
            );
        }
        // And the bar itself stays hidden.
        let mut rt = kb_runtime(s);
        rt.frame(0.0);
        assert!(doc_tabs(&rt).is_empty(), "no document, no tab strip");
    }

    /// Open `path` as a tab in `s`, active.
    fn open_tab(s: &mut State, path: &str) {
        let file = app_core::git_view::GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some("x\n".into()),
            truncated: false,
            size: 2,
        };
        s.editor
            .tabs
            .open(&mut s.editor.doc, draft::OpenDoc::new(path, &file));
    }

    /// Like VS Code's explorer: the active tab's file is selected, the
    /// folders above it open and its row is queued to scroll into view —
    /// once per tab change, so the user can move the selection after.
    #[test]
    fn tree_follows_the_active_tab() {
        let mut s = scene();
        s.editor.files.model.collapse_all();
        open_tab(&mut s, "src/a.rs");
        assert!(s.editor.follow_active_doc());
        let m = &s.editor.files.model;
        assert!(m.is_selected("src/a.rs"));
        assert!(m.visible_row("src/a.rs").is_some(), "src opened");
        assert_eq!(s.editor.files.scroll_to.as_deref(), Some("src/a.rs"));

        s.editor.files.scroll_to = None;
        s.editor.files.model.select("top.txt");
        assert!(!s.editor.follow_active_doc(), "same tab: nothing moves");
        assert!(s.editor.files.model.is_selected("top.txt"));
        assert_eq!(s.editor.files.scroll_to, None);

        open_tab(&mut s, "docs/guide.md");
        assert!(s.editor.follow_active_doc());
        assert!(s.editor.files.model.is_selected("docs/guide.md"));
        assert!(!s.editor.files.model.is_selected("top.txt"));

        assert!(s.editor.activate_tab("src/a.rs"));
        assert!(s.editor.follow_active_doc(), "switching back follows");
        assert!(s.editor.files.model.is_selected("src/a.rs"));

        s.editor.close_tab("src/a.rs");
        assert!(s.editor.follow_active_doc(), "the neighbour that activates");
        assert!(s.editor.files.model.is_selected("docs/guide.md"));

        s.editor.close_tab("docs/guide.md");
        assert!(!s.editor.follow_active_doc(), "no tab: selection stays");
        assert!(s.editor.files.model.is_selected("docs/guide.md"));
        assert_eq!(s.editor.files.followed, None);
    }

    /// A tab opened before the file list lands is followed once it does;
    /// a pending reveal, a name being typed or a filter hiding the file
    /// holds the follow back until it clears.
    #[test]
    fn tree_follow_waits_for_the_tree() {
        let mut s = scene();
        s.editor.files.model_checkout = None;
        open_tab(&mut s, "src/b.rs");
        assert!(!s.editor.follow_active_doc(), "list still loading");
        s.editor.rebuild_file_model();
        assert!(s.editor.follow_active_doc());
        assert!(s.editor.files.model.is_selected("src/b.rs"));

        open_tab(&mut s, "src/a.rs");
        s.editor.files.reveal = Some("top.txt".into());
        assert!(!s.editor.follow_active_doc(), "a pending reveal goes first");
        s.editor.files.reveal = None;

        s.editor.files.filter = rune::edit::TextEdit::new("guide");
        s.editor.rebuild_file_model();
        assert!(!s.editor.follow_active_doc(), "the filter hides the file");
        s.editor.files.filter = rune::edit::TextEdit::new("");
        s.editor.rebuild_file_model();
        assert!(s.editor.follow_active_doc());
        assert!(s.editor.files.model.is_selected("src/a.rs"));
    }

    /// An explicit reveal (Changes' "Open in Files") keeps its row: the
    /// tree goes back to following only when the active tab changes.
    #[test]
    fn explicit_reveal_is_not_undone_by_the_follow() {
        let mut s = scene();
        open_tab(&mut s, "src/a.rs");
        let mut rt = Runtime::new(s, files_only, (900.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt.update(|st: &mut State, tx: &mut Tx| reveal_path(st, "top.txt", tx));
        rt.frame(1.0 / 60.0);
        let s = &mut rt.state;
        assert!(s.editor.files.model.is_selected("top.txt"));
        assert!(!s.editor.follow_active_doc());
        assert!(s.editor.files.model.is_selected("top.txt"));
        open_tab(s, "docs/guide.md");
        assert!(s.editor.follow_active_doc());
        assert!(s.editor.files.model.is_selected("docs/guide.md"));
    }
}
