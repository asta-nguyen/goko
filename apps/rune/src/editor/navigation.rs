//! Navigation guards and once-only external open-file/line requests.
//!
//! Every path that would drop or hide unsaved work — opening another file,
//! switching checkout/project, changing workspace view or settings, closing
//! the window, quitting — goes through [`navigate`]. A dirty draft raises a
//! [`Guard`] (Save / Discard / Cancel); Save enqueues the write and resumes
//! the pending navigation only when it lands, Discard reverts the buffer,
//! Cancel drops the request. Failed saves keep the draft and cancel the
//! navigation, matching the desktop store's semantics.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rune::Tx;

use crate::editor::backend::{self, Req};
use crate::editor::code::GoToRequest;
use crate::editor::go_to_definition as gtd;
use crate::editor::state::{EditorState, GoToPending, GoToStage, Notice, Section, checkout_key};
use crate::{State, View};

/// What a confirmed navigation should do once guards pass.
#[derive(Clone, Debug)]
pub enum PendingNav {
    /// Open `path` (checkout-relative) in the Files section, revealing `line`.
    OpenDoc { path: String, line: Option<u64> },
    /// Validated external open (OS open-file/URL): switch to `checkout`
    /// when its key differs, then open `path` there. Kept as ONE pending so
    /// the draft guard treats switch+open atomically — a Cancel drops both
    /// and a save-resume replays both, with the target identity intact.
    ExternalOpen {
        project_id: String,
        checkout: PathBuf,
        path: String,
        line: Option<u64>,
    },
    /// Switch project+checkout (validated before use).
    SelectCheckout {
        project_id: String,
        checkout: PathBuf,
    },
    OpenProjectRunCheckout {
        project_id: String,
        checkout: PathBuf,
    },
    /// Switch the selected project. Routed through the draft guard like
    /// every identity change: `project_id` only commits in `apply`, so a
    /// Cancel keeps BOTH the old project and its checkout/draft intact.
    SelectProject { project_id: String },
    /// Select a registered project's current owner and root after the guard.
    SelectMappedProject { project_id: String },
    /// Resolve a still-waiting session and focus it after the guard.
    OpenWaitingSession { session_id: String },
    /// Open any live session's tab, in its own workspace and checkout — the
    /// Sessions panel's row press.
    OpenSession { session_id: String },
    /// Switch workspace section inside the editor.
    SetSection(Section),
    /// Jump to one Changes entry: select `path` in `layer`'s patch pane and
    /// land on the Changes section. Routed through the draft guard like
    /// every navigation — a Cancel leaves selection and section untouched.
    ShowChanges { layer: String, path: String },
    /// Narrow History to one checkout-relative file and land on the section.
    /// Routed through the draft guard; a Cancel leaves the scope untouched.
    ShowFileHistory { path: String },
    /// Switch the app-level view (Terminal / Editor / Settings).
    SetView(View),
    /// Select a read-only file tab without changing the Editor's documents.
    SelectPreview { path: PathBuf },
    /// One guarded view+checkout navigation captured from the focused pane.
    EnterEditor {
        project_id: String,
        checkout: PathBuf,
    },
    /// Activate the tab `path` — a parked document swaps in without a
    /// reread. Never raises the draft guard: the active document parks.
    SwitchTab { path: String },
    /// Close the tab `path`. A dirty tab raises the one-file guard first;
    /// a clean tab closes outright. Closing the active tab activates its
    /// right neighbour, else the left one.
    CloseTab { path: String },
    /// Activate the tab `delta` positions away from the active one in tab
    /// order, wrapping — the `⌘⌥→`/`⌘⌥←` (or `Ctrl+PageDown`/`Ctrl+PageUp`)
    /// chords. Never raises the draft guard.
    StepTab(i32),
    /// Close the window (red button / Cmd-W path).
    CloseWindow,
    /// Quit the app (Cmd-Q / Dock Quit after an OS-level veto).
    Quit,
}

/// A guard awaiting the user's Save/Discard/Cancel decision.
#[derive(Clone, Debug)]
pub struct Guard {
    pub pending: PendingNav,
    /// Document the guard protects (active doc at raise time).
    pub doc_path: String,
    /// The other dirty paths a Save All still has to walk, in tab order.
    pub queue: Vec<String>,
    /// `true` when raised by the OS quit veto rather than in-app navigation.
    pub quitting: bool,
}

/// Route `pending` through the draft guard, then apply it.
pub fn navigate(s: &mut State, pending: PendingNav, tx: &mut Tx) {
    if s.editor.guard.is_some() {
        // A guard is already up: replace its pending target? No — the dialog
        // is modal; ignore further navigation attempts until it resolves.
        return;
    }
    // A second deliberate navigation supersedes a wait for a worktree list.
    // A terminal tab/pane focus change alone does not: the first Editor
    // press captured its own session and cwd.
    s.editor.session.pending_terminal = None;
    let pending = if matches!(pending, PendingNav::SetView(View::Editor))
        && s.view == View::Terminal
        && let Some(session_key) = s.focused_session_key()
    {
        let target = s.session_by_key(&session_key).and_then(|view| {
            let workspace = s.session_workspace(view);
            let (project_id, _) = crate::data::checkout_context(&workspace)?;
            Some(crate::editor::session::TerminalTarget {
                session_key: session_key.clone(),
                project_id: project_id.to_string(),
                cwd: view.info.cwd.clone(),
            })
        });
        if let Some(target) = target {
            if s.editor
                .sidebar_worktrees
                .get(&target.project_id)
                .and_then(|e| e.list.as_ref())
                .is_none()
            {
                let pending = s.editor.request_worktrees(&target.project_id);
                if pending {
                    s.editor.session.pending_terminal = Some(target);
                    return;
                }
                s.notice = Some("Editor checkout could not load; try again".into());
                PendingNav::SetView(View::Editor)
            } else if let Some(checkout) =
                crate::editor::session::terminal_checkout(s, &target.project_id, &target.cwd)
            {
                PendingNav::EnterEditor {
                    project_id: target.project_id,
                    checkout,
                }
            } else {
                s.notice = Some("Terminal checkout is no longer registered".into());
                PendingNav::SetView(View::Editor)
            }
        } else {
            s.notice = Some("Terminal has no registered checkout".into());
            PendingNav::SetView(View::Editor)
        }
    } else {
        pending
    };
    // A deliberate file/view/section navigation wins over a partly restored
    // tab set; late file replies from the restore cannot steal focus.
    crate::editor::session::cancel_restore(&mut s.editor);
    // A file preview never changes the Editor's documents, so moving between
    // the Terminal and the previews hides no draft; a switch that starts in
    // the Editor (or Settings) still goes through the guard below.
    if matches!(s.view, View::Terminal | View::Preview | View::Bots)
        && matches!(
            &pending,
            PendingNav::SelectPreview { .. }
                | PendingNav::SetView(View::Terminal | View::Preview | View::Bots)
        )
    {
        apply(s, pending, tx);
        return;
    }
    // Re-opening the file already open only reveals a line — it changes
    // nothing the guard protects, so it never prompts and never reloads.
    // (`apply`'s OpenDoc arm issues a fresh read, so the reveal must be
    // applied here directly.) An ExternalOpen qualifies only when its
    // checkout is the current one: a foreign checkout must still switch.
    let same_file = match &pending {
        PendingNav::OpenDoc { path, .. } => Some(path),
        PendingNav::ExternalOpen {
            project_id,
            checkout,
            path,
            ..
        } if s
            .editor
            .checkout_key
            .as_deref()
            .is_some_and(|key| key == checkout_key(project_id, checkout)) =>
        {
            Some(path)
        }
        _ => None,
    };
    if let Some(path) = same_file
        && let Some(doc) = s.editor.doc.as_mut()
        && doc.path == *path
    {
        let line = match &pending {
            PendingNav::OpenDoc { line, .. } | PendingNav::ExternalOpen { line, .. } => *line,
            _ => None,
        };
        if line.is_some() {
            doc.reveal_line = line;
        }
        s.editor.section = Section::Files;
        s.editor.visited.insert(Section::Files);
        if matches!(pending, PendingNav::ExternalOpen { .. }) {
            apply(s, PendingNav::SetView(View::Editor), tx);
        }
        return;
    }
    // Within the current checkout, opening and switching tabs never asks:
    // a dirty active document simply parks in its tab. Only a save in
    // flight still holds the request (no tab is parked while `saving`).
    // Closing a dirty tab is the one prompt left — for that tab alone.
    let in_checkout = match &pending {
        PendingNav::OpenDoc { .. }
        | PendingNav::SwitchTab { .. }
        | PendingNav::CloseTab { .. }
        | PendingNav::StepTab(..) => true,
        PendingNav::ExternalOpen {
            project_id,
            checkout,
            ..
        } => s
            .editor
            .checkout_key
            .as_deref()
            .is_some_and(|key| key == checkout_key(project_id, checkout)),
        _ => false,
    };
    if in_checkout {
        if let Some(doc) = s.editor.active_doc().filter(|d| d.saving) {
            s.editor.save_resume = Some(Guard {
                pending,
                doc_path: doc.path.clone(),
                queue: Vec::new(),
                quitting: false,
            });
            return;
        }
        match pending {
            PendingNav::OpenDoc { path, line } => {
                // Already a tab: activate it — no reread — and queue the
                // reveal. The reply path would only reload it.
                if s.editor.tabs.is_open(&path) {
                    s.editor.activate_tab(&path);
                    if let (Some(line), Some(doc)) = (line, s.editor.doc.as_mut()) {
                        doc.reveal_line = Some(line);
                    }
                    s.editor.section = Section::Files;
                    s.editor.visited.insert(Section::Files);
                    return;
                }
                apply(s, PendingNav::OpenDoc { path, line }, tx);
                return;
            }
            PendingNav::ExternalOpen {
                project_id,
                checkout,
                path,
                line,
            } => {
                // Same checkout (verified above): an open tab activates,
                // anything else opens like `apply`'s arm does.
                if s.editor.tabs.is_open(&path) {
                    s.editor.activate_tab(&path);
                    if let (Some(line), Some(doc)) = (line, s.editor.doc.as_mut()) {
                        doc.reveal_line = Some(line);
                    }
                    s.editor.section = Section::Files;
                    s.editor.visited.insert(Section::Files);
                    apply(s, PendingNav::SetView(View::Editor), tx);
                    return;
                }
                apply(
                    s,
                    PendingNav::ExternalOpen {
                        project_id,
                        checkout,
                        path,
                        line,
                    },
                    tx,
                );
                return;
            }
            PendingNav::CloseTab { path } if s.editor.path_is_dirty(&path) => {
                if s.editor.doc.as_ref().is_none_or(|d| d.path != path) {
                    s.editor.activate_tab(&path);
                }
                s.editor.guard = Some(Guard {
                    pending: PendingNav::CloseTab { path: path.clone() },
                    doc_path: path,
                    queue: Vec::new(),
                    quitting: false,
                });
                return;
            }
            _ => apply(s, pending, tx),
        }
        return;
    }
    // Leaving the checkout, project, section or view — or the window/app:
    // one guard covers every dirty tab.
    if s.editor.has_dirty_doc() {
        raise_dirty_guard(s, pending, false);
        return;
    }
    if let Some(doc) = s.editor.active_doc()
        && doc.saving
    {
        // A save is in flight: hold navigation until it resolves rather
        // than race the write (the reply resumes or cancels).
        s.editor.save_resume = Some(Guard {
            pending,
            doc_path: doc.path.clone(),
            queue: Vec::new(),
            quitting: false,
        });
        return;
    }
    apply(s, pending, tx);
}

/// Raise the single dirty-tab guard for `pending`: the first dirty tab in
/// tab order activates for the dialog (unless the active doc is mid-save —
/// a saving doc is never parked, so it fronts the list instead), `doc_path`
/// names it and `queue` holds the rest, in tab order.
fn raise_dirty_guard(s: &mut State, pending: PendingNav, quitting: bool) {
    let dirty = s.editor.dirty_paths();
    if dirty.is_empty() {
        return;
    }
    let first = dirty[0].clone();
    if !s
        .editor
        .doc
        .as_ref()
        .is_some_and(|d| d.path == first || d.saving)
    {
        s.editor.activate_tab(&first);
    }
    let doc_path = s
        .editor
        .doc
        .as_ref()
        .map(|d| d.path.clone())
        .unwrap_or(first);
    s.editor.guard = Some(Guard {
        pending,
        queue: dirty.into_iter().filter(|p| *p != doc_path).collect(),
        doc_path,
        quitting,
    });
}

/// Revert every dirty tab — the active document and each parked one.
/// `discard` restores the file's saved baseline as one undo group.
fn discard_dirty_tabs(s: &mut State) {
    let paths = s.editor.dirty_paths();
    discard_tabs(s, paths);
}

/// Revert the listed tabs only: closing one tab discards that tab, never the
/// other dirty tabs the dialog did not name.
fn discard_tabs(s: &mut State, paths: Vec<String>) {
    for path in paths {
        if s.editor.doc.as_ref().is_some_and(|d| d.path == path) {
            if let Some(doc) = s.editor.active_doc_mut() {
                doc.discard();
            }
        } else if let Some(doc) = s.editor.tabs.parked.get_mut(&path) {
            doc.discard();
        }
    }
}

/// Perform the navigation once guards have passed.
pub fn apply(s: &mut State, pending: PendingNav, tx: &mut Tx) {
    match pending {
        PendingNav::OpenDoc { path, line } => {
            // Guards already passed: issue the bounded read directly.
            // Routing back through `open_doc`→`navigate` would recurse.
            crate::editor::files::request_doc_load(s, &path, line);
        }
        PendingNav::ExternalOpen {
            project_id,
            checkout,
            path,
            line,
        } => {
            open_external(s, project_id, checkout, path, line);
            apply(s, PendingNav::SetView(View::Editor), tx);
        }
        PendingNav::SelectCheckout {
            project_id,
            checkout,
        } => {
            select_checkout(s, project_id, checkout);
        }
        PendingNav::OpenProjectRunCheckout {
            project_id,
            checkout,
        } => {
            let validated = s
                .editor
                .projects
                .iter()
                .find(|p| p.project.id == project_id)
                .and_then(|p| {
                    app_core::projects::project_checkout(&p.project.root, checkout.to_str()?).ok()
                })
                .is_some_and(|path| Path::new(&path) == checkout);
            if validated {
                select_checkout(s, project_id, checkout);
                s.view = View::Editor;
                set_section(s, Section::Changes);
            } else {
                s.notice =
                    Some("The project run worktree is no longer registered or available.".into());
            }
        }
        PendingNav::SelectProject { project_id } => {
            select_project(s, project_id);
        }
        PendingNav::SelectMappedProject { project_id } => {
            let Some(project) = s
                .editor
                .projects
                .iter()
                .find(|p| p.project.id == project_id)
                .map(|p| p.project.clone())
            else {
                s.notice = Some("The project is no longer registered".into());
                return;
            };
            if !s.workspaces.iter().any(|w| w.id == project.workspace_id) {
                s.notice = Some("The project's workspace is no longer available".into());
                return;
            }
            s.select_workspace(&project.workspace_id);
            select_checkout(s, project.id.clone(), PathBuf::from(project.root));
            // Rune applies reveals against the layout produced by this transition.
            tx.scroll_into_view_in(
                crate::sidebar::PROJECTS_SCROLL_KEY,
                format!("sidebar-project:{}", project.id),
            );
        }
        PendingNav::OpenWaitingSession { session_id } => {
            if !s
                .session_by_key(&session_id)
                .is_some_and(|v| s.is_waiting_session(v))
            {
                s.notice = Some("That session is no longer waiting".into());
                crate::yield_focus(s, tx);
                return;
            }
            apply(s, PendingNav::OpenSession { session_id }, tx);
        }
        PendingNav::OpenSession { session_id } => {
            let Some(session) = s.session_by_key(&session_id) else {
                s.notice = Some("That session is no longer available".into());
                crate::yield_focus(s, tx);
                return;
            };
            let workspace = s.session_owner_workspace(session).to_string();
            let checkout = s.session_workspace(session);
            apply(s, PendingNav::SetView(View::Terminal), tx);
            s.select_workspace(&workspace);
            if let Some((project, path)) = crate::data::checkout_context(&checkout) {
                select_checkout(s, project.to_owned(), PathBuf::from(path));
            } else if s.active_project_in_view().is_some() {
                // The project filter hides unassigned panes in this workspace.
                s.terminal_project = None;
                s.editor.project_id = None;
                s.editor.folder_project = false;
                clear_checkout(s);
            }
            crate::sidebar::activate_session(s, &session_id, &checkout, tx);
            crate::yield_focus(s, tx);
        }
        PendingNav::SetSection(section) => set_section(s, section),
        PendingNav::ShowChanges { layer, path } => {
            // Post-guard: point the patch pane at the entry, then activate
            // Changes — `set_section` issues a fresh `Req::Changes` so the
            // stage/unstage buttons reflect the latest data.
            crate::editor::changes::select_entry(&mut s.editor, &layer, &path);
            set_section(s, Section::Changes);
        }
        PendingNav::ShowFileHistory { path } => {
            // Post-guard: set the scope, then activate History so its
            // page-one read carries the path.
            crate::editor::history::set_file_scope(s, path);
            set_section(s, Section::History);
        }
        PendingNav::SwitchTab { path } => {
            // Post-guard (the draft parked when this was queued): make the
            // tab active and show it.
            s.editor.activate_tab(&path);
            s.editor.restore_active_scroll(tx);
            s.editor.section = Section::Files;
            s.editor.visited.insert(Section::Files);
        }
        PendingNav::CloseTab { path } => {
            // Clean closes land here (a dirty tab went through the guard
            // and was saved or discarded first).
            s.editor.close_tab(&path);
            s.editor.restore_active_scroll(tx);
        }
        PendingNav::StepTab(delta) => {
            if s.editor.step_tab(delta) {
                s.editor.restore_active_scroll(tx);
                s.editor.section = Section::Files;
                s.editor.visited.insert(Section::Files);
            }
        }
        PendingNav::SetView(view) => {
            if view == View::Settings && s.view != View::Settings {
                s.view_before_settings = s.view;
                // Read every account's login again, so the Accounts page
                // says who each one is signed in as without a button.
                s.request_usage();
            }
            if view != View::Settings {
                s.settings.account_menu = None;
            }
            s.view = view;
            // Go-to-definition belongs to the Editor view's Files surface:
            // leaving the view cancels the lookup so a late reply cannot
            // pull the user back into the editor.
            if view != View::Editor {
                s.editor.session.entered = false;
                s.editor.go_to = None;
                // An in-flight ACP generate belongs to the editor's commit
                // panel — leaving the view abandons it.
                crate::editor::acp::cancel(s);
            }
            if view == View::Editor {
                crate::editor::session::restore_on_enter(s);
            }
        }
        PendingNav::SelectPreview { path } => {
            if s.preview.tabs.iter().any(|tab| tab.absolute == path) {
                crate::file_preview::select(s, &path);
                apply(s, PendingNav::SetView(View::Preview), tx);
            }
        }
        PendingNav::EnterEditor {
            project_id,
            checkout,
        } => {
            if crate::editor::session::still_registered(s, &project_id, &checkout) {
                select_checkout(s, project_id, checkout);
            } else {
                s.notice = Some("Terminal checkout is no longer registered".into());
            }
            apply(s, PendingNav::SetView(View::Editor), tx);
        }
        PendingNav::CloseWindow => {
            // Post-guard: the close actually proceeds, so the editor's ACP
            // generate is abandoned with it.
            crate::editor::acp::cancel(s);
            tx.close_window();
        }
        PendingNav::Quit => {
            tx.quit();
        }
    }
}

/// Switch the visible section, marking it visited so its state persists.
pub fn set_section(s: &mut State, section: Section) {
    // Go-to-definition lookups belong to the Files code surface: leaving
    // it cancels the pending lookup so a late reply cannot navigate away
    // from wherever the user went.
    if section != Section::Files {
        s.editor.go_to = None;
        s.editor.files.actions_open = false;
        s.editor.files.drag = None;
    }
    // The Changes section hosts the ACP commit panel: leaving it abandons
    // any in-flight generate (uses the still-current identity).
    if s.editor.section == Section::Changes && section != Section::Changes {
        crate::editor::acp::cancel(s);
    }
    s.editor.section = section;
    s.editor.visited.insert(section);
    // Section reads are active-only: each section issues its own refresh on
    // activation and checkout change.
    crate::editor::workspace::refresh_active(s);
}

/// Select project+checkout after validation; clears per-checkout caches and
/// kicks the active section's reads. The caller must have validated through
/// `projects::git_checkout` semantics — the worker revalidates anyway.
pub fn select_checkout(s: &mut State, project_id: String, checkout: PathBuf) {
    s.terminal_project = None;
    let key = checkout_key(&project_id, &checkout);
    // The sidebar highlights the committed workspace identity — record it
    // here (post-guard) so a Cancel never moved it. `data::checkout_key`
    // uses the desktop's NUL separator; the editor key above keeps its own.
    let workspace = crate::data::checkout_key(&project_id, &checkout.display().to_string());
    s.active_workspace = Some(workspace.clone());
    if s.editor.checkout_key.as_deref() == Some(key.as_str()) {
        return;
    }
    crate::editor::session::remember_checkout(&mut s.editor);
    crate::editor::session::cancel_restore(&mut s.editor);
    // An in-flight ACP generate belongs to the OLD checkout identity —
    // cancel before the mutation so its completion can never fill a draft
    // that now belongs somewhere else.
    crate::editor::acp::cancel(s);
    let project_changed = s.editor.project_id.as_deref() != Some(project_id.as_str());
    s.editor.project_id = Some(project_id.clone());
    let is_folder = s
        .editor
        .sidebar_worktrees
        .get(&project_id)
        .and_then(|entry| entry.list.as_ref())
        .is_some_and(|list| !list.repo);
    s.editor.folder_project = is_folder;
    if is_folder {
        s.editor.section = Section::Files;
        s.editor.visited.insert(Section::Files);
    } else {
        s.editor.section = Section::Changes;
        s.editor.visited.insert(Section::Changes);
    }
    if project_changed {
        // The checkout picker's worktree list belongs to the project:
        // reload it (and the sidebar's per-project entry) for the new
        // identity before the checkout-scoped reads kick below.
        s.editor.worktrees_error = None;
        s.editor.worktrees = app_core::worktrees::WorktreeList {
            repo: false,
            worktrees: Vec::new(),
        };
        if s.editor.request_worktrees(&project_id) {
            s.editor.worktrees_loading = true;
        } else {
            s.editor.worktrees_loading = false;
            s.editor.worktrees_error =
                Some("the editor queue is full; worktrees were not requested".into());
        }
    }
    s.editor.checkout = Some(checkout);
    s.editor.checkout_key = Some(key.clone());
    crate::editor::history::reset_for_checkout(&mut s.editor.history);
    crate::editor::session::restore_checkout(&mut s.editor);
    s.editor.pending_checkout = None;
    // Per-checkout state resets; the open doc and every parked tab belong
    // to the old checkout and are dropped (drafts were guarded first).
    s.editor.doc = None;
    s.editor.tabs.clear();
    s.editor.doc_load = None;
    s.editor.doc_reload = None;
    s.editor.save_resume = None;
    s.editor.files.model_checkout = None;
    s.editor.files.paths.clear();
    s.editor.files.reveal = None;
    s.editor.files.scroll_to = None;
    s.editor.files.drag = None;
    s.editor.files.inline = None;
    s.editor.files.drop_target = None;
    s.editor.files.menu = None;
    s.editor.files.actions_open = false;
    s.editor.files.delete_prompt = None;
    s.editor.changes.reset();
    s.editor.branch = Default::default();
    reset_history(s);
    s.editor.stashes.stashes.clear();
    s.editor.stashes.selected = None;
    s.editor.stashes.detail = None;
    s.editor.stashes.checkout = None;
    s.editor.stashes.file_menu = None;
    s.editor.go_to = None;
    s.editor.commit.message = rune::edit::TextEdit::new("");
    s.editor.commit.gen_snapshot = None;
    s.editor.commit.gen_checkout = None;
    s.editor.commit.generating = false;
    // In-flight commit/push replies are checkout-scoped and drop on the
    // staleness check — without this reset their flags would stay set in
    // the new checkout and deadlock Commit/Push for the session.
    s.editor.commit.committing = false;
    s.editor.commit.pushing = false;
    s.editor.commit.error = None;
    s.editor.notice = None;
    crate::editor::search::reset(s);
    refresh_checkout_data(s);
    crate::editor::session::advance_restore(&mut s.editor);
    s.sync_selection();
    // The chosen checkout stays highlighted even when its project has no tab.
    s.active_workspace = Some(workspace);
}

/// Commit a project switch after the guard passed: update the identity,
/// fetch the new project's worktrees, and drop the checkout when it belongs
/// to the old project (its `checkout_key` prefix check is exact — keys are
/// `project_id\u{1f}canonical-path`).
pub fn select_project(s: &mut State, project_id: String) {
    s.terminal_project = None;
    if s.editor.project_id.as_deref() == Some(project_id.as_str()) {
        return;
    }
    // The project identity is about to change: cancel any in-flight ACP
    // generate under the OLD project+checkout before mutating either.
    crate::editor::acp::cancel(s);
    s.editor.project_id = Some(project_id.clone());
    s.editor.worktrees_error = None;
    s.editor.worktrees = app_core::worktrees::WorktreeList {
        repo: false,
        worktrees: Vec::new(),
    };
    // Same read the sidebar issues: the reply feeds both the picker and
    // the per-project sidebar entry (deduped while one is in flight).
    if s.editor.request_worktrees(&project_id) {
        s.editor.worktrees_loading = true;
    } else {
        s.editor.worktrees_loading = false;
        s.editor.worktrees_error =
            Some("the editor queue is full; worktrees were not requested".into());
    }
    let keep = s
        .editor
        .checkout_key
        .as_deref()
        .is_some_and(|key| key.starts_with(&format!("{project_id}\u{1f}")));
    if !keep {
        clear_checkout(s);
    }
    s.sync_selection();
}

/// History's per-checkout state. The branch filter and the branch list name
/// refs of one repository, so they go with the commits: the next checkout
/// must not be asked for a ref it does not have.
fn reset_history(s: &mut State) {
    let history = &mut s.editor.history;
    history.commits.clear();
    history.graph = None;
    history.next_skip = None;
    history.selected = None;
    history.detail = None;
    history.checkout = None;
    history.file_menu = None;
    history.collapsed_dirs.clear();
    history.body_expanded = None;
    history.branch = None;
    history.branches.clear();
    history.branch_picker = Default::default();
}

/// Drop the checkout selection and every per-checkout cache (the shared tail
/// of `ClearCheckout` and a foreign-checkout project switch).
fn clear_checkout(s: &mut State) {
    crate::editor::session::remember_checkout(&mut s.editor);
    s.editor.session.restore = None;
    // No checkout committed → nothing may stay highlighted as the active
    // workspace; the next SelectCheckout records the real key again.
    s.active_workspace = None;
    s.editor.checkout = None;
    s.editor.checkout_key = None;
    s.editor.pending_checkout = None;
    s.editor.doc = None;
    s.editor.tabs.clear();
    s.editor.doc_load = None;
    s.editor.doc_reload = None;
    s.editor.save_resume = None;
    s.editor.files.model_checkout = None;
    s.editor.files.paths.clear();
    s.editor.files.reveal = None;
    s.editor.files.scroll_to = None;
    s.editor.files.drag = None;
    s.editor.files.inline = None;
    s.editor.files.drop_target = None;
    s.editor.files.menu = None;
    s.editor.files.actions_open = false;
    s.editor.files.delete_prompt = None;
    s.editor.changes.reset();
    s.editor.branch = Default::default();
    reset_history(s);
    s.editor.stashes.stashes.clear();
    s.editor.stashes.selected = None;
    s.editor.stashes.detail = None;
    s.editor.stashes.checkout = None;
    s.editor.stashes.file_menu = None;
    s.editor.go_to = None;
    s.editor.commit.message = rune::edit::TextEdit::new("");
    s.editor.commit.gen_snapshot = None;
    s.editor.commit.gen_checkout = None;
    s.editor.commit.generating = false;
    s.editor.commit.committing = false;
    s.editor.commit.pushing = false;
    s.editor.commit.error = None;
    s.editor.notice = None;
    crate::editor::search::reset(s);
    s.editor.section = Section::Changes;
}

/// Enqueue the reads the active section needs for the current checkout.
pub fn refresh_checkout_data(s: &mut State) {
    crate::editor::workspace::refresh_active(s);
}

/// Save/Discard/Cancel resolution for the visible guard.
pub fn resolve_guard(s: &mut State, action: GuardAction, tx: &mut Tx) {
    let Some(guard) = s.editor.guard.take() else {
        return;
    };
    if action != GuardAction::Cancel
        && let PendingNav::EnterEditor {
            project_id,
            checkout,
        } = &guard.pending
        && !crate::editor::session::still_registered(s, project_id, checkout)
    {
        s.notice = Some("Terminal checkout is no longer registered".into());
        return;
    }
    match action {
        GuardAction::Cancel => {
            // Nothing changes; draft and pending navigation are dropped.
            // A quit veto is consumed either way: staying is the answer.
            cancel_deferred_quit(s);
        }
        GuardAction::Discard => {
            // Closing one tab reverts only that tab (the dialog names just
            // it); any other navigation is Discard All: every dirty tab
            // reverts, then the navigation proceeds.
            if matches!(guard.pending, PendingNav::CloseTab { .. }) {
                discard_tabs(s, vec![guard.doc_path.clone()]);
            } else {
                discard_dirty_tabs(s);
            }
            apply(s, guard.pending, tx);
        }
        GuardAction::Save => {
            // Save All: the active doc saves first; the other dirty paths
            // queue behind it — `finish_save` activates and saves each in
            // turn, then resumes `guard.pending`. Closing one tab saves
            // only that tab.
            let mut guard = guard;
            guard.queue = if matches!(guard.pending, PendingNav::CloseTab { .. }) {
                Vec::new()
            } else {
                s.editor
                    .dirty_paths()
                    .into_iter()
                    .filter(|p| *p != guard.doc_path)
                    .collect()
            };
            // Enqueue the save; the reply resumes `guard.pending` on success
            // or re-raises the error and drops it on failure.
            s.editor.save_resume = Some(guard);
            crate::editor::files::save_active_doc(s);
        }
    }
}

/// Staying is the answer to a deferred quit: hand Rune's quit consent back to
/// idle so a pending logout or update handoff does not wait on it.
fn cancel_deferred_quit(s: &mut State) {
    if std::mem::take(&mut s.editor.quit_vetoed)
        && let Some(app) = &s.editor.app
    {
        app.cancel_quit();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardAction {
    Save,
    Discard,
    Cancel,
}

/// Cancel without a `Tx` — the modal dialog's Escape/outside-press dismissal
/// (`El::modal`'s `Fn(&mut S)`) has no transaction to hand out. Identical to
/// `resolve_guard(Cancel)`: the guard and its pending navigation are dropped,
/// the draft stays, and a quit veto is consumed.
pub fn cancel_guard(s: &mut State) {
    if s.editor.guard.take().is_some() {
        cancel_deferred_quit(s);
    }
}

/// `App::on_close` / `AppHandle::close` path: a dirty draft cancels the close.
/// Rune's close is not a veto, so the window hides and `poll` reopens it once
/// the guard resolves (or immediately when the draft turned out clean).
pub fn on_window_close(s: &mut State, tx: &mut Tx) {
    crate::project_map::close(s);
    let dirty = s.editor.has_dirty_doc();
    if !dirty {
        // Clean: also flush an in-flight save's resume? Nothing pending — let
        // the close proceed; workers finish their writes.
        return;
    }
    raise_dirty_guard(s, PendingNav::CloseWindow, false);
    s.editor.reopen_after_close = true;
    let _ = tx;
}

/// `poll` hook: after a cancelled close hid the window, reopen it so the
/// guard is visible. Runs every poll while the flag is set; clears once the
/// window is requested again.
pub fn reopen_if_cancelled(s: &mut State) {
    if !s.editor.reopen_after_close {
        return;
    }
    if s.editor.guard.is_some() {
        if let Some(app) = &s.editor.app {
            app.open();
        }
        s.editor.reopen_after_close = false;
    } else {
        // Guard resolved while hidden (e.g. Discard applied CloseWindow, or
        // Cancel left the draft dirty — the window should come back either
        // way so the user sees the state they cancelled into).
        s.editor.reopen_after_close = false;
        if let Some(app) = &s.editor.app {
            app.open();
        }
    }
}

/// Rune's `on_quit_request` deferred a quit for dirty drafts: surface the
/// guard as a Quit prompt.
pub fn on_quit_vetoed(s: &mut State) {
    crate::project_map::close(s);
    if !s.editor.has_dirty_doc() {
        // Stale flag: nothing to protect — let the quit continue.
        if let Some(app) = s.editor.app.clone() {
            app.quit();
        }
        return;
    }
    raise_dirty_guard(s, PendingNav::Quit, true);
    s.editor.quit_vetoed = true;
    // The window never closed, but make sure it's frontmost for the dialog.
    if let Some(app) = &s.editor.app {
        app.open();
    }
}

/// Discard chosen for a quit: every dirty tab's draft dies with the
/// process, so clearing the dirty flag and re-issuing quit is the honest
/// equivalent.
pub fn quit_discard(s: &mut State) {
    s.editor.guard = None;
    discard_dirty_tabs(s);
    s.editor.quit_vetoed = false;
    if let Some(app) = &s.editor.app {
        app.quit();
    }
}

/// Save chosen for a quit: the save reply sees `PendingNav::Quit` and calls
/// `handle.quit()` once the queue of dirty tabs drained.
pub fn quit_after_save(s: &mut State) {
    match s.editor.guard.take() {
        Some(mut guard) => {
            // The dialog's own guard carries the dirty list: save the
            // active doc, then walk `queue` like any Save All.
            guard.pending = PendingNav::Quit;
            guard.quitting = true;
            guard.queue = s
                .editor
                .dirty_paths()
                .into_iter()
                .filter(|p| *p != guard.doc_path)
                .collect();
            s.editor.save_resume = Some(guard);
            crate::editor::files::save_active_doc(s);
        }
        None if s.editor.doc.is_some() => {
            if let Some(doc) = s.editor.active_doc() {
                s.editor.save_resume = Some(Guard {
                    pending: PendingNav::Quit,
                    doc_path: doc.path.clone(),
                    queue: Vec::new(),
                    quitting: true,
                });
            }
            crate::editor::files::save_active_doc(s);
        }
        None => {
            if let Some(app) = &s.editor.app {
                app.quit();
            }
        }
    }
}

/// External open-file/line request (main's `editorOpenRequest` port): the
/// request goes to the backend worker, which validates project + checkout
/// through `projects::git_checkout` — no storage reads on the UI thread —
/// and applies the result once via `apply_external_open`.
///
/// No in-app caller yet: the OS-level producer (launch arg / open-URL
/// event) lands with the live-terminal milestone. The consumer — path
/// validation, once-only application, wrong-checkout rejection — is real
/// and tested now, so the seam stays `pub` for that producer.
pub fn external_open(
    s: &mut State,
    project_id: &str,
    checkout_path: &str,
    path: &str,
    line: Option<u64>,
    _tx: &mut Tx,
) {
    if path.is_empty()
        || path.starts_with('/')
        || path.split('/').any(|seg| seg == "..")
        || path == "."
    {
        return; // malformed paths are rejected, not guessed at
    }
    if !s
        .editor
        .backend
        .send(backend::Job::project(backend::Req::ExternalOpen {
            project_id: project_id.to_string(),
            checkout_path: checkout_path.to_string(),
            path: path.to_string(),
            line,
        }))
    {
        s.notice = Some("The editor queue is full; file not opened".into());
    }
}

/// `PendingNav::ExternalOpen` application — post-guard, so the draft is
/// safe. Switch checkout when the worker-validated key differs from the
/// current one, then open the file in the (possibly new) checkout.
fn open_external(
    s: &mut State,
    project_id: String,
    checkout: PathBuf,
    path: String,
    line: Option<u64>,
) {
    let key = checkout_key(&project_id, &checkout);
    if s.editor.checkout_key.as_deref() != Some(key.as_str()) {
        select_checkout(s, project_id, checkout);
    }
    // Same-file reveal without a reload — the guard already passed, so this
    // mirrors `navigate`'s OpenDoc shortcut rather than recursing through it.
    if let Some(doc) = s.editor.doc.as_mut()
        && doc.path == path
    {
        if line.is_some() {
            doc.reveal_line = line;
        }
        s.editor.section = Section::Files;
        s.editor.visited.insert(Section::Files);
        return;
    }
    crate::editor::files::request_doc_load(s, &path, line);
}

/// Issue the "reload from disk" read for the open doc — the guard dialog's
/// escape hatch after a failed save. The request carries the doc's current
/// `CodeState` revision: any edit during the flight bumps it and the reply
/// drops, so a reload can never clobber newer typing. The UI owner wires
/// this to the dialog button; the worker/apply halves live in `backend`.
#[allow(dead_code)] // caller lands with the guard dialog's Reload button
pub fn request_doc_reload(s: &mut State) {
    let Some(doc) = s.editor.doc.as_ref() else {
        return;
    };
    let Some(checkout) = s.editor.checkout.clone() else {
        return;
    };
    let Some(key) = s.editor.checkout_key.clone() else {
        return;
    };
    let path = doc.path.clone();
    let revision = doc.code.revision;
    s.editor.doc_seq += 1;
    let token = s.editor.doc_seq;
    if s.editor.enqueue_read(
        checkout,
        key,
        Req::ReloadFile {
            path,
            token,
            revision,
        },
    ) {
        s.editor.doc_reload = Some(token);
    } else {
        s.editor.notice = Some(Notice {
            text: "the editor queue is full; reload was not sent".into(),
            stale: true,
        });
    }
}

/// Write requests always serialize on the single write lane; `after` carries
/// the navigation a successful save should resume. A refused enqueue clears
/// `saving` immediately so the doc never sticks on "save in flight".
pub fn enqueue_save(s: &mut State) {
    enqueue_save_ed(&mut s.editor);
}

/// `enqueue_save` on the editor state — the Save All continuation in
/// `backend/apply.rs` has no `State` to pass.
pub(crate) fn enqueue_save_ed(ed: &mut EditorState) {
    let Some(doc) = ed.doc.as_ref() else {
        return;
    };
    let Some(checkout) = ed.checkout.clone() else {
        return;
    };
    let Some(key) = ed.checkout_key.clone() else {
        return;
    };
    let Some(pid) = ed.project_id.clone() else {
        return;
    };
    let path = doc.path.clone();
    let expected = doc.original.clone();
    // The payload is the newline-normalized save text — the exact bytes
    // that hit disk — and it gets the same caps the raw buffer did:
    // normalization can grow it past the limit.
    let new_text = doc.text_for_save();
    if new_text.len() > crate::editor::draft::TEXT_CAP {
        if let Some(doc) = ed.doc.as_mut() {
            doc.save_error = Some("the file exceeds the 1 MiB save limit".into());
        }
        ed.save_resume = None;
        return;
    }
    if new_text.contains('\0') {
        if let Some(doc) = ed.doc.as_mut() {
            doc.save_error = Some("the file contains a NUL byte".into());
        }
        ed.save_resume = None;
        return;
    }
    let ok = backend::enqueue(
        &mut ed.backend,
        backend::Job::write(
            &pid,
            checkout,
            key,
            backend::Req::SaveFile {
                path,
                expected,
                text: new_text,
            },
        ),
    );
    if let Some(doc) = ed.doc.as_mut() {
        doc.saving = ok;
        doc.save_error = if ok {
            None
        } else {
            Some("the editor queue is full; save not sent".into())
        };
        if ok {
            // Freeze edits while the write is in flight: the buffer must
            // stay identical to the text being saved. `read_only` only
            // changes input handling — the TextEdit model and its undo
            // history are untouched, and `finish_save` restores the flag
            // on every outcome (success, failure, stale doc).
            doc.code.read_only = true;
        }
    }
    if !ok {
        // The navigation this save was resuming must not hang waiting for a
        // reply that will never come.
        ed.save_resume = None;
    }
}

/// The "File changed on disk" row's Overwrite: the same guarded save as
/// `enqueue_save`, except the worker re-reads the disk file and uses it as
/// the expected text — the buffer wins over the drift while the atomic
/// replace keeps its checks. Same validation, busy flag, queue-full
/// unwind and `save_resume` handling.
pub fn enqueue_overwrite(s: &mut State) {
    if let Some(err) = s.editor.doc.as_ref().and_then(|d| d.validate_save()) {
        if let Some(doc) = s.editor.doc.as_mut() {
            doc.save_error = Some(err);
        }
        s.editor.save_resume = None;
        return;
    }
    let Some(doc) = s.editor.doc.as_ref() else {
        return;
    };
    let Some(checkout) = s.editor.checkout.clone() else {
        return;
    };
    let Some(key) = s.editor.checkout_key.clone() else {
        return;
    };
    let Some(pid) = s.editor.project_id.clone() else {
        return;
    };
    let path = doc.path.clone();
    // The buffer text is what wins — the same normalized payload a save
    // sends; the worker supplies the expected side from disk.
    let new_text = doc.text_for_save();
    let ok = backend::enqueue(
        &mut s.editor.backend,
        backend::Job::write(
            &pid,
            checkout,
            key,
            backend::Req::OverwriteFile {
                path,
                text: new_text,
            },
        ),
    );
    if let Some(doc) = s.editor.doc.as_mut() {
        doc.saving = ok;
        doc.save_error = if ok {
            None
        } else {
            Some("the editor queue is full; save not sent".into())
        };
        if ok {
            // Freeze edits while the write is in flight, exactly like a
            // save; `finish_save` restores the flag on every outcome.
            doc.code.read_only = true;
        }
    }
    if !ok {
        s.editor.save_resume = None;
    }
}

// ---------------------------------------------------------------------------
// Go-to-definition: the code owner's pure resolver (`go_to_definition.rs`)
// plus the two backend reads it needs — nearest tsconfig/jsconfig `paths`
// aliases for imports, and a dedicated content search for identifiers.
// ---------------------------------------------------------------------------

/// `Code::on_go_to` entry point (modifier-held glyph link clicked, or F12).
/// A live language server with definition support answers first; its
/// reply resolves through the guarded pending-nav path or queues the
/// heuristic fallback itself. Without one, the heuristic pipeline runs
/// immediately.
pub fn start_go_to(s: &mut State, req: GoToRequest, tx: &mut Tx) {
    if s.editor.lsp_try_definition(&req, tx) {
        return;
    }
    start_go_to_heuristic(s, req, tx);
}

/// The pre-LSP pipeline: tsconfig/jsconfig `paths` aliases for imports,
/// then a bounded content search for identifiers.
pub fn start_go_to_heuristic(s: &mut State, req: GoToRequest, tx: &mut Tx) {
    let Some(from_path) = s.editor.active_doc().map(|d| d.path.clone()) else {
        return;
    };
    match &req.target {
        gtd::GoToTarget::Import(specifier) => {
            let files: HashSet<String> = s.editor.files.paths.iter().cloned().collect();
            // Relative specifiers (`./x`, `../x`) resolve without any config.
            if let Some(hit) = gtd::resolve_import(&files, &from_path, specifier, &[]) {
                navigate(
                    s,
                    PendingNav::OpenDoc {
                        path: hit,
                        line: None,
                    },
                    tx,
                );
                return;
            }
            // Bare/aliased specifier: ONE config lookup reads the ordered
            // tsconfig/jsconfig candidates (nearest first, no depth cap —
            // same list the desktop walks) for `paths` aliases, then retry.
            let candidates = gtd::config_candidates(&from_path);
            if candidates.is_empty() {
                s.editor.notice = Some(Notice {
                    text: format!("no definition found for '{specifier}'"),
                    stale: false,
                });
                return;
            }
            let specifier = specifier.clone();
            s.editor.go_to = Some(GoToPending {
                from_path,
                stage: GoToStage::AwaitConfigs { specifier },
            });
            enqueue_config_lookup(&mut s.editor, candidates);
        }
        gtd::GoToTarget::Name(name) => {
            let name = name.clone();
            s.editor.go_to = Some(GoToPending {
                from_path,
                stage: GoToStage::SearchName { name: name.clone() },
            });
            let Some((checkout, key)) =
                s.editor.checkout.clone().zip(s.editor.checkout_key.clone())
            else {
                s.editor.go_to = None;
                return;
            };
            if !s
                .editor
                .enqueue_read(checkout, key, Req::GoToSearch { query: name })
            {
                s.editor.go_to = None;
                s.editor.notice = Some(Notice {
                    text: "the editor queue is full; go-to-definition was not sent".into(),
                    stale: true,
                });
            }
        }
    }
}

/// Issue the single config lookup for an in-flight import resolution: one
/// `ConfigFiles` read carries every ordered candidate, so it gets exactly
/// one generation — a second lookup supersedes it and drops its reply.
fn enqueue_config_lookup(s: &mut EditorState, candidates: Vec<String>) {
    let Some(checkout) = s.checkout.clone() else {
        s.go_to = None;
        return;
    };
    let Some(key) = s.checkout_key.clone() else {
        s.go_to = None;
        return;
    };
    if !s.enqueue_read(checkout, key, Req::ConfigFiles { paths: candidates }) {
        s.go_to = None;
        s.notice = Some(Notice {
            text: "the editor queue is full; go-to-definition was not sent".into(),
            stale: true,
        });
    }
}

/// The config-lookup reply: aliases already parsed worker-side from the
/// nearest config that defines any. The source doc must still be the one
/// the request came from — a switched doc makes the answer stale (the
/// desktop's `scope` check).
pub fn go_to_config_reply(s: &mut EditorState, aliases: Vec<gtd::PathAlias>) {
    let Some(pending) = s.go_to.take() else {
        return;
    };
    if !matches!(pending.stage, GoToStage::AwaitConfigs { .. }) {
        s.go_to = Some(pending);
        return;
    }
    // The source doc moved on (closed or switched) — the aliases answer a
    // request that no longer has a live origin, so drop it entirely.
    if s.doc.as_ref().map(|d| d.path.as_str()) != Some(pending.from_path.as_str()) {
        return;
    }
    // Direct `section` assignments bypass `set_section`'s cancel: the
    // lookup belongs to the Files surface, so a reply arriving after the
    // user left must be consumed without navigating.
    if s.section != Section::Files {
        return;
    }
    finish_import_resolution(s, pending, aliases);
}

/// Retry `resolve_import` with the harvested aliases and either queue the
/// doc open or report the miss.
fn finish_import_resolution(
    s: &mut EditorState,
    pending: GoToPending,
    aliases: Vec<gtd::PathAlias>,
) {
    let GoToStage::AwaitConfigs { specifier } = pending.stage else {
        return;
    };
    let files: HashSet<String> = s.files.paths.iter().cloned().collect();
    if let Some(hit) = gtd::resolve_import(&files, &pending.from_path, &specifier, &aliases) {
        s.pending_apply = Some(PendingNav::OpenDoc {
            path: hit,
            line: None,
        });
    } else {
        s.notice = Some(Notice {
            text: format!("no definition found for '{specifier}'"),
            stale: false,
        });
    }
}

/// The `GoToSearch` reply: pick the unique declaration and queue the doc
/// open through the draft guard; no unique hit falls back to showing the
/// search pane with the same results (desktop behaviour).
pub fn go_to_search_reply(
    s: &mut EditorState,
    query: String,
    result: app_core::git_view::GitViewSearch,
) {
    let Some(pending) = s.go_to.take() else {
        return;
    };
    let GoToStage::SearchName { name } = pending.stage.clone() else {
        s.go_to = Some(pending);
        return;
    };
    if name != query {
        s.go_to = Some(pending);
        return;
    }
    // Same section gate as `go_to_config_reply`: the search pane and doc
    // open it can produce are Files-surface navigation.
    if s.section != Section::Files {
        return;
    }
    let matches: Vec<gtd::SearchMatch> = result
        .matches
        .iter()
        .map(|m| gtd::SearchMatch {
            path: m.path.clone(),
            line: m.line as u32,
            text: m.text.clone(),
        })
        .collect();
    if let Some(def) = gtd::pick_definition(&matches, &name, &pending.from_path) {
        s.pending_apply = Some(PendingNav::OpenDoc {
            path: def.path,
            line: Some(def.line as u64),
        });
        return;
    }
    // Ambiguous or absent: surface the same result set in the search pane.
    crate::editor::search::force_content(&mut s.files.search);
    s.files.search.open = true;
    s.files.search.query = name;
    s.files.search.results = Some(result);
    s.files.search.searching = false;
    s.files.search.error = None;
    s.files.search.checkout = s.checkout_key.clone();
    s.section = Section::Files;
    s.visited.insert(Section::Files);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::draft::OpenDoc;
    use crate::editor::state::checkout_key;
    use app_core::git_view::GitViewFile;
    use std::path::PathBuf;

    fn state() -> State {
        State::new(crate::test_handle())
    }

    /// Registered project + checkout, as `select_checkout` leaves them.
    fn checkout_state() -> State {
        let mut s = state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/tmp/co"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/tmp/co")));
        s
    }

    fn file(text: &str) -> GitViewFile {
        GitViewFile {
            path: "a.txt".into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        }
    }

    /// Install `a.txt` with `edited` diverging from `orig` → dirty draft.
    fn dirty_doc(s: &mut State) {
        let mut doc = OpenDoc::new("a.txt", &file("orig"));
        doc.code.edit.text = "edited".into();
        s.editor.doc = Some(doc);
    }

    #[test]
    fn project_switch_cancel_preserves_identity_and_draft() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectProject {
                project_id: "p2".into(),
            },
            &mut tx,
        );
        // The guard is up and NOTHING committed: project, checkout and the
        // dirty draft all still belong to p1.
        assert!(s.editor.guard.is_some());
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert!(s.editor.checkout_key.is_some());
        assert!(s.editor.doc.as_ref().unwrap().dirty());
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert!(s.editor.guard.is_none());
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert!(s.editor.checkout_key.is_some());
        assert!(s.editor.doc.as_ref().unwrap().dirty());
    }

    #[test]
    fn project_switch_discard_commits_and_clears_foreign_checkout() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectProject {
                project_id: "p2".into(),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
        // The p1 checkout key cannot belong to p2 → selection cleared.
        assert!(s.editor.checkout.is_none());
        assert!(s.editor.checkout_key.is_none());
        assert!(s.editor.doc.is_none());
    }

    #[test]
    fn project_switch_failed_save_keeps_everything() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        // A NUL byte makes validate_save fail deterministically — no worker
        // round-trip needed to prove the failed-save path.
        s.editor.doc.as_mut().unwrap().code.edit.text = "a\0b".into();
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectProject {
                project_id: "p2".into(),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        // Save rejected → draft retained, navigation cancelled, identity kept.
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert!(s.editor.checkout_key.is_some());
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(doc.dirty());
        assert!(doc.save_error.is_some());
        assert!(s.editor.save_resume.is_none());
        assert!(s.editor.guard.is_none());
    }

    #[test]
    fn same_file_open_reveals_without_guard_or_reload() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        s.editor.doc.as_mut().unwrap().reveal_line = None;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::OpenDoc {
                path: "a.txt".into(),
                line: Some(3),
            },
            &mut tx,
        );
        // Same file + dirty draft: no guard, no reload token, just a reveal.
        assert!(s.editor.guard.is_none());
        assert_eq!(s.editor.doc.as_ref().unwrap().reveal_line, Some(3));
        assert!(s.editor.doc_load.is_none());
        assert!(s.editor.doc.as_ref().unwrap().dirty());
        assert_eq!(s.editor.section, Section::Files);
    }

    #[test]
    fn other_file_open_never_interrupts_a_dirty_draft() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::OpenDoc {
                path: "b.txt".into(),
                line: None,
            },
            &mut tx,
        );
        // Opening another file in the same checkout no longer asks: the
        // load is issued and the dirty doc stays put until it parks.
        assert!(s.editor.guard.is_none(), "in-checkout opens never prompt");
        assert!(s.editor.doc_load.is_some(), "the file load was armed");
        assert!(s.editor.doc.as_ref().unwrap().dirty());
    }

    #[test]
    fn clean_doc_section_switch_applies_immediately() {
        let mut s = checkout_state();
        // Non-dirty doc: navigation proceeds without a guard.
        s.editor.doc = Some(OpenDoc::new("a.txt", &file("orig")));
        let mut tx = Tx::default();
        navigate(&mut s, PendingNav::SetSection(Section::History), &mut tx);
        assert!(s.editor.guard.is_none());
        assert_eq!(s.editor.section, Section::History);
    }

    #[test]
    fn external_open_rejects_traversal_and_absolute_paths() {
        let mut s = checkout_state();
        let mut tx = Tx::default();
        for bad in ["../etc/passwd", "a/../../b", "/abs/path", ".", ""] {
            external_open(&mut s, "p1", "/tmp/co", bad, None, &mut tx);
        }
        // Rejected requests queue nothing and touch no state.
        assert!(s.editor.pending_apply.is_none());
        assert!(s.editor.guard.is_none());
        assert!(s.editor.doc.is_none());
    }

    #[test]
    fn quit_veto_then_discard_allows_quit() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        on_quit_vetoed(&mut s);
        let guard = s.editor.guard.as_ref().unwrap();
        assert!(guard.quitting);
        assert!(matches!(guard.pending, PendingNav::Quit));
        assert!(s.editor.quit_vetoed);
        quit_discard(&mut s);
        assert!(!s.editor.quit_vetoed);
        assert!(!s.editor.doc.as_ref().unwrap().dirty());
    }

    #[test]
    fn window_close_guard_reopens_after_cancel() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        on_window_close(&mut s, &mut tx);
        assert!(s.editor.reopen_after_close);
        assert!(matches!(
            s.editor.guard.as_ref().unwrap().pending,
            PendingNav::CloseWindow
        ));
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        // poll's reopen path clears the flag and re-shows the window.
        reopen_if_cancelled(&mut s);
        assert!(!s.editor.reopen_after_close);
    }

    #[test]
    fn go_to_import_issues_one_config_lookup() {
        let mut s = checkout_state();
        s.editor.doc = Some(OpenDoc::new("src/a.ts", &file("x")));
        s.editor.files.paths = vec![
            "src/a.ts".into(),
            "src/app/util.ts".into(),
            "tsconfig.json".into(),
        ];
        let req = GoToRequest {
            target: gtd::GoToTarget::Import("@app/util".into()),
            from: 0,
            to: 5,
        };
        start_go_to(&mut s, req, &mut Tx::default());
        assert!(
            matches!(
                s.editor.go_to.as_ref().map(|p| &p.stage),
                Some(GoToStage::AwaitConfigs { .. })
            ),
            "bare import parks an alias lookup"
        );
        // ONE worker request carries the whole ordered candidate list —
        // the old per-file fan-out bumped the shared generation once per
        // candidate, so every reply but the last was dropped and the
        // pending count could never drain.
        assert_eq!(
            s.editor.req_gens.get("configfiles").copied(),
            Some(1),
            "exactly one config lookup generation"
        );
    }

    fn import_state() -> State {
        let mut s = checkout_state();
        // Go-to lookups only originate on the Files code surface.
        s.editor.section = Section::Files;
        s.editor.doc = Some(OpenDoc::new("src/a.ts", &file("x")));
        s.editor.files.paths = vec![
            "src/a.ts".into(),
            "src/app/util.ts".into(),
            "src/app/other.ts".into(),
        ];
        s
    }

    fn import_req(specifier: &str) -> GoToRequest {
        GoToRequest {
            target: gtd::GoToTarget::Import(specifier.into()),
            from: 0,
            to: 5,
        }
    }

    fn alias(pattern: &str, target: &str) -> gtd::PathAlias {
        gtd::PathAlias {
            pattern: pattern.into(),
            targets: vec![target.into()],
        }
    }

    fn config_reply(
        generation: u64,
        key: Option<String>,
        aliases: Vec<gtd::PathAlias>,
    ) -> backend::Reply {
        backend::Reply {
            req: Req::ConfigFiles {
                paths: vec!["tsconfig.json".into()],
            },
            generation,
            checkout_key: key,
            result: Ok(backend::ReplyData::ConfigAliases(aliases)),
        }
    }

    #[test]
    fn go_to_import_reply_resolves_via_aliases() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        go_to_config_reply(&mut s.editor, vec![alias("@app/*", "src/app/*")]);
        assert!(s.editor.go_to.is_none(), "lookup consumed");
        assert!(
            matches!(
                s.editor.pending_apply,
                Some(PendingNav::OpenDoc { ref path, .. }) if path == "src/app/util.ts"
            ),
            "alias resolved: {:?}",
            s.editor.pending_apply
        );
    }

    #[test]
    fn go_to_second_lookup_supersedes_first_reply() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        // A second import lookup bumps the configfiles generation to 2.
        start_go_to(&mut s, import_req("@app/other"), &mut Tx::default());
        assert_eq!(s.editor.req_gens.get("configfiles").copied(), Some(2));
        let key = s.editor.checkout_key.clone();
        // The first lookup's gen-1 reply drops: nothing opens, the newer
        // pending survives for its own reply.
        s.editor.apply_reply(config_reply(
            1,
            key.clone(),
            vec![alias("@app/*", "src/app/*")],
        ));
        assert!(s.editor.pending_apply.is_none(), "stale reply dropped");
        assert!(s.editor.go_to.is_some(), "newer lookup still pending");
        // The current generation resolves the SECOND specifier.
        s.editor
            .apply_reply(config_reply(2, key, vec![alias("@app/*", "src/app/*")]));
        assert!(
            matches!(
                s.editor.pending_apply,
                Some(PendingNav::OpenDoc { ref path, .. }) if path == "src/app/other.ts"
            ),
            "second lookup resolved: {:?}",
            s.editor.pending_apply
        );
    }

    #[test]
    fn go_to_checkout_switch_drops_pending_lookup() {
        let mut s = import_state();
        let old_key = s.editor.checkout_key.clone();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        assert!(s.editor.go_to.is_some());
        select_checkout(&mut s, "p1".into(), PathBuf::from("/tmp/other"));
        assert!(s.editor.go_to.is_none(), "checkout switch clears pending");
        // A late reply scoped to the old checkout cannot navigate either.
        s.editor
            .apply_reply(config_reply(1, old_key, vec![alias("@app/*", "src/app/*")]));
        assert!(s.editor.pending_apply.is_none());
    }

    #[test]
    fn go_to_doc_switch_drops_stale_aliases() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        // The source doc changed before the reply landed (desktop `scope`).
        s.editor.doc = Some(OpenDoc::new("b.ts", &file("y")));
        go_to_config_reply(&mut s.editor, vec![alias("@app/*", "src/app/*")]);
        assert!(s.editor.pending_apply.is_none(), "stale origin dropped");
        assert!(s.editor.go_to.is_none(), "pending consumed, not restored");
    }

    #[test]
    fn go_to_pending_cancelled_when_leaving_files_section() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        assert!(s.editor.go_to.is_some());
        set_section(&mut s, Section::Changes);
        assert!(s.editor.go_to.is_none(), "section leave cancels lookup");
    }

    #[test]
    fn go_to_reply_consumed_without_nav_after_direct_section_switch() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        // Direct `section` writes bypass `set_section` — the reply-side
        // gate is the backstop: consume the pending, navigate nowhere.
        s.editor.section = Section::History;
        go_to_config_reply(&mut s.editor, vec![alias("@app/*", "src/app/*")]);
        assert!(s.editor.go_to.is_none());
        assert!(s.editor.pending_apply.is_none());
        assert!(s.editor.notice.is_none());
    }

    #[test]
    fn go_to_pending_cancelled_when_leaving_editor_view() {
        let mut s = import_state();
        start_go_to(&mut s, import_req("@app/util"), &mut Tx::default());
        navigate(
            &mut s,
            PendingNav::SetView(View::Terminal),
            &mut Tx::default(),
        );
        assert_eq!(s.view, View::Terminal);
        assert!(s.editor.go_to.is_none(), "view leave cancels lookup");
    }

    // -- external open -------------------------------------------------------

    fn external_pending(checkout: &str, path: &str, line: Option<u64>) -> PendingNav {
        PendingNav::ExternalOpen {
            project_id: "p1".into(),
            checkout: PathBuf::from(checkout),
            path: path.into(),
            line,
        }
    }

    #[test]
    fn external_open_switches_checkout_and_issues_doc_load() {
        let mut s = checkout_state();
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            external_pending("/tmp/other", "b.ts", Some(2)),
            &mut tx,
        );
        // Clean state: applied immediately — checkout switched and the
        // file read armed against the NEW checkout.
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/tmp/other"))
        );
        assert!(s.editor.doc.is_none(), "old checkout's doc dropped");
        assert!(s.editor.doc_load.is_some(), "doc read armed");
    }

    #[test]
    fn external_open_guard_cancel_never_opens_in_old_checkout() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            external_pending("/tmp/other", "b.ts", None),
            &mut tx,
        );
        // The switch+open is ONE guarded pending.
        assert!(s.editor.guard.is_some());
        assert!(
            matches!(
                s.editor.guard.as_ref().unwrap().pending,
                PendingNav::ExternalOpen { .. }
            ),
            "guard carries the atomic external open"
        );
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        // Cancel drops BOTH halves: no switch, no open — and nothing left
        // behind that a later poll could fire against the old checkout
        // (the pending slot was consumed by the guard itself).
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/tmp/co"))
        );
        assert!(s.editor.doc.is_some(), "dirty draft preserved");
        assert!(s.editor.doc_load.is_none(), "no file read armed");
        assert!(s.editor.pending_apply.is_none());
    }

    #[test]
    fn external_open_same_file_reveals_line_without_guard_or_reload() {
        let mut s = checkout_state();
        let mut doc = OpenDoc::new("a.txt", &file("orig"));
        doc.code.edit.text = "edited".into(); // dirty: reveal must not prompt
        s.editor.doc = Some(doc);
        s.editor.section = Section::Changes;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            external_pending("/tmp/co", "a.txt", Some(7)),
            &mut tx,
        );
        assert!(s.editor.guard.is_none(), "same-file reveal never prompts");
        let doc = s.editor.doc.as_ref().unwrap();
        assert_eq!(doc.reveal_line, Some(7));
        assert_eq!(s.editor.section, Section::Files);
        assert!(s.editor.doc_load.is_none(), "no reload issued");
        assert!(doc.dirty(), "draft untouched");
    }

    #[test]
    fn checkout_switch_resets_commit_write_flags() {
        let mut s = checkout_state();
        s.editor.commit.committing = true;
        s.editor.commit.pushing = true;
        let old_key = s.editor.checkout_key.clone().unwrap();
        select_checkout(&mut s, "p1".into(), PathBuf::from("/tmp/other"));
        // In-flight write replies are checkout-scoped and drop on the
        // staleness check — the flags must reset here or Commit/Push stay
        // dead in the new checkout for the rest of the session.
        assert!(!s.editor.commit.committing);
        assert!(!s.editor.commit.pushing);
        // The stale reply lands scope-dropped: it neither clears nor
        // resurrects flags belonging to the new checkout.
        s.editor.apply_reply(backend::Reply {
            req: Req::Commit {
                message: "m".into(),
            },
            generation: 0,
            checkout_key: Some(old_key),
            result: Ok(backend::ReplyData::Commit(
                app_core::git_write::GitCommitResult {
                    head: "abc1234".into(),
                    branch: Some("main".into()),
                },
            )),
        });
        assert!(!s.editor.commit.committing);
        assert!(!s.editor.commit.pushing);
        assert!(s.editor.notice.is_none());
    }

    /// A History branch filter names a ref of one repository, so it must not
    /// outlive the checkout it was chosen in.
    fn pick_history_branch(s: &mut State) {
        let ref_name = "refs/heads/feat/only-in-the-old-repo";
        s.editor.history.branch = Some(ref_name.into());
        s.editor.history.branches = vec![app_core::git_view::GitViewBranch {
            ref_name: ref_name.into(),
            name: "feat/only-in-the-old-repo".into(),
            remote: false,
            current: false,
        }];
        s.editor.history.branch_picker.open = true;
    }

    fn assert_history_filter_cleared(s: &State) {
        assert_eq!(s.editor.history.branch, None, "the filter is dropped");
        assert!(
            s.editor.history.branches.is_empty(),
            "the old repository's branch list is dropped"
        );
        assert!(
            !s.editor.history.branch_picker.open,
            "the picker starts closed"
        );
    }

    #[test]
    fn a_history_branch_filter_does_not_follow_a_checkout_switch() {
        let mut s = checkout_state();
        pick_history_branch(&mut s);
        select_checkout(&mut s, "p1".into(), PathBuf::from("/tmp/other"));
        assert_history_filter_cleared(&s);
    }

    #[test]
    fn a_history_branch_filter_does_not_follow_a_project_switch() {
        let mut s = checkout_state();
        pick_history_branch(&mut s);
        // p2's checkout key can't prefix-match p1's → clear_checkout runs.
        select_project(&mut s, "p2".into());
        assert_history_filter_cleared(&s);
    }

    #[test]
    fn project_switch_clears_commit_write_flags() {
        let mut s = checkout_state();
        s.editor.commit.committing = true;
        s.editor.commit.pushing = true;
        s.editor.files.reveal = Some("a.txt".into());
        // p2's checkout key can't prefix-match p1's → clear_checkout runs.
        select_project(&mut s, "p2".into());
        assert!(!s.editor.commit.committing);
        assert!(!s.editor.commit.pushing);
        assert!(s.editor.checkout.is_none());
        assert!(
            s.editor.files.reveal.is_none(),
            "deferred reveal dies with the checkout"
        );
    }

    #[test]
    fn external_open_guard_save_resumes_switch_and_open() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            external_pending("/tmp/other", "b.ts", None),
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        // Save enqueued; the reply's finish_save resumes the WHOLE
        // ExternalOpen pending — switch and open replay together.
        assert!(s.editor.doc.as_ref().unwrap().saving);
        assert!(matches!(
            s.editor.save_resume.as_ref().unwrap().pending,
            PendingNav::ExternalOpen { .. }
        ));
    }

    // -- PendingNav::ShowChanges ---------------------------------------------

    #[test]
    fn show_changes_cancel_leaves_section_and_selection_untouched() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::ShowChanges {
                layer: "unstaged".into(),
                path: "a.txt".into(),
            },
            &mut tx,
        );
        // Dirty draft → the guard holds the pending; nothing applied.
        assert!(matches!(
            s.editor.guard.as_ref().unwrap().pending,
            PendingNav::ShowChanges { .. }
        ));
        assert_eq!(s.editor.section, Section::Files);
        assert!(s.editor.changes.patch_path.is_none());
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert_eq!(s.editor.section, Section::Files);
        assert!(s.editor.changes.patch_path.is_none());
        assert!(s.editor.changes.layer.is_none());
    }

    #[test]
    fn show_changes_discard_selects_entry_and_activates_changes() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::ShowChanges {
                layer: "unstaged".into(),
                path: "a.txt".into(),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.editor.section, Section::Changes);
        assert_eq!(s.editor.changes.layer.as_deref(), Some("unstaged"));
        assert_eq!(s.editor.changes.patch_path.as_deref(), Some("a.txt"));
        assert_eq!(s.editor.changes.selected.as_deref(), Some("a.txt"));
        // `set_section` kicked the Changes refresh — a fresh Req::Changes
        // generation exists so stage/unstage state is current.
        assert!(s.editor.req_gens.get("changes").copied().unwrap_or(0) > 0);
    }

    #[test]
    fn show_changes_clean_doc_applies_immediately() {
        let mut s = checkout_state();
        s.editor.doc = Some(OpenDoc::new("a.txt", &file("orig")));
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::ShowChanges {
                layer: "staged".into(),
                path: "b.rs".into(),
            },
            &mut tx,
        );
        assert!(s.editor.guard.is_none());
        assert_eq!(s.editor.section, Section::Changes);
        assert_eq!(s.editor.changes.patch_path.as_deref(), Some("b.rs"));
    }

    // -- PendingNav::ShowFileHistory ------------------------------------------

    #[test]
    fn show_file_history_cancel_leaves_scope_and_section_untouched() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::ShowFileHistory {
                path: "src/a.rs".into(),
            },
            &mut tx,
        );
        assert!(matches!(
            s.editor.guard.as_ref().unwrap().pending,
            PendingNav::ShowFileHistory { .. }
        ));
        assert_eq!(s.editor.section, Section::Files);
        assert!(s.editor.history.path.is_none());
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert_eq!(s.editor.section, Section::Files);
        assert!(s.editor.history.path.is_none());
    }

    #[test]
    fn show_file_history_discard_sets_scope_and_activates_history() {
        let mut s = checkout_state();
        dirty_doc(&mut s);
        s.editor.section = Section::Files;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::ShowFileHistory {
                path: "src/a.rs".into(),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.editor.section, Section::History);
        assert_eq!(s.editor.history.path.as_deref(), Some("src/a.rs"));
        assert!(s.editor.req_gens.get("history").copied().unwrap_or(0) > 0);
    }

    // -- Save read_only freeze ------------------------------------------------

    fn dirty_editable_doc(s: &mut State) {
        let mut doc = OpenDoc::new("a.txt", &file("orig"));
        doc.code.edit.text = "edited".into();
        doc.code.text_edited();
        s.editor.doc = Some(doc);
    }

    fn save_reply(
        s: &State,
        result: Result<app_core::git_view::GitViewFile, String>,
    ) -> backend::Reply {
        backend::Reply {
            req: backend::Req::SaveFile {
                path: "a.txt".into(),
                expected: "orig".into(),
                text: "edited".into(),
            },
            generation: 0,
            checkout_key: s.editor.checkout_key.clone(),
            result: result.map(backend::ReplyData::Saved),
        }
    }

    #[test]
    fn save_freezes_read_only_and_restores_on_success() {
        let mut s = checkout_state();
        dirty_editable_doc(&mut s);
        enqueue_save(&mut s);
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(doc.saving);
        assert!(doc.code.read_only, "accepted save freezes the buffer");
        s.editor.apply_reply(save_reply(&s, Ok(file("edited"))));
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(!doc.saving);
        assert!(!doc.code.read_only, "reply restores editability");
        assert!(!doc.dirty(), "mark_saved ran on the Ok reply");
    }

    #[test]
    fn save_failure_restores_read_only_and_keeps_buffer() {
        let mut s = checkout_state();
        dirty_editable_doc(&mut s);
        enqueue_save(&mut s);
        assert!(s.editor.doc.as_ref().unwrap().code.read_only);
        s.editor
            .apply_reply(save_reply(&s, Err("disk full".into())));
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(!doc.saving);
        assert!(!doc.code.read_only);
        assert_eq!(doc.save_error.as_deref(), Some("disk full"));
        assert!(doc.dirty(), "the draft survives a failed save");
        assert_eq!(doc.code.edit.text, "edited");
    }

    #[test]
    fn save_over_cap_never_freezes_or_enqueues() {
        let mut s = checkout_state();
        let mut doc = OpenDoc::new("a.txt", &file("orig"));
        doc.code.edit.text = "x".repeat(crate::editor::draft::TEXT_CAP + 1);
        s.editor.doc = Some(doc);
        enqueue_save(&mut s);
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(!doc.saving);
        assert!(!doc.code.read_only, "validation failure never froze");
        assert!(doc.save_error.as_ref().unwrap().contains("1 MiB"));
        assert!(s.editor.save_resume.is_none());
    }

    #[test]
    fn save_queue_refusal_leaves_read_only_untouched() {
        let mut s = checkout_state();
        dirty_editable_doc(&mut s);
        // No project_id → enqueue refuses before any freeze.
        s.editor.project_id = None;
        enqueue_save(&mut s);
        let doc = s.editor.doc.as_ref().unwrap();
        assert!(!doc.saving);
        assert!(!doc.code.read_only);
    }

    // -- ACP cancel lifecycle --------------------------------------------------

    #[test]
    fn checkout_switch_cancels_in_flight_acp() {
        let mut s = checkout_state();
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        select_checkout(&mut s, "p1".into(), PathBuf::from("/tmp/co2"));
        assert_eq!(s.editor.acp.generating_for, None);
        assert_ne!(
            s.editor.checkout_key.as_deref(),
            Some(checkout_key("p1", &PathBuf::from("/tmp/co")).as_str())
        );
    }

    #[test]
    fn project_switch_cancels_in_flight_acp() {
        let mut s = checkout_state();
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        select_project(&mut s, "p2".into());
        assert_eq!(s.editor.acp.generating_for, None);
    }

    #[test]
    fn leaving_changes_section_cancels_acp_but_entering_does_not() {
        let mut s = checkout_state();
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        s.editor.section = Section::Changes;
        // Arriving at another section FROM Changes cancels.
        set_section(&mut s, Section::History);
        assert_eq!(s.editor.acp.generating_for, None);
        // Entering Changes itself does not cancel.
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        s.editor.section = Section::Files;
        set_section(&mut s, Section::Changes);
        assert_eq!(
            s.editor.acp.generating_for.as_deref(),
            Some("p1\u{1f}/tmp/co")
        );
    }

    #[test]
    fn leaving_editor_view_cancels_acp() {
        let mut s = checkout_state();
        s.view = View::Editor;
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        let mut tx = Tx::default();
        navigate(&mut s, PendingNav::SetView(View::Terminal), &mut tx);
        assert_eq!(s.view, View::Terminal);
        assert_eq!(s.editor.acp.generating_for, None);
    }

    #[test]
    fn window_close_apply_cancels_acp() {
        let mut s = checkout_state();
        s.editor.acp.generating_for = Some("p1\u{1f}/tmp/co".into());
        let mut tx = Tx::default();
        // Clean draft → navigate applies immediately.
        navigate(&mut s, PendingNav::CloseWindow, &mut tx);
        assert_eq!(s.editor.acp.generating_for, None);
    }

    // -- sidebar → editor identity -------------------------------------------

    fn project_view(id: &str, name: &str, root: &str) -> app_core::projects::ProjectView {
        app_core::projects::ProjectView {
            project: app_core::store::Project {
                id: id.into(),
                name: name.into(),
                root: root.into(),
                workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
                created_at: 0,
            },
            missing: false,
            parent_project_id: None,
        }
    }

    /// Two registered projects, as the Projects reply leaves them.
    fn registered_state() -> State {
        let mut s = state();
        s.editor.projects = vec![
            project_view("p1", "web", "/work/a/web"),
            project_view("p2", "api", "/work/b/api"),
        ];
        s
    }

    #[test]
    fn checkout_change_remembers_clean_tabs_and_restores_their_section() {
        let mut s = registered_state();
        select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
        s.editor.section = Section::Files;
        s.editor.doc = Some(OpenDoc::new("a.txt", &file("orig")));
        s.editor.tabs.order.push("a.txt".into());
        select_checkout(&mut s, "p2".into(), PathBuf::from("/work/b/api"));
        assert!(s.editor.doc.is_none());
        let a = checkout_key("p1", &PathBuf::from("/work/a/web"));
        assert_eq!(s.editor.session.doc.checkouts[&a].tabs, vec!["a.txt"]);
        assert_eq!(s.editor.session.doc.checkouts[&a].section, "Files");
        select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
        assert_eq!(s.editor.section, Section::Files);
        assert_eq!(
            s.editor
                .session
                .restore
                .as_ref()
                .unwrap()
                .in_flight
                .as_deref(),
            Some("a.txt")
        );
        let original = s.editor.session.restore.as_ref().unwrap().in_flight.clone();
        select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
        assert_eq!(
            s.editor.session.restore.as_ref().unwrap().in_flight,
            original
        );
    }

    #[test]
    fn select_checkout_commits_real_workspace_key() {
        let mut s = registered_state();
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectCheckout {
                project_id: "p1".into(),
                checkout: PathBuf::from("/work/a/web"),
            },
            &mut tx,
        );
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/work/a/web"))
        );
        // The sidebar highlight id is the desktop checkoutKey form — the
        // exact string the project-root row computes for this project.
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p1", "/work/a/web").as_str())
        );
        // The project switch kicked its own worktree read: the picker's
        // `worktrees` AND the sidebar's per-project entry both load.
        assert!(s.editor.worktrees_loading);
        assert!(s.editor.sidebar_worktrees["p1"].loading);
    }

    #[test]
    fn select_checkout_same_project_keeps_worktree_list() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.editor.worktrees = app_core::worktrees::WorktreeList {
            repo: true,
            worktrees: vec![app_core::worktrees::WorktreeInfo {
                name: "wt".into(),
                path: "/work/a/wt".into(),
                branch: None,
                head: String::new(),
                is_root: false,
                missing: false,
                dirty: None,
                changed: None,
            }],
        };
        let mut tx = Tx::default();
        // Root → linked worktree inside the SAME project: no worktree reload.
        navigate(
            &mut s,
            PendingNav::SelectCheckout {
                project_id: "p1".into(),
                checkout: PathBuf::from("/work/a/wt"),
            },
            &mut tx,
        );
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/work/a/wt"))
        );
        assert_eq!(
            s.editor.worktrees.worktrees.len(),
            1,
            "same-project switch keeps the loaded list"
        );
        assert!(!s.editor.worktrees_loading);
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p1", "/work/a/wt").as_str())
        );
    }

    #[test]
    fn set_view_editor_keeps_the_editor_checkout_and_open_tabs() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.editor.doc = Some(OpenDoc::new("a.txt", &file("orig")));
        s.editor.tabs.order.push("a.txt".into());
        // A terminal tab in another checkout moved the sidebar highlight.
        s.active_workspace = Some(crate::data::checkout_key("p2", "/work/b/api"));
        let mut tx = Tx::default();
        navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
        assert_eq!(s.view, View::Editor);
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/work/a/web"))
        );
        assert!(
            s.editor.doc.is_some(),
            "the open file survives the view switch"
        );
        assert_eq!(s.editor.tabs.order, vec!["a.txt".to_string()]);
        // The sidebar highlight still names the terminal's workspace.
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p2", "/work/b/api").as_str())
        );
    }

    #[test]
    fn set_view_editor_never_derives_its_checkout_from_active_workspace() {
        for workspace in [
            // A registered checkout a terminal tab may highlight.
            crate::data::checkout_key("p2", "/work/b/api"),
            // Unknown/vanished project id.
            crate::data::checkout_key("ghost", "/nowhere"),
            // A mock session project id must never fabricate identity.
            crate::data::checkout_key("proj-goko", "/home/user/Project/goko"),
            // The Unassigned pseudo-workspace carries no checkout.
            crate::data::UNASSIGNED_WORKSPACE.to_string(),
        ] {
            let mut s = registered_state();
            s.active_workspace = Some(workspace.clone());
            let mut tx = Tx::default();
            navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
            assert_eq!(s.view, View::Editor, "{workspace}: view still switches");
            assert!(
                s.editor.project_id.is_none(),
                "{workspace}: must not select a project"
            );
            assert!(
                s.editor.checkout.is_none(),
                "{workspace}: must not select a checkout"
            );
            assert_eq!(
                s.active_workspace.as_deref(),
                Some(workspace.as_str()),
                "{workspace}: the sidebar highlight stays put"
            );
        }
    }

    #[test]
    fn sidebar_select_guard_cancel_restores_identity_and_draft() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        // A sidebar worktree-row press while dirty: the guard holds and
        // NOTHING commits — project, checkout, workspace key and draft.
        navigate(
            &mut s,
            PendingNav::SelectCheckout {
                project_id: "p2".into(),
                checkout: PathBuf::from("/work/b/api"),
            },
            &mut tx,
        );
        assert!(s.editor.guard.is_some());
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p1", "/work/a/web").as_str())
        );
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert!(s.editor.doc.as_ref().unwrap().dirty());
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p1", "/work/a/web").as_str()),
            "Cancel restores the previous visible workspace identity"
        );
    }

    #[test]
    fn sidebar_select_guard_discard_commits_new_checkout() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectCheckout {
                project_id: "p2".into(),
                checkout: PathBuf::from("/work/b/api"),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/work/b/api"))
        );
        assert!(s.editor.doc.is_none(), "discard dropped the draft");
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p2", "/work/b/api").as_str())
        );
    }

    #[test]
    fn set_view_editor_guard_discard_keeps_the_editor_identity() {
        let mut s = registered_state();
        s.active_workspace = Some(crate::data::checkout_key("p2", "/work/b/api"));
        dirty_doc(&mut s);
        let mut tx = Tx::default();
        navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
        // The view did NOT flip under the guard, and the sidebar highlight
        // did not activate a checkout early either.
        assert!(s.editor.guard.is_some());
        assert_eq!(s.view, View::Terminal);
        assert!(s.editor.project_id.is_none());
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.view, View::Editor);
        assert!(
            s.editor.project_id.is_none(),
            "entering the Editor must not derive a checkout from a terminal"
        );
        assert!(s.editor.checkout.is_none());
    }

    #[test]
    fn project_switch_clears_committed_workspace() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
        // The editor's project picker path: SelectProject drops the foreign
        // checkout, so no workspace may stay highlighted.
        select_project(&mut s, "p2".into());
        assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
        assert!(s.editor.checkout.is_none());
        assert_eq!(s.active_workspace, None);
        // And the new project's worktree read went through the shared
        // per-project lane the sidebar reads too.
        assert!(s.editor.sidebar_worktrees["p2"].loading);
    }

    #[test]
    fn sidebar_select_guard_save_resumes_after_landed_write() {
        let mut s = registered_state();
        s.editor.project_id = Some("p1".into());
        s.editor.checkout = Some(PathBuf::from("/work/a/web"));
        s.editor.checkout_key = Some(checkout_key("p1", &PathBuf::from("/work/a/web")));
        s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
        dirty_editable_doc(&mut s);
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SelectCheckout {
                project_id: "p2".into(),
                checkout: PathBuf::from("/work/b/api"),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        // Identity untouched while the write is in flight; the pending nav
        // rides save_resume and replays through `pending_apply` on success.
        assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
        assert!(matches!(
            s.editor.save_resume.as_ref().unwrap().pending,
            PendingNav::SelectCheckout { .. }
        ));
        s.editor.apply_reply(save_reply(&s, Ok(file("edited"))));
        assert!(matches!(
            s.editor.pending_apply,
            Some(PendingNav::SelectCheckout { .. })
        ));
        // `poll` routes pending_apply back through navigate → apply.
        let pending = s.editor.pending_apply.take().unwrap();
        navigate(&mut s, pending, &mut tx);
        assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/work/b/api"))
        );
        assert_eq!(
            s.active_workspace.as_deref(),
            Some(crate::data::checkout_key("p2", "/work/b/api").as_str())
        );
    }
    fn mapped_state() -> State {
        let mut s = checkout_state();
        s.selected_workspace = Some("old".into());
        s.workspaces = ["old", "new", "moved"]
            .into_iter()
            .map(|id| app_core::store::Workspace {
                id: id.into(),
                name: id.into(),
                created_at: 0,
            })
            .collect();
        let mut project = project_view("p2", "api", "/work/b/api");
        project.project.workspace_id = "new".into();
        s.editor.projects = vec![project];
        s
    }

    #[test]
    fn project_map_guard_cancel_and_failed_save_keep_workspace_and_setting() {
        for action in [GuardAction::Cancel, GuardAction::Save] {
            let mut s = mapped_state();
            dirty_doc(&mut s);
            s.editor.doc.as_mut().unwrap().code.edit.text = "a\0b".into();
            let (backend, rx) = backend::channel_backend();
            s.editor.backend = backend;
            let mut tx = Tx::default();
            navigate(
                &mut s,
                PendingNav::SelectMappedProject {
                    project_id: "p2".into(),
                },
                &mut tx,
            );
            assert_eq!(s.workspace_id(), "old");
            resolve_guard(&mut s, action, &mut tx);
            assert_eq!(s.workspace_id(), "old");
            assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
            assert!(s.editor.doc.as_ref().unwrap().dirty());
            assert!(
                rx.try_recv().is_err(),
                "no destination setting or checkout read"
            );
        }
    }

    #[test]
    fn project_map_guard_resolves_current_owner_after_discard() {
        let mut s = mapped_state();
        dirty_doc(&mut s);
        let (backend, rx) = backend::channel_backend();
        s.editor.backend = backend;
        let mut tx = Tx::default();
        let view = s.view;
        navigate(
            &mut s,
            PendingNav::SelectMappedProject {
                project_id: "p2".into(),
            },
            &mut tx,
        );
        s.editor.projects[0].project.workspace_id = "moved".into();
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.workspace_id(), "moved");
        assert_eq!(s.editor.checkout, Some(PathBuf::from("/work/b/api")));
        assert_eq!(s.view, view);
        assert!(!s.workspace_restore_pending);
        assert!(
            rx.try_iter()
                .any(|j| matches!(j.req, Req::SetSetting { value, .. } if value == "moved"))
        );
    }

    #[test]
    fn project_map_missing_targets_do_not_change_identity() {
        for remove_project in [true, false] {
            let mut s = mapped_state();
            dirty_doc(&mut s);
            let (backend, rx) = backend::channel_backend();
            s.editor.backend = backend;
            let mut tx = Tx::default();
            navigate(
                &mut s,
                PendingNav::SelectMappedProject {
                    project_id: "p2".into(),
                },
                &mut tx,
            );
            if remove_project {
                s.editor.projects.clear();
            } else {
                s.workspaces.clear();
            }
            resolve_guard(&mut s, GuardAction::Discard, &mut tx);
            assert_eq!(s.workspace_id(), "old");
            assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
            assert!(s.notice.is_some());
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn project_map_successful_save_resumes_after_write_and_failed_write_stays_put() {
        for success in [true, false] {
            let mut s = mapped_state();
            dirty_editable_doc(&mut s);
            let (backend, rx) = backend::channel_backend();
            s.editor.backend = backend;
            let mut tx = Tx::default();
            navigate(
                &mut s,
                PendingNav::SelectMappedProject {
                    project_id: "p2".into(),
                },
                &mut tx,
            );
            resolve_guard(&mut s, GuardAction::Save, &mut tx);
            assert_eq!(s.workspace_id(), "old");
            assert!(s.editor.save_resume.is_some());
            assert!(
                rx.try_iter()
                    .all(|j| !matches!(j.req, Req::SetSetting { .. }))
            );
            let result = if success {
                Ok(file("edited"))
            } else {
                Err("disk unavailable".into())
            };
            s.editor.apply_reply(save_reply(&s, result));
            if success {
                let nav = s.editor.pending_apply.take().unwrap();
                navigate(&mut s, nav, &mut tx);
                assert_eq!(s.workspace_id(), "new");
                assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
            } else {
                assert!(s.editor.pending_apply.is_none());
                assert_eq!(s.workspace_id(), "old");
                assert!(s.editor.doc.as_ref().unwrap().dirty());
            }
        }
    }

    #[test]
    fn project_map_settings_failure_does_not_undo_committed_navigation() {
        let mut s = mapped_state();
        let (backend, rx) = backend::channel_backend();
        s.editor.backend = backend;
        drop(rx);
        navigate(
            &mut s,
            PendingNav::SelectMappedProject {
                project_id: "p2".into(),
            },
            &mut Tx::default(),
        );
        assert_eq!(s.workspace_id(), "new");
        assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
        assert!(
            s.notice
                .as_deref()
                .unwrap()
                .contains("choice was not saved")
        );
    }

    #[test]
    fn go_to_fallback_forces_content_but_a_unique_declaration_does_not() {
        use crate::editor::state::search_state::SearchMode;
        use crate::editor::state::{GoToPending, GoToStage};
        use app_core::git_view::{GitViewSearch, GitViewSearchMatch};
        let mut s = state();
        s.editor.section = Section::Files;
        s.editor.files.search.mode = SearchMode::Concept;
        s.editor.go_to = Some(GoToPending {
            from_path: "src/b.rs".into(),
            stage: GoToStage::SearchName {
                name: "needle".into(),
            },
        });
        go_to_search_reply(
            &mut s.editor,
            "needle".into(),
            GitViewSearch {
                matches: Vec::new(),
                truncated: false,
                ..Default::default()
            },
        );
        assert_eq!(s.editor.files.search.mode, SearchMode::Content);
        assert!(s.editor.files.search.open);

        s.editor.files.search.mode = SearchMode::Concept;
        s.editor.go_to = Some(GoToPending {
            from_path: "src/b.rs".into(),
            stage: GoToStage::SearchName {
                name: "needle".into(),
            },
        });
        go_to_search_reply(
            &mut s.editor,
            "needle".into(),
            GitViewSearch {
                matches: vec![GitViewSearchMatch {
                    path: "src/a.rs".into(),
                    line: 1,
                    text: "fn needle() {}".into(),
                    ..Default::default()
                }],
                truncated: false,
                ..Default::default()
            },
        );
        assert_eq!(s.editor.files.search.mode, SearchMode::Concept);
        assert!(s.editor.pending_apply.is_some());
    }

    // -- Editor tabs -----------------------------------------------------------

    fn tab_file(path: &str, text: &str) -> GitViewFile {
        GitViewFile {
            path: path.into(),
            kind: "text",
            text: Some(text.into()),
            truncated: false,
            size: text.len() as u64,
        }
    }

    /// Install `path` as a tab — the same slot bookkeeping `install_doc`
    /// runs when its load reply lands.
    fn open_tab(s: &mut State, path: &str, text: &str) {
        s.editor
            .tabs
            .open(&mut s.editor.doc, OpenDoc::new(path, &tab_file(path, text)));
    }

    /// Make `path`'s buffer differ from its baseline, wherever the doc lives.
    fn make_dirty(s: &mut State, path: &str, text: &str) {
        if s.editor.doc.as_ref().is_some_and(|d| d.path == path) {
            s.editor.doc.as_mut().unwrap().code.edit.text = text.into();
        } else {
            s.editor.tabs.parked.get_mut(path).unwrap().code.edit.text = text.into();
        }
    }

    /// The buffer text of `path`, active or parked.
    fn buffer(s: &State, path: &str) -> String {
        if s.editor.doc.as_ref().is_some_and(|d| d.path == path) {
            s.editor.doc.as_ref().unwrap().code.edit.text.clone()
        } else {
            s.editor
                .tabs
                .parked
                .get(path)
                .unwrap()
                .code
                .edit
                .text
                .clone()
        }
    }

    fn save_reply_for(
        s: &State,
        path: &str,
        result: Result<GitViewFile, String>,
    ) -> backend::Reply {
        backend::Reply {
            req: backend::Req::SaveFile {
                path: path.into(),
                expected: "orig".into(),
                text: "edited".into(),
            },
            generation: 0,
            checkout_key: s.editor.checkout_key.clone(),
            result: result.map(backend::ReplyData::Saved),
        }
    }

    /// Two dirty tabs — `a.txt` then `b.txt` in tab order, `b.txt` active.
    fn two_dirty_tabs() -> State {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "a.txt", "edited-a");
        make_dirty(&mut s, "b.txt", "edited-b");
        s
    }

    fn switch_checkout() -> PendingNav {
        PendingNav::SelectCheckout {
            project_id: "p1".into(),
            checkout: PathBuf::from("/tmp/co2"),
        }
    }

    #[test]
    fn opening_a_second_file_parks_the_dirty_draft() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        make_dirty(&mut s, "a.txt", "edited");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::OpenDoc {
                path: "b.txt".into(),
                line: None,
            },
            &mut tx,
        );
        assert!(s.editor.guard.is_none());
        // The load lands: the dirty doc parks, the new file activates.
        let load_token = s.editor.doc_load.as_ref().unwrap().0;
        s.editor.apply_reply(backend::Reply {
            req: backend::Req::File {
                path: "b.txt".into(),
                token: load_token,
                line: None,
            },
            generation: s.editor.req_gens.get("file").copied().unwrap(),
            checkout_key: s.editor.checkout_key.clone(),
            result: Ok(backend::ReplyData::File(tab_file("b.txt", "fresh"))),
        });
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        assert_eq!(s.editor.tabs.order, vec!["a.txt", "b.txt"]);
        let parked = s.editor.tabs.parked.get("a.txt").unwrap();
        assert!(parked.dirty());
        assert_eq!(parked.code.edit.text, "edited");
    }

    #[test]
    fn opening_an_open_tab_activates_it_without_a_reload() {
        let mut s = checkout_state();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::OpenDoc {
                path: "a.txt".into(),
                line: Some(4),
            },
            &mut tx,
        );
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "a.txt");
        assert_eq!(s.editor.doc.as_ref().unwrap().reveal_line, Some(4));
        assert!(s.editor.doc_load.is_none(), "no read issued");
        let reqs: Vec<_> = jobs.try_iter().collect();
        assert!(
            !reqs
                .iter()
                .any(|j| matches!(j.req, backend::Req::File { .. })),
            "no Req::File: {reqs:?}"
        );
        assert_eq!(
            reqs.iter()
                .filter(|j| matches!(j.req, backend::Req::CheckFile { .. }))
                .count(),
            1,
            "one disk probe re-checks the reactivated doc: {reqs:?}"
        );
    }

    #[test]
    fn tab_switch_waits_for_an_in_flight_save_and_drops_when_it_fails() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "orig2");
        make_dirty(&mut s, "b.txt", "edited");
        s.editor.doc.as_mut().unwrap().saving = true;
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::SwitchTab {
                path: "a.txt".into(),
            },
            &mut tx,
        );
        // Held, not applied: a save in flight is never parked mid-write.
        assert!(matches!(
            s.editor.save_resume.as_ref().unwrap().pending,
            PendingNav::SwitchTab { ref path } if path == "a.txt"
        ));
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        // The save fails: the draft is kept, the held switch is dropped.
        s.editor
            .apply_reply(save_reply_for(&s, "b.txt", Err("disk full".into())));
        assert!(s.editor.save_resume.is_none());
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        assert!(s.editor.doc.as_ref().unwrap().dirty());
        assert!(s.editor.pending_apply.is_none());
    }

    #[test]
    fn opening_the_same_path_twice_keeps_one_tab() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        s.editor.doc_seq += 1;
        let token = s.editor.doc_seq;
        s.editor.doc_load = Some((token, "a.txt".into()));
        s.editor.apply_reply(backend::Reply {
            req: backend::Req::File {
                path: "a.txt".into(),
                token,
                line: None,
            },
            generation: 0,
            checkout_key: s.editor.checkout_key.clone(),
            result: Ok(backend::ReplyData::File(tab_file("a.txt", "reloaded"))),
        });
        assert_eq!(s.editor.tabs.order, vec!["a.txt"]);
        assert_eq!(s.editor.doc.as_ref().unwrap().code.edit.text, "orig");
    }

    #[test]
    fn a_load_reply_for_an_open_tab_keeps_the_parked_buffer() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "a.txt", "edited");
        // A late File reply for the parked path must not replace the draft.
        s.editor.doc_seq += 1;
        let token = s.editor.doc_seq;
        s.editor.doc_load = Some((token, "a.txt".into()));
        s.editor.apply_reply(backend::Reply {
            req: backend::Req::File {
                path: "a.txt".into(),
                token,
                line: None,
            },
            generation: 0,
            checkout_key: s.editor.checkout_key.clone(),
            result: Ok(backend::ReplyData::File(tab_file("a.txt", "disk copy"))),
        });
        assert_eq!(buffer(&s, "a.txt"), "edited", "the parked draft wins");
        assert_eq!(
            s.editor.doc.as_ref().unwrap().path,
            "a.txt",
            "the open tab activates"
        );
        assert_eq!(s.editor.tabs.order, vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn closing_a_dirty_tab_raises_the_dialog_for_that_tab() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "a.txt", "edited");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::CloseTab {
                path: "a.txt".into(),
            },
            &mut tx,
        );
        // The dirty tab activated so the one-file dialog names it.
        let guard = s.editor.guard.as_ref().unwrap();
        assert_eq!(guard.doc_path, "a.txt");
        assert!(guard.queue.is_empty(), "one dirty tab → the single dialog");
        assert!(matches!(
            guard.pending,
            PendingNav::CloseTab { ref path } if path == "a.txt"
        ));
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "a.txt");
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert!(s.editor.guard.is_none());
        assert_eq!(buffer(&s, "a.txt"), "edited", "the draft survives Cancel");
        assert!(s.editor.tabs.is_open("a.txt"));
    }

    #[test]
    fn closing_one_dirty_tab_and_discarding_keeps_the_other_drafts() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "b.txt", "b edited");
        make_dirty(&mut s, "a.txt", "a edited");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::CloseTab {
                path: "a.txt".into(),
            },
            &mut tx,
        );
        assert!(s.editor.guard.as_ref().unwrap().queue.is_empty());
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert!(!s.editor.tabs.is_open("a.txt"), "the closed tab is gone");
        assert_eq!(buffer(&s, "b.txt"), "b edited", "the other draft stays");
        assert!(s.editor.path_is_dirty("b.txt"));
    }

    #[test]
    fn closing_one_dirty_tab_and_saving_saves_only_that_tab() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "b.txt", "b edited");
        make_dirty(&mut s, "a.txt", "a edited");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::CloseTab {
                path: "a.txt".into(),
            },
            &mut tx,
        );
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        let resume = s.editor.save_resume.as_ref().unwrap();
        assert_eq!(resume.doc_path, "a.txt");
        assert!(resume.queue.is_empty(), "b.txt is not saved behind it");
    }

    #[test]
    fn closing_a_clean_tab_never_asks() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        let mut tx = Tx::default();
        navigate(
            &mut s,
            PendingNav::CloseTab {
                path: "b.txt".into(),
            },
            &mut tx,
        );
        assert!(s.editor.guard.is_none());
        assert_eq!(
            s.editor.doc.as_ref().unwrap().path,
            "a.txt",
            "left neighbour"
        );
        assert_eq!(s.editor.tabs.order, vec!["a.txt"]);
    }

    #[test]
    fn two_dirty_tabs_raise_one_guard_for_a_checkout_switch() {
        let mut s = two_dirty_tabs();
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        let guard = s.editor.guard.as_ref().unwrap();
        // One dialog for both: the first dirty tab in tab order activated
        // and fronts it; the other waits in the queue.
        assert_eq!(guard.doc_path, "a.txt");
        assert_eq!(guard.queue, vec!["b.txt".to_string()]);
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "a.txt");
        assert!(matches!(guard.pending, PendingNav::SelectCheckout { .. }));
    }

    #[test]
    fn save_all_saves_every_dirty_tab_in_tab_order_then_navigates() {
        let mut s = two_dirty_tabs();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        assert!(s.editor.guard.is_some());
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        // a.txt (the fronted tab) saves first.
        let save_a = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "a.txt"))
            .expect("a.txt saves first");
        s.editor.apply_reply(backend::Reply {
            req: save_a.req,
            generation: save_a.generation,
            checkout_key: save_a.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("a.txt", "edited-a"))),
        });
        // The queue walked on: b.txt activated and its save went out.
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        assert!(s.editor.doc.as_ref().unwrap().saving);
        let save_b = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "b.txt"))
            .expect("b.txt saves second");
        s.editor.apply_reply(backend::Reply {
            req: save_b.req,
            generation: save_b.generation,
            checkout_key: save_b.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("b.txt", "edited-b"))),
        });
        // Queue drained → the checkout switch resumes.
        let nav = s.editor.pending_apply.take().unwrap();
        navigate(&mut s, nav, &mut tx);
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/tmp/co2")),
            "the guarded navigation applied"
        );
        assert!(
            s.editor.tabs.order.is_empty(),
            "tabs belong to the checkout"
        );
    }

    #[test]
    fn a_failing_second_save_stops_save_all_with_that_tab_active() {
        let mut s = two_dirty_tabs();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        let save_a = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "a.txt"))
            .unwrap();
        s.editor.apply_reply(backend::Reply {
            req: save_a.req,
            generation: save_a.generation,
            checkout_key: save_a.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("a.txt", "edited-a"))),
        });
        s.editor
            .apply_reply(save_reply_for(&s, "b.txt", Err("disk full".into())));
        // The failing tab stays active with its error; the first stayed
        // saved; the checkout switch never applied.
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        assert_eq!(
            s.editor.doc.as_ref().unwrap().save_error.as_deref(),
            Some("disk full")
        );
        assert!(s.editor.doc.as_ref().unwrap().dirty());
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/tmp/co"))
        );
        assert!(s.editor.pending_apply.is_none());
        assert!(!s.editor.tabs.parked.get("a.txt").unwrap().dirty());
    }

    #[test]
    fn discard_all_reverts_every_dirty_tab_and_navigates() {
        let mut s = two_dirty_tabs();
        let mut tx = Tx::default();
        navigate(&mut s, PendingNav::SetSection(Section::History), &mut tx);
        assert!(s.editor.guard.is_some());
        resolve_guard(&mut s, GuardAction::Discard, &mut tx);
        assert_eq!(s.editor.section, Section::History);
        assert_eq!(buffer(&s, "a.txt"), "orig");
        assert_eq!(buffer(&s, "b.txt"), "two");
        assert!(s.editor.dirty_paths().is_empty());
    }

    #[test]
    fn cancel_keeps_every_dirty_tab_and_the_checkout() {
        let mut s = two_dirty_tabs();
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        assert!(s.editor.guard.is_some());
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert_eq!(
            s.editor.checkout.as_deref(),
            Some(std::path::Path::new("/tmp/co"))
        );
        assert_eq!(buffer(&s, "a.txt"), "edited-a");
        assert_eq!(buffer(&s, "b.txt"), "edited-b");
        assert_eq!(s.editor.tabs.order, vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn save_all_skips_a_tab_that_turned_clean() {
        let mut s = two_dirty_tabs();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        assert!(s.editor.guard.is_some());
        // b's buffer reverts while the dialog is up (its own save landed).
        s.editor
            .tabs
            .parked
            .get_mut("b.txt")
            .unwrap()
            .code
            .edit
            .text = "two".into();
        resolve_guard(&mut s, GuardAction::Save, &mut tx);
        let save_a = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "a.txt"))
            .unwrap();
        s.editor.apply_reply(backend::Reply {
            req: save_a.req,
            generation: save_a.generation,
            checkout_key: save_a.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("a.txt", "edited-a"))),
        });
        // b needed no save: the queue was recomputed dirty-only, so the
        // pending navigation resumes straight away.
        assert!(matches!(
            s.editor.pending_apply,
            Some(PendingNav::SelectCheckout { .. })
        ));
        assert!(
            !jobs
                .try_iter()
                .any(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "b.txt")),
            "the clean tab is never saved"
        );
    }

    #[test]
    fn checkout_switch_clears_the_tabs() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        s.editor.files.reveal = Some("a.txt".into());
        let mut tx = Tx::default();
        navigate(&mut s, switch_checkout(), &mut tx);
        assert!(s.editor.tabs.order.is_empty());
        assert!(s.editor.tabs.parked.is_empty());
        assert!(s.editor.doc.is_none());
        assert!(
            s.editor.files.reveal.is_none(),
            "deferred reveal dies with the checkout"
        );
    }

    // -- Quit and window close with several dirty tabs -------------------------

    #[test]
    fn a_dirty_parked_tab_vetoes_quit_and_window_close_alike() {
        let mut s = checkout_state();
        open_tab(&mut s, "a.txt", "orig");
        open_tab(&mut s, "b.txt", "two");
        make_dirty(&mut s, "a.txt", "edited");
        // Only the parked tab is dirty — both guards see it.
        assert!(s.editor.has_dirty_doc());

        let mut tx = Tx::default();
        on_window_close(&mut s, &mut tx);
        let guard = s.editor.guard.as_ref().unwrap();
        assert!(matches!(guard.pending, PendingNav::CloseWindow));
        assert_eq!(guard.doc_path, "a.txt", "the dirty tab fronts the dialog");
        assert_eq!(
            s.editor.doc.as_ref().unwrap().path,
            "a.txt",
            "it activated for the dialog"
        );
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert!(s.editor.guard.is_none());

        on_quit_vetoed(&mut s);
        let guard = s.editor.guard.as_ref().unwrap();
        assert!(guard.quitting);
        assert!(matches!(guard.pending, PendingNav::Quit));
        assert!(s.editor.quit_vetoed);
    }

    #[test]
    fn save_all_lets_the_quit_proceed_after_every_save_lands() {
        let mut s = two_dirty_tabs();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        on_quit_vetoed(&mut s);
        // One dialog for both dirty tabs.
        let guard = s.editor.guard.as_ref().unwrap();
        assert!(guard.quitting);
        assert_eq!(guard.doc_path, "a.txt");
        assert_eq!(guard.queue, vec!["b.txt".to_string()]);

        quit_after_save(&mut s);
        let save_a = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "a.txt"))
            .expect("a.txt saves first");
        s.editor.apply_reply(backend::Reply {
            req: save_a.req,
            generation: save_a.generation,
            checkout_key: save_a.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("a.txt", "edited-a"))),
        });
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        let save_b = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "b.txt"))
            .expect("b.txt saves second");
        s.editor.apply_reply(backend::Reply {
            req: save_b.req,
            generation: save_b.generation,
            checkout_key: save_b.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("b.txt", "edited-b"))),
        });
        // Both saves landed → the quit resumes.
        assert!(matches!(s.editor.pending_apply, Some(PendingNav::Quit)));
        assert!(
            !s.editor.has_dirty_doc(),
            "all tabs clean → the next quit request goes through"
        );
    }

    #[test]
    fn a_failed_save_during_quit_cancels_it_and_keeps_the_draft() {
        let mut s = two_dirty_tabs();
        let (backend, jobs) = backend::channel_backend();
        s.editor.backend = backend;
        on_quit_vetoed(&mut s);
        quit_after_save(&mut s);
        let save_a = jobs
            .try_iter()
            .find(|j| matches!(&j.req, backend::Req::SaveFile { path, .. } if path == "a.txt"))
            .unwrap();
        s.editor.apply_reply(backend::Reply {
            req: save_a.req,
            generation: save_a.generation,
            checkout_key: save_a.checkout_key,
            result: Ok(backend::ReplyData::Saved(tab_file("a.txt", "edited-a"))),
        });
        s.editor
            .apply_reply(save_reply_for(&s, "b.txt", Err("disk full".into())));
        // b stays active with its error and draft; the quit never resumes.
        assert_eq!(s.editor.doc.as_ref().unwrap().path, "b.txt");
        assert_eq!(
            s.editor.doc.as_ref().unwrap().save_error.as_deref(),
            Some("disk full")
        );
        assert!(s.editor.pending_apply.is_none());
        assert!(s.editor.has_dirty_doc(), "b's draft remains");
    }

    #[test]
    fn discard_all_lets_the_quit_proceed() {
        let mut s = two_dirty_tabs();
        on_quit_vetoed(&mut s);
        assert!(s.editor.guard.is_some());
        quit_discard(&mut s);
        assert!(s.editor.guard.is_none());
        assert!(!s.editor.quit_vetoed);
        assert!(!s.editor.has_dirty_doc(), "every dirty tab reverted");
    }

    #[test]
    fn a_quit_request_defers_only_while_a_tab_is_dirty() {
        let mut s = two_dirty_tabs();
        let mut tx = Tx::default();
        assert_eq!(
            crate::on_quit_request(&mut s, &mut tx),
            rune::QuitResponse::Defer
        );
        let guard = s.editor.guard.as_ref().expect("the quit guard is up");
        assert!(guard.quitting);
        assert!(s.editor.quit_vetoed);
        quit_discard(&mut s);
        assert_eq!(
            crate::on_quit_request(&mut s, &mut tx),
            rune::QuitResponse::Quit,
            "nothing dirty, nothing to ask"
        );
    }

    #[test]
    fn cancelling_the_quit_guard_keeps_everything() {
        let mut s = two_dirty_tabs();
        let mut tx = Tx::default();
        on_quit_vetoed(&mut s);
        assert!(s.editor.quit_vetoed);
        resolve_guard(&mut s, GuardAction::Cancel, &mut tx);
        assert!(s.editor.guard.is_none());
        assert!(!s.editor.quit_vetoed, "the veto was consumed");
        assert!(s.editor.pending_apply.is_none(), "the quit is cancelled");
        assert_eq!(buffer(&s, "a.txt"), "edited-a");
        assert_eq!(buffer(&s, "b.txt"), "edited-b");
    }
}
