use super::*;
use crate::editor::draft::OpenDoc;
use crate::editor::navigation::{Guard, GuardAction, PendingNav};
use crate::editor::state::Section;
use app_core::git_view::{GitViewFile, GitViewSearch, GitViewSearchMatch};
use app_core::projects::ProjectView;
use app_core::store::Project;
use app_core::worktrees::{WorktreeInfo, WorktreeList};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use std::path::PathBuf;
use std::sync::mpsc;

fn project(id: &str, name: &str, root: &str) -> ProjectView {
    ProjectView {
        project: Project {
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

fn skill_project(id: &str, name: &str, skills: &[(&str, &str)]) -> protocol::bot::BotSkillProject {
    protocol::bot::BotSkillProject {
        project_id: id.into(),
        name: name.into(),
        availability: protocol::bot::BotSkillAvailability::Available,
        truncated: false,
        skills: skills
            .iter()
            .map(|(name, description)| protocol::bot::BotProjectSkill {
                name: (*name).into(),
                description: (*description).into(),
            })
            .collect(),
    }
}

fn skill_view(
    linked: Vec<protocol::bot::BotSkillProject>,
    preview: Option<protocol::bot::BotSkillProject>,
) -> protocol::bot::BotSkillProjectsView {
    protocol::bot::BotSkillProjectsView {
        linked,
        preview,
        delivery: protocol::bot::BotSkillDelivery::ReadOnDemand,
    }
}

fn wt(name: &str, path: &str, is_root: bool) -> WorktreeInfo {
    WorktreeInfo {
        name: name.into(),
        path: path.into(),
        branch: None,
        head: String::new(),
        is_root,
        missing: false,
        dirty: None,
        changed: None,
    }
}

/// Full-app Editor scene at `view == View::Editor`: registered project,
/// selected checkout, populated file tree — and the mock terminal
/// session still selected, so a leaked controls bar would show.
fn editor_scene() -> State {
    let mut s = State::new(test_handle());
    s.view = View::Editor;
    s.editor.project_id = Some("p1".into());
    s.editor.projects = vec![
        project("p1", "web", "/work/a/web"),
        project("p2", "api", "/work/b/api"),
    ];
    s.editor.worktrees = WorktreeList {
        repo: true,
        worktrees: vec![wt("web", "/work/a/web", true)],
    };
    let co = PathBuf::from("/tmp/goko-view-qa");
    s.editor.checkout = Some(co.clone());
    s.editor.checkout_key = Some(crate::editor::state::checkout_key("p1", &co));
    s.editor.section = Section::Files;
    s.editor.files.paths = [
        "README.md",
        "TREE_ONLY.txt",
        "docs/guide.md",
        "src/a.rs",
        "src/b.rs",
        "top.txt",
    ]
    .iter()
    .map(|p| p.to_string())
    .collect();
    s.editor.rebuild_file_model();
    s
}

/// An editable text doc whose buffer differs from the saved text.
fn dirty_doc() -> OpenDoc {
    let file = GitViewFile {
        path: "src/a.rs".into(),
        kind: "text",
        text: Some("fn main() {}\n".into()),
        truncated: false,
        size: 12,
    };
    let mut doc = OpenDoc::new("src/a.rs", &file);
    doc.code.edit.text.push_str("// unsaved edit\n");
    assert!(doc.dirty());
    doc
}

fn dirty_scene() -> State {
    let mut s = editor_scene();
    s.editor.doc = Some(dirty_doc());
    s
}

fn els(rt: &Runtime<State>) -> Vec<rune::ElementInfo> {
    rt.elements()
}

fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

/// Index of the element whose ancestor chain (or itself) has `role`.
fn inside_role(els: &[rune::ElementInfo], idx: usize, role: &str) -> bool {
    let mut i = Some(idx);
    while let Some(n) = i {
        if els[n].role == role {
            return true;
        }
        i = els[n].parent;
    }
    false
}

/// Every mounted element stays inside the viewport horizontally —
/// the regression the fixed-width columns caused.
fn assert_no_horizontal_overflow(rt: &Runtime<State>, width: f32) {
    let mut bad = Vec::new();
    for e in els(rt) {
        let v = e.visible;
        if v[2] > 0.5 && !(v[0] >= -0.5 && v[0] + v[2] <= width + 0.5) {
            bad.push(format!(
                "role={:?} label={:?} text={:?} key={:?} visible={:?}",
                e.role,
                e.label,
                e.text,
                e.key.as_deref(),
                v
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "overflow in {}px:\n{}",
        width,
        bad.join("\n")
    );
}

/// A daemon session in the scene, exactly as the client's `session.list`
/// delivers it: no metadata row unless the test adds one.
fn seed_session(s: &mut State, title: &str, cwd: &str) -> String {
    let info = protocol::session::SessionInfo {
        id: protocol::session::SessionId::new(),
        title: title.into(),
        argv: vec!["/bin/zsh".into()],
        cwd: cwd.into(),
        state: protocol::session::SessionState::Running,
        pid: None,
        exit_code: None,
        error: None,
        started_at: 0,
        ended_at: None,
    };
    let key = crate::data::SessionInfo::key(info.id);
    s.upsert_session(info);
    key
}

#[test]
fn editor_view_hides_terminal_session_controls() {
    // A selected session in the Editor view: before the fix the
    // controls bar rendered Stop/Close pane inside the editor.
    let mut s = editor_scene();
    let key = seed_session(&mut s, "shell", "/tmp");
    s.selected_session = Some(key);
    assert!(s.selected_session.is_some());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    // The controls strip itself must not be mounted in the Editor view.
    assert!(
        !els(&rt)
            .iter()
            .any(|el| el.key.as_deref() == Some("controls-bar")),
        "the session controls leaked into the editor"
    );
}

#[test]
fn the_view_switch_sits_away_from_the_close_pane_button() {
    // The switch leads the tab bar: trailing, the Editor segment sat directly
    // above Close pane and a click meant for Editor could close the pane.
    let rt = key_runtime(two_tab_scene());
    let e = els(&rt);
    let editor = e
        .iter()
        .find(|el| el.key.as_deref() == Some("view:Editor"))
        .expect("the Editor segment is mounted");
    let close = e
        .iter()
        .find(|el| el.label.as_deref() == Some("Close pane"))
        .expect("Close pane is mounted");
    assert!(
        editor.rect[0] + editor.rect[2] <= close.rect[0]
            || close.rect[0] + close.rect[2] <= editor.rect[0],
        "Editor {:?} overlaps Close pane {:?}",
        editor.rect,
        close.rect
    );
}

/// A pane holding `key`'s session with the terminal `terminal` feeds:
/// the attachment every visible pane owns.
fn attach(s: &mut State, key: &str, terminal: term::Terminal) {
    s.attachments.insert(
        key.to_string(),
        panes::Attachment::new(terminal, term::TERM_COLS, term::TERM_ROWS),
    );
}

#[test]
fn an_attached_terminal_is_drawn_by_the_poll_that_attaches_it() {
    // The terminal must not wait for a frame that nobody asked for:
    // the poll that attaches the session draws its grid.
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "shell", "/tmp");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
    let terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: b"hello\r\n".to_vec(),
    })
    .unwrap();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();

    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.update(|s, tx| {
        s.poll_terminals(tx);
    });
    let mut lines = 0;
    rt.update(|s, _| {
        lines = s
            .attachments
            .get(&pane_key)
            .map(|a| a.lines.len())
            .unwrap_or(0);
    });
    assert!(lines > 0, "the terminal drew its grid in the same poll");
}

#[test]
fn apply_theme_repaints_an_idle_terminal_without_a_resize() {
    // An attached terminal that has settled stays cached in the old
    // palette: only apply_theme's invalidation repaints it — no output,
    // no resize, no parser movement.
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "shell", "/tmp");
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: "\u{1b}[41mRED\u{1b}[0m\r\n".as_bytes().to_vec(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    s.apply_theme();
    let before = s.attachments[&key].lines.clone();
    assert!(!before.is_empty(), "the idle grid was drawn once");

    s.theme_choice = theme::Theme::Light;
    s.apply_theme();
    let att = &s.attachments[&key];
    assert_ne!(att.lines, before, "the cached rows took the new ink");
    assert_eq!(
        att.lines.len(),
        before.len(),
        "the same grid: no wrapped lines, no resize"
    );
    assert_eq!(att.term.size(), (att.cols, att.rows));
    assert_eq!(att.term.next_seq, 14, "the stream offsets did not move");
}

#[test]
fn the_terminal_grid_fits_the_pane() {
    // The grid follows the pane: a line that wrapped would make the
    // content taller than the viewport, and that is what made a
    // full-screen program shake.
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "shell", "/tmp");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: "x".repeat(400).into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();

    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    // The first layout measures the pane and resizes the grid; the
    // poll then draws the grid at its new size.
    rt.frame(1.0 / 60.0);

    // The rows are one grid, each row one cell line: nothing wraps.
    let (rows, _) = pane_rows(&rt, &pane_key);
    assert!(
        rows.iter().any(|(text, _)| text.starts_with("xxx")),
        "the terminal drew its grid"
    );
    let grid = grid_rect(&rt, &pane_key);
    let (height, widest) = (grid[3], grid[2]);

    // The grid took the pane's size, and the drawn grid fits inside
    // it — the pane never has to scroll, so the content never jumps.
    let mut cols = 0;
    let mut grid_rows = 0;
    rt.update(|s, _| {
        if let Some(att) = s.attachments.get(&pane_key) {
            cols = att.cols;
            grid_rows = att.rows;
        }
    });
    assert!(cols >= 20, "the grid took the pane's width: {cols}");
    assert!(
        grid_rows >= 4,
        "the grid took the pane's height: {grid_rows}"
    );
    let pane = 1512.0 - sidebar::DEFAULT_SIDEBAR_W - 8.0 - 2.0 * 8.0;
    assert!(
        widest <= pane,
        "the grid is wider than the pane: {widest} > {pane}"
    );
    assert!(
        height <= 814.0 - 48.0 - 41.0 - 40.0,
        "the grid is taller than the pane: {height}"
    );
}

#[test]
fn a_notice_is_shown_as_a_toast() {
    let mut s = State::new(test_handle());
    s.notice = Some("boom happened".into());
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    let shown = |rt: &Runtime<State>| {
        els(rt)
            .iter()
            .any(|e| e.text.as_deref() == Some("boom happened"))
    };
    assert!(shown(&rt), "the notice is on screen");
}

#[test]
fn the_notice_reports_the_time_left_before_it_closes() {
    let mut s = State::new(test_handle());
    assert_eq!(
        s.notice_remaining(0.0),
        None,
        "no toast, nothing to wait for"
    );
    s.notice = Some("boom".into());
    s.expire_notice(10.0);
    assert!((s.notice_remaining(10.0).unwrap() - 8.0).abs() < 1e-9);
    assert!((s.notice_remaining(15.0).unwrap() - 3.0).abs() < 1e-9);
}

#[test]
fn a_notice_closes_eight_seconds_after_it_was_set() {
    let mut s = State::new(test_handle());
    s.notice = Some("first".into());
    s.expire_notice(0.0);
    s.expire_notice(7.0);
    assert!(s.notice.is_some(), "still shown at 7 s");
    s.expire_notice(8.1);
    assert!(s.notice.is_none(), "closed past 8 s");
}

#[test]
fn a_newer_notice_restarts_the_eight_second_timer() {
    let mut s = State::new(test_handle());
    s.notice = Some("first".into());
    s.expire_notice(0.0);
    s.notice = Some("second".into());
    s.expire_notice(7.0);
    s.expire_notice(14.9);
    assert_eq!(s.notice.as_deref(), Some("second"), "alive until 15 s");
    s.expire_notice(15.0);
    assert!(s.notice.is_none(), "closed 8 s after the second notice");
}

#[test]
fn a_full_screen_redraw_does_not_move_the_grid() {
    // What an agent TUI does: rewrite every row of the screen. The
    // grid may change, but the rows must stay where they are — a
    // moving row is what the eye reads as shaking.
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "shell", "/tmp");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let (_ready_tx, ready_rx) = std::sync::mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: "x".repeat(400).into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);

    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    let grid_key = key.clone();
    let rows_of = |rt: &Runtime<State>| -> Vec<[f32; 4]> {
        pane_rows(rt, &grid_key)
            .0
            .into_iter()
            .filter(|(text, _)| text.starts_with("xxx"))
            .map(|(_, rect)| rect)
            .collect()
    };
    let before = rows_of(&rt);
    assert!(!before.is_empty(), "the terminal drew its grid");

    // The redraw: every row is rewritten, with the cursor jumping home.
    let mut redraw = String::from("\u{1b}[H");
    for line in 0..20 {
        redraw.push_str(&format!("\u{1b}[{};1Hxxx{line} {}", line, "y".repeat(120)));
    }
    tx.send(daemon::Output {
        seq: 1,
        data: redraw.into_bytes(),
    })
    .unwrap();
    rt.frame(1.0 / 60.0);
    // The repaint waits for the burst to settle.
    std::thread::sleep(std::time::Duration::from_millis(30));
    rt.frame(1.0 / 60.0);

    let after = rows_of(&rt);
    assert!(after.len() >= 2, "the redraw drew its rows");
    // The grid starts where it did: the redraw changed the content,
    // not the layout.
    assert_eq!(
        before.first().unwrap()[1],
        after.first().unwrap()[1],
        "the grid moved: {:?} -> {:?}",
        before.first().unwrap(),
        after.first().unwrap()
    );
    // And its rows sit on the line grid.
    let gap = after[1][1] - after[0][1];
    assert!(
        (gap - 16.0).abs() < 1.0,
        "the rows are not on the line grid: {gap}"
    );
}

#[test]
fn pickers_fit_duplicate_project_names_at_760() {
    let mut s = editor_scene();
    // Two registered projects sharing a name with deep canonical roots:
    // labels disambiguate by path and must not stretch the bar.
    s.editor.projects = vec![
        project(
            "p1",
            "web",
            "/Users/dev/work/clients/acme-corp/frontend/apps/web",
        ),
        project(
            "p2",
            "web",
            "/Users/dev/work/clients/globex-inc/backend/services/web",
        ),
    ];
    s.editor.project_id = Some("p1".into());
    let mut rt = Runtime::new(s, view, (760.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    let mut combos: Vec<_> = els(&rt)
        .into_iter()
        .filter(|e| e.role == "combobox")
        .collect();
    combos.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    assert_eq!(combos.len(), 2, "project + checkout pickers mounted");
    for c in &combos {
        assert!(c.rect[2] > 40.0, "picker collapsed: {:?}", c.rect);
        assert!(
            c.rect[0] >= 0.0 && c.rect[0] + c.rect[2] <= 760.0,
            "picker escapes viewport: {:?}",
            c.rect
        );
    }
    // The project picker's help keeps the full disambiguated identity.
    let help = combos[0].help.as_deref().unwrap_or_default();
    assert!(
        help.contains("acme-corp"),
        "project picker lost its path identity: {help:?}"
    );
    let add = els(&rt)
        .into_iter()
        .find(|e| e.label.as_deref() == Some("Add project"));
    assert!(add.is_none(), "Add project button is removed from header");
    assert_no_horizontal_overflow(&rt, 760.0);
}

#[test]
fn search_open_shows_results_in_aside_without_overflow() {
    let mut s = dirty_scene();
    s.editor.doc = Some({
        let file = GitViewFile {
            path: "src/a.rs".into(),
            kind: "text",
            text: Some("fn main() {}\n".into()),
            truncated: false,
            size: 12,
        };
        OpenDoc::new("src/a.rs", &file)
    });
    s.editor.files.search.open = true;
    s.editor.files.search.results = Some(GitViewSearch {
        matches: (1..=30)
            .map(|i| GitViewSearchMatch {
                path: format!("src/f{i}.rs"),
                line: i,
                text: "fn f() -> i32 { i }".into(),
                ..Default::default()
            })
            .collect(),
        truncated: false,
        ..Default::default()
    });
    let mut rt = Runtime::new(s, view, (760.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    let e = els(&rt);
    // Results live in the aside (desktop SplitPane parity): a match row
    // is mounted and the file tree is gone.
    assert!(
        e.iter()
            .any(|el| el.label.as_deref() == Some("src/f1.rs:1")),
        "search result row missing"
    );
    assert!(
        !e.iter()
            .any(|el| el.label.as_deref() == Some("TREE_ONLY.txt")),
        "file tree still mounted beside results"
    );
    assert_no_horizontal_overflow(&rt, 760.0);
    // The editor surface keeps usable width in the remaining space:
    // its `text_input` mounts below the toolbars (y > 150 at this
    // viewport) and must be wider than a sliver.
    let editor_fields: Vec<_> = els(&rt)
        .into_iter()
        .filter(|el| el.role == "textbox" && el.rect[1] > 150.0)
        .collect();
    assert!(
        editor_fields.iter().any(|el| el.rect[2] > 100.0),
        "editor surface collapsed: {editor_fields:?}"
    );
}

#[test]
fn guard_dialog_is_modal_with_inert_background() {
    let mut s = dirty_scene();
    s.editor.guard = Some(Guard {
        pending: PendingNav::SetSection(Section::History),
        doc_path: "src/a.rs".into(),
        queue: Vec::new(),
        quitting: false,
    });
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    let e = els(&rt);
    let dialog_idx = e
        .iter()
        .position(|el| el.role == "dialog")
        .expect("guard dialog mounted with dialog role");
    // Background controls are inert; the dialog's own controls are not.
    let tab_idx = e
        .iter()
        .position(|el| el.role == "tab")
        .expect("section tabs mounted");
    assert!(e[tab_idx].inert, "background tab not inert under modal");
    for label in ["Cancel", "Discard", "Save"] {
        // The doc bar also renders Save/Discard for the dirty draft —
        // pick the control INSIDE the dialog.
        let idx = e
            .iter()
            .enumerate()
            .find(|(i, el)| {
                (el.label.as_deref() == Some(label) || el.text.as_deref() == Some(label))
                    && inside_role(&e, *i, "dialog")
            })
            .map(|(i, _)| i)
            .unwrap_or_else(|| panic!("{label} button mounted in dialog"));
        assert!(!e[idx].inert, "{label} inert inside dialog");
    }
    let _ = dialog_idx;
}

#[test]
fn askpass_dialog_is_modal_with_the_passphrase_field() {
    let mut s = dirty_scene();
    let (answer, _answers) = std::sync::mpsc::sync_channel(1);
    s.askpass = Some(askpass::AskpassState::new(askpass::AskpassRequest {
        prompt: "Enter passphrase for key '/k': ".into(),
        answer,
    }));
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    let e = els(&rt);
    assert!(
        e.iter().any(|el| el.role == "dialog"),
        "askpass dialog mounted with dialog role"
    );
    for label in ["Cancel", "Unlock"] {
        let idx = e
            .iter()
            .enumerate()
            .find(|(i, el)| {
                (el.label.as_deref() == Some(label) || el.text.as_deref() == Some(label))
                    && inside_role(&e, *i, "dialog")
            })
            .map(|(i, _)| i)
            .unwrap_or_else(|| panic!("{label} button mounted in dialog"));
        assert!(!e[idx].inert, "{label} inert inside dialog");
    }
    let tab_idx = e
        .iter()
        .position(|el| el.role == "tab")
        .expect("section tabs mounted");
    assert!(e[tab_idx].inert, "background tab not inert under askpass");
    assert!(shortcut_owned(&rt.state));
}

#[test]
fn askpass_submit_and_cancel_answer_the_push() {
    let mut s = dirty_scene();
    let (answer, answers) = std::sync::mpsc::sync_channel(1);
    s.askpass = Some(askpass::AskpassState::new(askpass::AskpassRequest {
        prompt: "Enter passphrase for key '/k': ".into(),
        answer,
    }));
    s.askpass.as_mut().unwrap().input.text = "secret".into();
    askpass::submit(&mut s);
    assert_eq!(answers.recv().unwrap(), Some("secret".into()));
    assert!(s.askpass.is_none(), "submit cleared the prompt");

    let (answer, answers) = std::sync::mpsc::sync_channel(1);
    s.askpass = Some(askpass::AskpassState::new(askpass::AskpassRequest {
        prompt: "Enter passphrase for key '/k': ".into(),
        answer,
    }));
    askpass::cancel(&mut s);
    assert_eq!(answers.recv().unwrap(), None);
    assert!(s.askpass.is_none(), "cancel cleared the prompt");

    let (answer, _answers) = std::sync::mpsc::sync_channel(1);
    s.askpass = Some(askpass::AskpassState::new(askpass::AskpassRequest {
        prompt: "Enter passphrase for key '/k': ".into(),
        answer,
    }));
    s.apply_reply(backend::Reply {
        req: backend::Req::Push,
        generation: 0,
        checkout_key: None,
        result: Err("Push timed out".into()),
    });
    assert!(s.askpass.is_none(), "a Push reply cleared the prompt");
}

#[test]
fn escape_cancels_guard_keeping_doc_identity_and_text() {
    let mut s = dirty_scene();
    s.editor.guard = Some(Guard {
        pending: PendingNav::SetSection(Section::History),
        doc_path: "src/a.rs".into(),
        queue: Vec::new(),
        quitting: false,
    });
    let before_text = s.editor.doc.as_ref().unwrap().code.edit.text.clone();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(rt.state.editor.guard.is_some());

    press(&mut rt, Key::Escape);
    assert!(rt.state.editor.guard.is_none(), "Escape dismissed guard");
    let doc = rt.state.editor.doc.as_ref().expect("doc retained");
    assert!(doc.dirty(), "draft must stay dirty after Cancel");
    assert_eq!(doc.code.edit.text, before_text, "buffer untouched");
    assert_eq!(doc.path, "src/a.rs");
    // Identity + pending navigation all preserved: Cancel drops the
    // pending SetSection, keeps project/checkout/section as they were.
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout.as_deref(),
        Some(std::path::Path::new("/tmp/goko-view-qa"))
    );
    assert_eq!(rt.state.editor.section, Section::Files);
}

#[test]
fn tab_focus_stays_trapped_inside_guard_dialog() {
    let mut s = dirty_scene();
    s.editor.guard = Some(Guard {
        pending: PendingNav::SetSection(Section::History),
        doc_path: "src/a.rs".into(),
        queue: Vec::new(),
        quitting: false,
    });
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.set_tab_visits_controls(true);
    rt.frame(0.0);

    // Walk Tab around the dialog; focus must never land on inert
    // background chrome.
    for _ in 0..8 {
        press(&mut rt, Key::Tab);
        let e = els(&rt);
        if let Some(fidx) = e.iter().position(|el| el.focused) {
            assert!(
                inside_role(&e, fidx, "dialog"),
                "Tab escaped the guard dialog to {:?}",
                e[fidx].label
            );
        }
    }
}

#[test]
fn section_tabs_report_selected_state() {
    let s = editor_scene();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    // The workspace tab strip also uses role="tab" — section tabs are
    // keyed `section:<label>`.
    let tabs: Vec<_> = els(&rt)
        .into_iter()
        .filter(|e| e.role == "tab" && e.key.as_deref().is_some_and(|k| k.starts_with("section:")))
        .collect();
    assert_eq!(tabs.len(), 5, "five section tabs mounted");
    let selected: Vec<_> = tabs.iter().filter(|t| t.item_selected).collect();
    assert_eq!(selected.len(), 1, "exactly one tab selected");
    assert_eq!(selected[0].label.as_deref(), Some("Files"));
    for t in &tabs {
        assert_eq!(
            t.item_selected,
            t.label.as_deref() == Some("Files"),
            "tab {:?} selected state wrong",
            t.label
        );
    }
}

/// Doc bar at the narrow 760px viewport with a long path, a dirty
/// draft (Save/Discard live), staged change data (Show changes) and a
/// save error (Reload from disk): every control stays mounted inside
/// the window — the path label truncates instead of pushing buttons
/// off-screen.
#[test]
fn doc_bar_controls_fit_long_path_at_760() {
    let mut s = editor_scene();
    let long_path = "src/deeply/nested/directory/structure/with/a/very/long/file/name.rs";
    let file = GitViewFile {
        path: long_path.into(),
        kind: "text",
        text: Some("fn main() {}\n".into()),
        truncated: false,
        size: 12,
    };
    let mut doc = OpenDoc::new(long_path, &file);
    doc.code.edit.text.push_str("// unsaved edit\n");
    doc.save_error = Some("disk conflict".into());
    s.editor.doc = Some(doc);
    s.editor.changes.data = Some(app_core::git_view::GitViewChanges {
        branch: Some("main".into()),
        head: "abc1234".into(),
        conflicts: vec![],
        staged: vec![app_core::git_view::StatusEntry {
            path: long_path.into(),
            orig_path: None,
            status: "modified",
            added: None,
            removed: None,
        }],
        unstaged: vec![],
        untracked: vec![],
        ahead: None,
        operation: None,
        merge_message: None,
    });
    s.editor.changes.checkout = s.editor.checkout_key.clone();

    let mut rt = Runtime::new(s, view, (760.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let labels: Vec<String> = els(&rt).into_iter().filter_map(|e| e.label).collect();
    for want in ["Save", "Discard", "Show changes", "Reload from disk"] {
        assert!(
            labels.iter().any(|l| l == want),
            "missing {want}: {labels:?}"
        );
    }
    assert_no_horizontal_overflow(&rt, 760.0);
}

// -- sidebar → editor identity -------------------------------------------

/// Two registered projects as the backend's Projects reply leaves them,
/// each with its own loaded worktree list — p1 has two linked
/// worktrees, p2 has one. Terminal view, nothing committed yet.
fn sidebar_scene() -> State {
    let mut s = State::new(test_handle());
    s.editor.projects = vec![
        project("p1", "web", "/work/a/web"),
        project("p2", "api", "/work/b/api"),
    ];
    let lists = [
        (
            "p1",
            vec![
                wt("web", "/work/a/web", true),
                wt("feat-a", "/work/a/feat-a", false),
                wt("feat-b", "/work/a/feat-b", false),
            ],
        ),
        (
            "p2",
            vec![
                wt("api", "/work/b/api", true),
                wt("fix", "/work/b/fix", false),
            ],
        ),
    ];
    for (pid, worktrees) in lists {
        s.editor.sidebar_worktrees.insert(
            pid.to_string(),
            crate::editor::state::SidebarWorktrees {
                list: Some(WorktreeList {
                    repo: true,
                    worktrees,
                }),
                loading: false,
                error: None,
            },
        );
    }
    s
}

/// Editor already committed to p1's root checkout — the "already in
/// Editor" starting point for in-editor sidebar switches.
fn sidebar_editor_scene() -> State {
    let mut s = sidebar_scene();
    s.view = View::Editor;
    s.editor.project_id = Some("p1".into());
    s.editor.checkout = Some(PathBuf::from("/work/a/web"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p1",
        &PathBuf::from("/work/a/web"),
    ));
    s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
    s
}

fn click_key(rt: &mut Runtime<State>, key: &str) {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("element {key} mounted"));
    let (x, y) = (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn sidebar_lists_real_projects_and_sessions_without_metadata_stay_unassigned() {
    let mut s = sidebar_scene();
    // A daemon session with no stored metadata row: it belongs to no
    // registered project, so it renders under Unassigned.
    seed_session(&mut s, "fix-auth-flow", "/work/a/web");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let e = els(&rt);
    for key in [
        "sidebar-project:p1",
        "sidebar-project:p2",
        "sidebar-worktree:p1:0",
        "sidebar-worktree:p1:1",
        "sidebar-worktree:p2:0",
        "sidebar-unassigned",
    ] {
        assert!(
            e.iter().any(|el| el.key.as_deref() == Some(key)),
            "missing {key}"
        );
    }
    // Unregistered project ids never become sidebar rows — they are not
    // registered projects, so nothing may select them as identity.
    for mock in ["proj-goko", "proj-notes"] {
        assert!(
            !e.iter()
                .any(|el| el.key.as_deref() == Some(&format!("sidebar-project:{mock}"))),
            "mock project {mock} leaked into the sidebar"
        );
    }
    // The session renders under Unassigned, never nested under a real
    // project — the honest terminal/session boundary.
    let texts: Vec<&str> = e
        .iter()
        .filter_map(|el| el.text.as_deref().or(el.label.as_deref()))
        .collect();
    assert!(texts.iter().any(|t| t.contains("fix-auth-flow")));
    assert!(texts.contains(&"Unassigned"));
}

/// Click the sidebar row of the session titled `title`.
fn click_session_row(rt: &mut Runtime<State>, title: &str) {
    let row = els(rt)
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.contains(title)) && e.rect[0] < 330.0)
        .unwrap_or_else(|| panic!("session row {title} mounted"));
    let (x, y) = (row.rect[0] + 10.0, row.rect[1] + row.rect[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn a_session_row_opens_its_terminal_from_the_editor_and_from_settings() {
    for start in [View::Terminal, View::Editor, View::Settings] {
        let mut s = sidebar_scene();
        let first = seed_session(&mut s, "first-agent", "/work/a/web");
        let second = seed_session(&mut s, "second-agent", "/work/a/web");
        s.focus_session_tab(&first);
        s.focus_session_tab(&second);
        s.view = start;
        let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click_session_row(&mut rt, "first-agent");
        assert_eq!(rt.state.view, View::Terminal, "from {start:?}");
        assert_eq!(rt.state.selected_session.as_deref(), Some(first.as_str()));
        assert_eq!(
            rt.state.focused_session_key().as_deref(),
            Some(first.as_str()),
            "the clicked session's pane is the active one, from {start:?}"
        );
    }
}

#[test]
fn a_tab_pill_opens_its_terminal_from_the_editor() {
    let mut s = sidebar_scene();
    let first = seed_session(&mut s, "first-agent", "/work/a/web");
    let second = seed_session(&mut s, "second-agent", "/work/a/web");
    s.focus_session_tab(&first);
    s.focus_session_tab(&second);
    s.view = View::Editor;
    let tab = s.open_tabs[0].id.clone();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, &format!("tab:{tab}"));
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(rt.state.active_tab, 0);
}

#[test]
fn returning_to_the_editor_after_a_terminal_tab_remembers_the_previous_file() {
    let mut s = sidebar_scene();
    s.view = View::Editor;
    s.editor.project_id = Some("p1".into());
    s.editor.checkout = Some(PathBuf::from("/work/a/web"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p1",
        &PathBuf::from("/work/a/web"),
    ));
    s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
    let file = GitViewFile {
        path: "src/a.rs".into(),
        kind: "text",
        text: Some("fn main() {}\n".into()),
        truncated: false,
        size: 12,
    };
    let mut doc = OpenDoc::new("src/a.rs", &file);
    doc.code.find.open_panel();
    doc.code.find.set_query("main");
    doc.code.find.refresh(&doc.code.edit.text);
    assert!(doc.code.find.open);
    assert!(!doc.code.find.matches.is_empty());
    s.editor.doc = Some(doc);
    s.editor.tabs.order.push("src/a.rs".into());
    // A terminal in another worktree of the same project now determines
    // the Editor checkout; the previous clean tab belongs to the old root.
    let key = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    s.focus_session_tab(&key);
    assert_eq!(s.focused_session_key().as_deref(), Some(key.as_str()));
    assert_eq!(
        s.session_workspace(s.session_by_key(&key).expect("session")),
        crate::data::checkout_key("p1", "/work/a/feat-a")
    );
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let tab = rt.state.open_tabs[0].id.clone();
    click_key(&mut rt, &format!("tab:{tab}"));
    assert_eq!(rt.state.view, View::Terminal);
    click_key(&mut rt, "view:Editor");
    assert_eq!(rt.state.view, View::Editor);
    assert!(
        rt.state.editor.doc.is_none(),
        "old checkout's doc stays out of the new one"
    );
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/feat-a")),
        "the focused terminal checkout must win"
    );
    let root = crate::editor::state::checkout_key("p1", &PathBuf::from("/work/a/web"));
    assert_eq!(
        rt.state.editor.session.doc.checkouts[&root].tabs,
        vec!["src/a.rs"]
    );
    assert_eq!(
        rt.state.editor.session.doc.checkouts[&root]
            .active
            .as_deref(),
        Some("src/a.rs")
    );
}

#[test]
fn editor_button_from_terminal_enters_the_focused_checkout() {
    let mut s = sidebar_scene();
    s.editor.projects[1].project.workspace_id = "other-workspace".into();
    s.editor.project_id = Some("p2".into());
    s.editor.checkout = Some(PathBuf::from("/work/b/api"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p2",
        &PathBuf::from("/work/b/api"),
    ));
    let key = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    s.focus_session_tab(&key);
    assert_eq!(s.focused_session_key().as_deref(), Some(key.as_str()));
    assert_eq!(
        s.session_workspace(s.session_by_key(&key).expect("session")),
        crate::data::checkout_key("p1", "/work/a/feat-a")
    );
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "view:Editor");
    assert_eq!(rt.state.view, View::Editor);
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/feat-a"))
    );
}

#[test]
fn editor_from_other_project_waits_for_dirty_draft_decision() {
    let mut s = sidebar_scene();
    s.editor.projects[1].project.workspace_id = "other-workspace".into();
    s.editor.project_id = Some("p2".into());
    s.editor.checkout = Some(PathBuf::from("/work/b/api"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p2",
        &PathBuf::from("/work/b/api"),
    ));
    s.editor.doc = Some(dirty_doc());
    s.editor.tabs.order.push("src/a.rs".into());
    let key = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    s.focus_session_tab(&key);
    let mut tx = rune::Tx::default();
    crate::editor::navigation::navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
    assert_eq!(s.view, View::Terminal);
    assert!(s.editor.guard.is_some());
    assert!(s.editor.doc.as_ref().unwrap().dirty());
    crate::editor::navigation::resolve_guard(
        &mut s,
        crate::editor::navigation::GuardAction::Cancel,
        &mut tx,
    );
    assert_eq!(s.view, View::Terminal);
    assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
    assert!(s.editor.doc.as_ref().unwrap().dirty());
    crate::editor::navigation::navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
    let other = seed_session_in(&mut s, "/work/a/feat-b", Some("p1"));
    s.focus_session_tab(&other);
    crate::editor::navigation::resolve_guard(
        &mut s,
        crate::editor::navigation::GuardAction::Discard,
        &mut tx,
    );
    assert_eq!(s.view, View::Editor);
    assert_eq!(s.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        s.editor.checkout.as_deref(),
        Some(std::path::Path::new("/work/a/feat-a")),
        "the pending guard keeps the original pane's target"
    );
    let previous = crate::editor::state::checkout_key("p2", &PathBuf::from("/work/b/api"));
    assert_eq!(
        s.editor.session.doc.checkouts[&previous].tabs,
        vec!["src/a.rs"]
    );
}

#[test]
fn editor_entry_waits_for_worktrees_and_uses_the_captured_terminal() {
    let mut s = sidebar_scene();
    s.editor.projects[1].project.workspace_id = "other-workspace".into();
    s.editor.project_id = Some("p2".into());
    s.editor.checkout = Some(PathBuf::from("/work/b/api"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p2",
        &PathBuf::from("/work/b/api"),
    ));
    s.editor.sidebar_worktrees.get_mut("p1").unwrap().list = None;
    let selected = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    s.focus_session_tab(&selected);
    let (backend, jobs) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut tx = rune::Tx::default();
    crate::editor::navigation::navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
    assert_eq!(
        s.view,
        View::Terminal,
        "do not open the project's root early"
    );
    assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
    assert!(
        matches!(jobs.try_recv().unwrap().req, crate::editor::backend::Req::Worktrees(ref pid) if pid == "p1")
    );
    assert_eq!(
        s.editor.session.pending_terminal.as_ref().unwrap().cwd,
        "/work/a/feat-a"
    );
    let other = seed_session_in(&mut s, "/work/a/feat-b", Some("p1"));
    s.focus_session_tab(&other);
    s.apply_reply(crate::editor::backend::Reply {
        req: crate::editor::backend::Req::Worktrees("p1".into()),
        checkout_key: None,
        generation: 0,
        result: Ok(crate::editor::backend::ReplyData::Worktrees(WorktreeList {
            repo: true,
            worktrees: vec![
                wt("web", "/work/a/web", true),
                wt("feat-a", "/work/a/feat-a", false),
                wt("feat-b", "/work/a/feat-b", false),
            ],
        })),
    });
    assert!(crate::editor::session::try_terminal_entry(&mut s, &mut tx));
    assert_eq!(s.view, View::Editor);
    assert_eq!(
        s.editor.checkout.as_deref(),
        Some(std::path::Path::new("/work/a/feat-a"))
    );
}

#[test]
fn editor_entry_with_unregistered_target_keeps_previous_checkout_and_warns() {
    let mut s = sidebar_scene();
    s.editor.projects[1].project.workspace_id = "other-workspace".into();
    s.editor.project_id = Some("p2".into());
    s.editor.checkout = Some(PathBuf::from("/work/b/api"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p2",
        &PathBuf::from("/work/b/api"),
    ));
    let key = seed_session_in(&mut s, "/work/a/vanished", Some("p1"));
    s.focus_session_tab(&key);
    let mut tx = rune::Tx::default();
    crate::editor::navigation::navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
    assert_eq!(s.view, View::Editor);
    assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
    assert_eq!(
        s.editor.checkout.as_deref(),
        Some(std::path::Path::new("/work/b/api"))
    );
    assert!(
        s.notice
            .as_deref()
            .is_some_and(|text| text.contains("no longer registered"))
    );
}

#[test]
fn vanished_checkout_while_guard_is_open_cannot_discard_previous_draft() {
    let mut s = sidebar_scene();
    s.editor.projects[1].project.workspace_id = "other-workspace".into();
    s.editor.project_id = Some("p2".into());
    s.editor.checkout = Some(PathBuf::from("/work/b/api"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p2",
        &PathBuf::from("/work/b/api"),
    ));
    s.editor.doc = Some(dirty_doc());
    s.editor.tabs.order.push("src/a.rs".into());
    let key = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    s.focus_session_tab(&key);
    let mut tx = rune::Tx::default();
    crate::editor::navigation::navigate(&mut s, PendingNav::SetView(View::Editor), &mut tx);
    assert!(s.editor.guard.is_some());
    let other = seed_session_in(&mut s, "/work/a/feat-b", Some("p1"));
    s.focus_session_tab(&other);
    s.editor
        .sidebar_worktrees
        .get_mut("p1")
        .unwrap()
        .list
        .as_mut()
        .unwrap()
        .worktrees
        .retain(|wt| wt.path != "/work/a/feat-a");
    crate::editor::navigation::resolve_guard(
        &mut s,
        crate::editor::navigation::GuardAction::Discard,
        &mut tx,
    );
    assert_eq!(s.view, View::Terminal);
    assert_eq!(s.editor.project_id.as_deref(), Some("p2"));
    assert!(s.editor.doc.as_ref().unwrap().dirty());
    assert!(
        s.notice
            .as_deref()
            .is_some_and(|text| text.contains("no longer registered"))
    );
}

/// Open `path` as the active document with `text` through the real
/// `Req::File` reply shape, using a channel backend so no worker answers.
fn open_doc_with_text(rt: &mut Runtime<State>, path: &str, text: &str) {
    rt.update(|s, _| {
        crate::editor::files::request_doc_load(s, path, None);
        let (token, _) = s.editor.doc_load.clone().expect("file load armed");
        s.editor.apply_reply(crate::editor::backend::Reply {
            req: crate::editor::backend::Req::File {
                path: path.into(),
                token,
                line: None,
            },
            generation: 0,
            checkout_key: s.editor.checkout_key.clone(),
            result: Ok(crate::editor::backend::ReplyData::File(GitViewFile {
                path: path.into(),
                kind: "text",
                text: Some(text.into()),
                truncated: false,
                size: text.len() as u64,
            })),
        });
    });
    rt.frame(1.0 / 60.0);
}

#[test]
fn switching_tabs_restores_each_documents_scroll_offset() {
    let mut s = editor_scene();
    let (backend, _jobs) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let long = "line\n".repeat(300);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    open_doc_with_text(&mut rt, "src/a.rs", &long);

    let key = rt.state.editor.doc.as_ref().unwrap().code.scroll_key();
    let viewport = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()))
        .expect("the code viewport mounts");
    rt.wheel(viewport.rect[0] + 50.0, viewport.rect[1] + 100.0, -600.0);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let a_scroll = rt.state.editor.doc.as_ref().unwrap().code.scroll_offset()[1];
    assert!(a_scroll > 0.0, "the first document scrolled");

    // A different file opens at its own top, not the previous offset.
    open_doc_with_text(&mut rt, "src/b.rs", &long);
    assert_eq!(
        rt.state.editor.doc.as_ref().unwrap().code.scroll_offset()[1],
        0.0,
        "the new document inherited the old scroll offset"
    );

    // Switching back returns the first tab to where it was left.
    rt.update(|s, tx| {
        crate::editor::navigation::navigate(
            s,
            PendingNav::SwitchTab {
                path: "src/a.rs".into(),
            },
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    let restored = rt.state.editor.doc.as_ref().unwrap().code.scroll_offset()[1];
    assert!(
        (restored - a_scroll).abs() < 0.5,
        "the parked tab's scroll returned: expected {a_scroll}, got {restored}"
    );
}

#[test]
fn a_session_row_click_in_the_editor_respects_the_draft_guard() {
    let mut s = sidebar_scene();
    let key = seed_session(&mut s, "agent-one", "/work/a/web");
    s.focus_session_tab(&key);
    s.view = View::Editor;
    s.editor.doc = Some(editor::draft::OpenDoc::new(
        "a.txt",
        &app_core::git_view::GitViewFile {
            path: "a.txt".into(),
            kind: "text",
            text: Some("x".into()),
            truncated: false,
            size: 1,
        },
    ));
    s.editor.doc.as_mut().unwrap().code.edit.text = "edited".into();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_session_row(&mut rt, "agent-one");
    assert_eq!(rt.state.view, View::Editor, "an unsaved draft asks first");
    assert!(rt.state.editor.guard.is_some(), "the guard dialog is up");
    assert_eq!(rt.state.selected_session.as_deref(), Some(key.as_str()));
}

#[test]
fn sidebar_project_row_activates_real_checkout_then_editor_opens_it() {
    let s = sidebar_scene();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    // The original bug: pick a real project in the sidebar, then open
    // the Editor — the SAME project+checkout must activate.
    click_key(&mut rt, "sidebar-project:p1");
    assert_eq!(rt.state.view, View::Terminal, "selection alone stays put");
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/web")),
        "root row selects the registered project root"
    );
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p1", "/work/a/web").as_str())
    );
    click_key(&mut rt, "view:Editor");
    assert_eq!(rt.state.view, View::Editor);
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/web")),
        "Editor activated the sidebar's committed checkout"
    );
}

#[test]
fn sidebar_worktree_row_selects_exact_checkout_while_in_editor() {
    let mut rt = Runtime::new(
        sidebar_editor_scene(),
        view,
        (1100.0, 700.0),
        Env::new(true, 2.0),
    );
    rt.frame(0.0);
    // Already in Editor on p1's root: a worktree row press must move
    // project+checkout identity to that exact registered path.
    click_key(&mut rt, "sidebar-worktree:p1:1"); // feat-b
    assert_eq!(rt.state.view, View::Editor);
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/feat-b"))
    );
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p1", "/work/a/feat-b").as_str())
    );
    // A different project's worktree row switches project AND checkout.
    click_key(&mut rt, "sidebar-worktree:p2:0"); // fix
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p2"));
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from("/work/b/fix")));
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p2", "/work/b/fix").as_str())
    );
}

#[test]
fn sidebar_select_with_dirty_doc_guard_discard_commits() {
    let mut s = sidebar_editor_scene();
    s.editor.doc = Some(dirty_doc());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-project:p2");
    // The guard held: NOTHING moved — project, checkout, workspace
    // highlight and the dirty draft all still belong to p1.
    assert!(rt.state.editor.guard.is_some());
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p1", "/work/a/web").as_str())
    );
    assert!(rt.state.editor.doc.as_ref().unwrap().dirty());
    // Resolve the guard the way the dialog's Discard button does —
    // Runtime's headless hit-test does not deliver presses inside
    // modal layers, so the state-level path is the honest check.
    rt.update(|s, tx| {
        crate::editor::navigation::resolve_guard(s, GuardAction::Discard, tx);
    });
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p2"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/b/api")),
        "Discard applied the pending sidebar selection"
    );
    assert!(rt.state.editor.doc.is_none());
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p2", "/work/b/api").as_str())
    );
}

#[test]
fn sidebar_select_with_dirty_doc_guard_cancel_restores_everything() {
    let mut s = sidebar_editor_scene();
    s.editor.doc = Some(dirty_doc());
    let before_text = s.editor.doc.as_ref().unwrap().code.edit.text.clone();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-worktree:p2:0"); // fix
    assert!(rt.state.editor.guard.is_some());
    rt.update(|s, tx| {
        crate::editor::navigation::resolve_guard(s, GuardAction::Cancel, tx);
    });
    assert!(rt.state.editor.guard.is_none(), "Cancel resolved the guard");
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from("/work/a/web")));
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p1", "/work/a/web").as_str()),
        "Cancel restored the previous visible workspace identity"
    );
    let doc = rt.state.editor.doc.as_ref().expect("draft retained");
    assert!(doc.dirty());
    assert_eq!(doc.code.edit.text, before_text, "buffer untouched");
}

#[test]
fn sidebar_status_rows_cover_loading_error_and_empty() {
    // Fresh State::new: no projects yet, no load in flight — the honest
    // empty state, never a fabricated row.
    let s = State::new(test_handle());
    assert!(s.active_workspace.is_none());
    assert!(s.editor.project_id.is_none());
    assert!(s.editor.checkout.is_none());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let texts: Vec<String> = els(&rt)
        .iter()
        .filter_map(|e| e.text.clone().or_else(|| e.label.clone()))
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("No projects registered")),
        "empty state missing: {texts:?}"
    );

    // Initial async load in flight → loading row. Mutations go through
    // `update` so the next frame knows the view reads changed state.
    rt.update(|s, _| s.editor.projects_loading = true);
    rt.frame(0.0);
    let texts: Vec<String> = els(&rt)
        .iter()
        .filter_map(|e| e.text.clone().or_else(|| e.label.clone()))
        .collect();
    assert!(texts.iter().any(|t| t.contains("Loading projects")));

    // Registry error with no projects → the error itself, in danger tone.
    rt.update(|s, _| {
        s.editor.projects_loading = false;
        s.editor.projects_error = Some("goko.db is locked".into());
    });
    rt.frame(0.0);
    let texts: Vec<String> = els(&rt).iter().filter_map(|e| e.text.clone()).collect();
    assert!(texts.iter().any(|t| t.contains("goko.db is locked")));

    // A per-project worktree failure renders under ITS row only.
    rt.update(|s, _| *s = sidebar_scene());
    rt.update(|s, _| {
        let entry = s
            .editor
            .sidebar_worktrees
            .get_mut("p2")
            .expect("p2 worktrees seeded");
        entry.error = Some("not a git repository".into());
        entry.list = None;
    });
    rt.frame(0.0);
    let texts: Vec<String> = els(&rt).iter().filter_map(|e| e.text.clone()).collect();
    assert!(texts.iter().any(|t| t.contains("not a git repository")));
    // p1's rows are untouched.
    assert!(
        els(&rt)
            .iter()
            .any(|el| el.key.as_deref() == Some("sidebar-worktree:p1:0"))
    );
}

fn workspace(id: &str, name: &str) -> app_core::store::Workspace {
    app_core::store::Workspace {
        id: id.into(),
        name: name.into(),
        created_at: 0,
    }
}

/// Two workspaces with p1 in "Work" and p2 in Default, "Work" selected.
fn two_workspace_scene() -> State {
    let mut s = sidebar_scene();
    s.workspaces = vec![
        workspace(app_core::store::DEFAULT_WORKSPACE_ID, "Default"),
        workspace("w1", "Work"),
    ];
    s.editor.projects[0].project.workspace_id = "w1".into();
    s.selected_workspace = Some("w1".into());
    s
}

/// A shell session with `title` and `project_id`, then the daemon's update
/// reporting its shell in `cd_to`. Returns the session key.
fn session_that_cds(
    s: &mut State,
    title: &str,
    project_id: Option<&str>,
    from: &str,
    cd_to: &str,
) -> String {
    let mut info = protocol::session::SessionInfo {
        id: protocol::session::SessionId::new(),
        title: String::new(),
        argv: vec!["/bin/zsh".into()],
        cwd: from.into(),
        state: protocol::session::SessionState::Running,
        pid: None,
        exit_code: None,
        error: None,
        started_at: 0,
        ended_at: None,
    };
    let key = crate::data::SessionInfo::key(info.id);
    s.session_metas.insert(
        key.clone(),
        app_core::store::SessionMeta {
            session_id: key.clone(),
            project_id: project_id.map(Into::into),
            agent: "shell".into(),
            argv: info.argv.clone(),
            cwd: from.into(),
            title: title.into(),
            created_at: 0,
            workspace_id: None,
        },
    );
    s.upsert_session(info.clone());
    info.cwd = cd_to.into();
    s.upsert_session(info);
    key
}

/// The flow from a new workspace: its `+` → Shell runs a terminal that
/// belongs to it, so its row and tab show there — even with the editor's
/// project still in Default — while Default's own loose terminal does not.
/// Removing a workspace closes what runs in it — its projects' sessions
/// and its own terminals — and nothing else.
#[test]
fn removing_a_workspace_closes_its_sessions() {
    let mut s = two_workspace_scene();
    let in_project = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let loose_here = seed_session_in(&mut s, "/tmp", None);
    let loose_default = seed_session_in(&mut s, "/tmp", None);
    let other_project = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    let meta = s.session_metas.get_mut(loose_here.as_str()).unwrap();
    meta.workspace_id = Some("w1".into());
    let meta = meta.clone();
    s.data
        .sessions
        .iter_mut()
        .find(|v| v.info.id == loose_here)
        .unwrap()
        .meta = Some(meta);
    for key in [&in_project, &loose_here, &loose_default, &other_project] {
        s.place_session(key, key, panes::Placement::Tab);
    }

    s.apply_reply(reply(
        Req::RemoveWorkspace { id: "w1".into() },
        Ok(ReplyData::Workspaces(vec![workspace(
            app_core::store::DEFAULT_WORKSPACE_ID,
            "Default",
        )])),
    ));

    let closing = |key: &str| {
        s.open_tabs.iter().any(|tab| {
            panes::collect_panes(&tab.layout)
                .iter()
                .any(|pane| pane.session == key && pane.closing_at.is_some())
        })
    };
    assert!(closing(&in_project), "Work's project session closes");
    assert!(closing(&loose_here), "Work's own terminal closes");
    assert!(!closing(&loose_default), "Default's terminal keeps running");
    assert!(
        !closing(&other_project),
        "Default's project session keeps running"
    );
}

#[test]
fn a_new_workspaces_shell_shows_its_row_and_tab_there() {
    let mut s = sidebar_scene();
    s.workspaces = vec![
        workspace(app_core::store::DEFAULT_WORKSPACE_ID, "Default"),
        workspace("w2", ""),
    ];
    editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
    let home = seed_session_in(&mut s, "/tmp", None);
    let mine = seed_session_in(&mut s, "/tmp", None);
    for (key, title, workspace_id) in [
        (&home, "default-shell", None),
        (&mine, "brave-meadow", Some("w2")),
    ] {
        let meta = s.session_metas.get_mut(key.as_str()).unwrap();
        meta.title = title.into();
        meta.workspace_id = workspace_id.map(Into::into);
        let meta = meta.clone();
        let view = s
            .data
            .sessions
            .iter_mut()
            .find(|v| &v.info.id == key)
            .unwrap();
        view.info.title = title.into();
        view.meta = Some(meta);
        s.place_session(key, title, panes::Placement::Tab);
    }
    s.selected_workspace = Some("w2".into());
    let rt = key_runtime(s);
    let live = els(&rt)
        .into_iter()
        .filter(|el| !el.exiting)
        .collect::<Vec<_>>();
    let shown = |text: &str| live.iter().any(|el| el.text.as_deref() == Some(text));
    assert!(shown("New workspace"), "the unnamed workspace's label");
    assert!(shown("brave-meadow"), "its shell has a row");
    assert!(
        !shown("default-shell"),
        "Default's loose terminal stays in Default"
    );
    let tabs: Vec<_> = live
        .iter()
        .filter(|el| el.key.as_deref().is_some_and(|key| key.starts_with("tab:")))
        .filter_map(|el| el.label.clone())
        .collect();
    assert_eq!(tabs, vec!["brave-meadow".to_string()], "only its tab shows");
}

#[test]
fn a_project_session_stays_in_its_project_when_its_shell_cds_elsewhere() {
    let mut s = sidebar_scene();
    s.editor.project_id = Some("p1".into());
    let key = session_that_cds(&mut s, "web", Some("p1"), "/work/a/web", "/work/b/api");
    let meta = s.session_metas.get(&key).expect("meta");
    assert_eq!(meta.project_id.as_deref(), Some("p1"), "not moved to p2");
    assert_eq!(meta.title, "web", "a chosen title is kept");
}

#[test]
fn an_unassigned_shell_joins_the_registered_project_it_cds_into() {
    let mut s = sidebar_scene();
    // `/work/b/fix` is p2's linked worktree, not its root.
    let key = session_that_cds(&mut s, "brave-meadow", None, "/tmp", "/work/b/fix");
    let meta = s.session_metas.get(&key).expect("meta");
    assert_eq!(meta.project_id.as_deref(), Some("p2"));
    assert_eq!(meta.title, "api", "the generated name takes the project's");
    let view = s.data.sessions.iter().find(|v| v.info.id == key).unwrap();
    assert_eq!(
        view.meta.as_ref().and_then(|m| m.project_id.as_deref()),
        Some("p2"),
        "the sidebar's row joins p2 on this update, not the next one"
    );
    assert!(
        s.auto_project_roots.is_empty(),
        "a registered project is never re-added"
    );
}

#[test]
fn the_sidebar_shows_only_the_selected_workspaces_projects() {
    let mut s = two_workspace_scene();
    seed_session(&mut s, "fix-auth-flow", "/work/a/web");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let e = els(&rt);
    assert!(
        e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-project:p1"))
    );
    assert!(
        !e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-project:p2")),
        "the other workspace's project is hidden"
    );
    assert!(
        !e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-unassigned")),
        "Unassigned is Default-only"
    );
    let texts: Vec<String> = e.iter().filter_map(|el| el.text.clone()).collect();
    assert!(
        !texts.iter().any(|t| t.contains("fix-auth-flow")),
        "an unassigned session stays out of a named workspace"
    );

    rt.update(|s, _| s.select_workspace(app_core::store::DEFAULT_WORKSPACE_ID));
    rt.frame(1.0 / 60.0);
    let e = els(&rt);
    assert!(
        e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-project:p2"))
    );
    assert!(
        !e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-project:p1") && !el.exiting),
        "the Work group's project is gone from the live tree"
    );
    assert!(
        e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-unassigned"))
    );
    let texts: Vec<String> = e.iter().filter_map(|el| el.text.clone()).collect();
    assert!(texts.iter().any(|t| t.contains("fix-auth-flow")));
}

/// A daemon session attached to `project_id` (None: Unassigned), with
/// its stored metadata row, so the sidebar partitions it.
fn seed_session_in(s: &mut State, cwd: &str, project_id: Option<&str>) -> String {
    let info = protocol::session::SessionInfo {
        id: protocol::session::SessionId::new(),
        title: "waiting-agent".into(),
        argv: vec!["claude".into()],
        cwd: cwd.into(),
        state: protocol::session::SessionState::Running,
        pid: None,
        exit_code: None,
        error: None,
        started_at: 0,
        ended_at: None,
    };
    let key = crate::data::SessionInfo::key(info.id);
    s.session_metas.insert(
        key.clone(),
        app_core::store::SessionMeta {
            session_id: key.clone(),
            project_id: project_id.map(Into::into),
            agent: "claude".into(),
            argv: info.argv.clone(),
            cwd: info.cwd.clone(),
            title: info.title.clone(),
            created_at: 0,
            workspace_id: None,
        },
    );
    s.upsert_session(info);
    key
}

fn attention_dot_shown(rt: &Runtime<State>) -> bool {
    els(rt)
        .iter()
        .any(|e| e.help.as_deref() == Some("Another workspace needs you"))
}

fn entry_shown(rt: &Runtime<State>, text: &str) -> bool {
    els(rt)
        .iter()
        .any(|e| e.text.as_deref() == Some(text) || e.label.as_deref() == Some(text))
}

#[test]
fn needs_you_opens_the_waiting_split_in_another_workspace() {
    let mut s = two_workspace_scene();
    let current = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let waiting = seed_session_in(&mut s, "/work/b/fix", Some("p2"));
    let other_pane = seed_session_in(&mut s, "/work/b/fix", Some("p2"));
    s.focus_session_tab(&waiting);
    let tab = s.open_tabs[0].id.clone();
    s.place_session(
        &other_pane,
        "Other pane",
        panes::Placement::Split {
            tab: tab.clone(),
            pane: panes::pane_id(&waiting),
            direction: panes::Direction::SideBySide,
        },
    );
    editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
    s.focus_session_tab(&current);
    s.activity
        .insert(waiting.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-needs-you");
    rt.frame(0.5);
    assert!(entry_shown(&rt, "Default / api / fix"));
    click_key(&mut rt, &format!("needs-you-option-{waiting}"));

    assert_eq!(rt.state.workspace_id(), "default");
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from("/work/b/fix")));
    assert_eq!(rt.state.open_tabs[rt.state.active_tab].id, tab);
    assert_eq!(
        rt.state.focused_session_key().as_deref(),
        Some(waiting.as_str())
    );
    assert!(rt.state.session_placed(&other_pane));
    assert_eq!(
        rt.state.open_tabs.len(),
        2,
        "reuse the split, do not open a duplicate"
    );
}

#[test]
fn needs_you_rechecks_the_session_after_the_draft_guard() {
    for action in [GuardAction::Cancel, GuardAction::Discard] {
        let mut s = two_workspace_scene();
        let current = seed_session_in(&mut s, "/work/a/web", Some("p1"));
        let waiting = seed_session_in(&mut s, "/work/b/api", Some("p2"));
        editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
        s.focus_session_tab(&current);
        s.view = View::Editor;
        s.editor.doc = Some(dirty_doc());
        s.activity
            .insert(waiting.clone(), app_core::activity::Activity::Waiting);
        let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click_key(&mut rt, "sidebar-needs-you");
        rt.frame(0.5);
        click_key(&mut rt, &format!("needs-you-option-{waiting}"));
        assert!(rt.state.editor.guard.is_some());

        rt.update(|s, tx| {
            if action == GuardAction::Discard {
                s.activity
                    .insert(waiting.clone(), app_core::activity::Activity::Done);
            }
            editor::navigation::resolve_guard(s, action, tx);
        });
        rt.frame(1.0);
        assert_eq!(rt.state.workspace_id(), "w1");
        assert_eq!(rt.state.view, View::Editor);
        assert_eq!(
            rt.state.focused_session_key().as_deref(),
            Some(current.as_str())
        );
        assert!(!rt.state.session_placed(&waiting));
        if action == GuardAction::Cancel {
            assert!(rt.state.editor.doc.as_ref().unwrap().dirty());
        } else {
            assert!(
                !els(&rt)
                    .iter()
                    .any(|e| !e.exiting && e.key.as_deref() == Some("sidebar-needs-you"))
            );
        }
    }
}

#[test]
fn the_selector_flags_a_waiting_session_in_another_workspace() {
    let mut s = two_workspace_scene();
    // p2 is in Default, so the session is hidden while Work is selected.
    let key = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    assert!(attention_dot_shown(&rt), "the hidden waiting session flags");
    let selector = els(&rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some("sidebar-workspace-selector"))
        .expect("the workspace selector mounts");
    assert_eq!(
        selector.label.as_deref(),
        Some("Workspace: Work, another workspace needs you")
    );

    click_key(&mut rt, "sidebar-workspace-selector");
    assert!(entry_shown(&rt, "Default · 1 need you"), "menu suffix");
    assert!(
        !entry_shown(&rt, "Work · 1 need you"),
        "selected: no suffix"
    );
}

#[test]
fn the_flag_clears_when_the_hidden_session_is_done() {
    let mut s = two_workspace_scene();
    let key = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(attention_dot_shown(&rt));

    rt.update(|s, _| {
        s.activity
            .insert(key.clone(), app_core::activity::Activity::Done);
    });
    rt.frame(1.0 / 60.0);
    assert!(!attention_dot_shown(&rt), "no dot once Done");
    click_key(&mut rt, "sidebar-workspace-selector");
    assert!(
        !entry_shown(&rt, "Default · 1 need you"),
        "no suffix once Done"
    );
}

#[test]
fn a_waiting_session_in_the_selected_workspace_adds_no_flag() {
    let mut s = two_workspace_scene();
    let key = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    assert!(
        !attention_dot_shown(&rt),
        "the selected workspace shows its own"
    );
    click_key(&mut rt, "sidebar-workspace-selector");
    assert!(!entry_shown(&rt, "Default · 1 need you"));
    assert!(!entry_shown(&rt, "Work · 1 need you"));
}

#[test]
fn a_moved_project_moves_its_waiting_count() {
    let mut s = two_workspace_scene();
    s.workspaces.push(workspace("w2", "Home"));
    let key = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(!attention_dot_shown(&rt), "p1 is in the selected Work");

    rt.update(|s, _| s.editor.projects[0].project.workspace_id = "w2".into());
    rt.frame(1.0 / 60.0);
    assert!(attention_dot_shown(&rt), "the count follows the project");
    click_key(&mut rt, "sidebar-workspace-selector");
    assert!(entry_shown(&rt, "Home · 1 need you"));
}

#[test]
fn an_unassigned_waiting_session_counts_for_default_only() {
    let mut s = two_workspace_scene();
    let key = seed_session_in(&mut s, "/tmp", None);
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Waiting);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        attention_dot_shown(&rt),
        "Default is hidden while Work is selected"
    );
    click_key(&mut rt, "sidebar-workspace-selector");
    assert!(entry_shown(&rt, "Default · 1 need you"));

    rt.update(|s, _| s.select_workspace(app_core::store::DEFAULT_WORKSPACE_ID));
    rt.frame(1.0 / 60.0);
    assert!(!attention_dot_shown(&rt), "Default is selected: no flag");
}

#[test]
fn switching_workspaces_keeps_the_editor_checkout_and_running_sessions() {
    let mut s = two_workspace_scene();
    // The editor is committed to p1's checkout inside the Work group.
    s.view = View::Editor;
    s.editor.project_id = Some("p1".into());
    s.editor.checkout = Some(PathBuf::from("/work/a/web"));
    s.editor.checkout_key = Some(crate::editor::state::checkout_key(
        "p1",
        &PathBuf::from("/work/a/web"),
    ));
    s.active_workspace = Some(crate::data::checkout_key("p1", "/work/a/web"));
    let key = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    s.focus_session_tab(&key);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    rt.update(|s, _| s.select_workspace(app_core::store::DEFAULT_WORKSPACE_ID));
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state.view,
        View::Editor,
        "switching never changes the view"
    );
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/web")),
        "the editor checkout stays committed"
    );
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::checkout_key("p1", "/work/a/web").as_str())
    );
    assert!(
        rt.state.selected_session.is_none(),
        "the tab is out of scope"
    );
    assert!(
        rt.state.session_placed(&key) && rt.state.session_by_key(&key).is_some_and(|v| !v.ended()),
        "the session keeps running"
    );
}

#[test]
fn the_workspace_selector_and_remove_confirmation_are_accessible() {
    let s = two_workspace_scene();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let e = els(&rt);
    let selector = e
        .iter()
        .find(|el| el.key.as_deref() == Some("sidebar-workspace-selector"))
        .expect("the workspace selector mounts");
    assert_eq!(selector.role, "button");
    assert_eq!(selector.label.as_deref(), Some("Workspace: Work"));
    assert!(selector.focusable, "the selector takes keyboard focus");
    assert!(
        selector.rect[3] <= 32.0,
        "the selector keeps one row's height: {:?}",
        selector.rect
    );
    // The confirmation is a modal dialog above the app; its buttons take focus.
    rt.state.workspace_remove_confirm = Some("w1".into());
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    let e = els(&rt);
    assert!(e.iter().any(|el| el.role == "dialog"), "a dialog mounts");
    for key in [
        "sidebar-workspace-remove-confirm",
        "sidebar-workspace-remove-cancel",
    ] {
        let button = e
            .iter()
            .find(|el| el.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} mounts"));
        assert_eq!(button.role, "button");
        assert!(button.focusable);
    }
    let texts: Vec<String> = e.iter().filter_map(|el| el.text.clone()).collect();
    assert!(
        texts.iter().any(|t| t == "Remove workspace Work?")
            && texts
                .iter()
                .any(|t| t
                    == "Its terminals and agents are closed, and its projects move to Default."),
        "{texts:?}"
    );

    click_key(&mut rt, "sidebar-workspace-remove-cancel");
    assert!(rt.state.workspace_remove_confirm.is_none());
    assert!(rt.state.workspaces.iter().any(|w| w.id == "w1"));
}

#[test]
fn an_empty_named_workspace_shows_its_own_hint() {
    let mut s = sidebar_scene();
    s.workspaces = vec![
        workspace(app_core::store::DEFAULT_WORKSPACE_ID, "Default"),
        workspace("w2", "Empty"),
    ];
    s.selected_workspace = Some("w2".into());
    seed_session(&mut s, "fix-auth-flow", "/work/a/web");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let e = els(&rt);
    let texts: Vec<String> = e.iter().filter_map(|el| el.text.clone()).collect();
    assert!(
        texts.iter().any(|t| t.contains("No projects in Empty")),
        "{texts:?}"
    );
    assert!(
        !e.iter()
            .any(|el| el.key.as_deref() == Some("sidebar-unassigned")),
        "Unassigned never renders outside Default"
    );
}

#[test]
fn re_adding_a_registered_project_reports_its_workspace() {
    let mut s = two_workspace_scene();
    s.selected_workspace = Some(app_core::store::DEFAULT_WORKSPACE_ID.into());
    let duplicate = app_core::projects::ProjectView {
        project: app_core::store::Project {
            id: "p1".into(),
            name: "web".into(),
            root: "/work/a/web".into(),
            workspace_id: "w1".into(),
            created_at: 0,
        },
        missing: false,
        parent_project_id: None,
    };
    s.apply_reply(backend::Reply {
        req: backend::Req::AddProject {
            path: "/work/a/web".into(),
            workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
        },
        generation: 0,
        checkout_key: None,
        result: Ok(backend::ReplyData::Added(duplicate)),
    });

    let notice = s.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("already registered in Work"), "{notice}");
    assert_eq!(
        s.editor.projects[0].project.workspace_id, "w1",
        "re-adding never moves the project"
    );
}

/// The real end-to-end fixture: two registered projects in a temp
/// `Store`, real `git worktree` checkouts, real `worktrees::list`
/// payloads — driven through the same sidebar → navigation → editor
/// identity path production uses.
#[test]
fn sidebar_drives_editor_with_real_registered_projects_and_worktrees() {
    use std::process::Command;

    fn git_ok(root: &std::path::Path, args: &[&str]) {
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
    }
    fn repo(base: &std::path::Path, name: &str) -> std::path::PathBuf {
        let root = base.join(name);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        git_ok(&root, &["init", "-b", "main"]);
        git_ok(&root, &["config", "user.name", "Tester"]);
        git_ok(&root, &["config", "user.email", "tester@example.com"]);
        std::fs::write(root.join("file.txt"), "x\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "init"]);
        root
    }

    let home = app_core::test_support::TempDir::new("rune-sidebar");
    let base = home.path().canonicalize().unwrap();
    let root_a = repo(&base, "proj-web");
    let root_b = repo(&base, "proj-api");
    // Two linked worktrees on proj-web, one on proj-api.
    git_ok(&root_a, &["worktree", "add", "../wt-a", "-b", "feat-a"]);
    git_ok(&root_a, &["worktree", "add", "../wt-b", "-b", "feat-b"]);
    git_ok(&root_b, &["worktree", "add", "../wt-c", "-b", "fix-c"]);

    // Register through the real store — the same rows Req::Projects
    // and Req::Worktrees return in production.
    let store = app_core::store::Store::open(home.path()).unwrap();
    let pv_a = app_core::projects::add_project(
        &store,
        root_a.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap();
    let pv_b = app_core::projects::add_project(
        &store,
        root_b.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap();
    let list_a = app_core::worktrees::list(&root_a).unwrap();
    let list_b = app_core::worktrees::list(&root_b).unwrap();
    assert_eq!(list_a.worktrees.len(), 3, "root + two linked on web");
    assert_eq!(list_b.worktrees.len(), 2, "root + one linked on api");

    let id_a = pv_a.project.id.clone();
    let id_b = pv_b.project.id.clone();
    let mut s = State::new(test_handle());
    s.editor.projects = vec![pv_a, pv_b];
    for (pid, list) in [(&id_a, list_a), (&id_b, list_b)] {
        s.editor.sidebar_worktrees.insert(
            pid.clone(),
            crate::editor::state::SidebarWorktrees {
                list: Some(list),
                loading: false,
                error: None,
            },
        );
    }
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    // Real project names render as rows keyed by their real ids.
    let e = els(&rt);
    assert!(
        e.iter()
            .any(|el| el.key.as_deref() == Some(&format!("sidebar-project:{id_a}")))
    );
    assert!(
        e.iter()
            .any(|el| el.key.as_deref() == Some(&format!("sidebar-project:{id_b}")))
    );

    // Root row → the registered canonical root, exactly.
    click_key(&mut rt, &format!("sidebar-project:{id_a}"));
    assert_eq!(rt.state.editor.project_id.as_deref(), Some(id_a.as_str()));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from(&root_a)),
        "root row committed the canonical registered root"
    );

    // Worktree row → the exact path `git worktree list` reported.
    let wt_path = rt.state.editor.sidebar_worktrees[&id_a]
        .list
        .as_ref()
        .unwrap()
        .worktrees
        .iter()
        .find(|w| !w.is_root)
        .unwrap()
        .path
        .clone();
    click_key(&mut rt, &format!("sidebar-worktree:{id_a}:0"));
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from(&wt_path)),
        "worktree row committed the exact listed checkout"
    );

    // Editor toggle keeps the committed identity; switching projects
    // through the sidebar while in Editor moves it wholesale.
    click_key(&mut rt, "view:Editor");
    assert_eq!(rt.state.view, View::Editor);
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from(&wt_path)));
    click_key(&mut rt, &format!("sidebar-project:{id_b}"));
    assert_eq!(rt.state.editor.project_id.as_deref(), Some(id_b.as_str()));
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from(&root_b)));
    click_key(&mut rt, "view:Terminal");
    assert_eq!(rt.state.view, View::Terminal);
    click_key(&mut rt, "view:Editor");
    assert_eq!(rt.state.editor.project_id.as_deref(), Some(id_b.as_str()));
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from(&root_b)));
}

/// Drain the channel-backed backend exactly like the worker thread:
/// every accepted job runs through the real `run_job` against the real
/// temp `Storage`, and its reply applies in FIFO order — including any
/// jobs a reply itself enqueues (the Projects ensure pass, worktree
/// re-reads, section refreshes).
fn drain_backend(
    s: &mut State,
    rx: &std::sync::mpsc::Receiver<crate::editor::backend::Job>,
    storage: &Option<app_core::store::Storage>,
) {
    while let Ok(job) = rx.try_recv() {
        let reply = crate::editor::backend::run_job(storage, &job);
        s.editor.apply_reply(reply);
        if s.editor.section == Section::Changes {
            crate::editor::changes::ensure_selection(s);
        }
    }
}

/// Regression for the native QA hang: two registered projects sharing
/// the display name "repo" whose stored roots are NON-canonical
/// (`/var/folders/…`) while `git worktree list` reports canonical
/// (`/private/var/folders/…`) paths — the exact DB-vs-Git divergence the
/// QA fixture had. Selecting project B's root and then project A's
/// worktree must commit the exact checkout and let Changes settle,
/// driven through the real `run_job`/`apply_reply` stream rather than
/// synthetic replies.
#[test]
fn cross_project_worktree_selection_settles_with_real_backend_replies() {
    use std::process::Command;

    fn git_ok(root: &std::path::Path, args: &[&str]) {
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
    }
    fn repo(base: &std::path::Path, rel: &str) -> PathBuf {
        let root = base.join(rel);
        std::fs::create_dir_all(&root).unwrap();
        git_ok(&root, &["init", "-b", "main"]);
        git_ok(&root, &["config", "user.name", "Tester"]);
        git_ok(&root, &["config", "user.email", "tester@example.com"]);
        std::fs::write(root.join("file.txt"), "x\n").unwrap();
        git_ok(&root, &["add", "-A"]);
        git_ok(&root, &["commit", "-qm", "init"]);
        root // deliberately NOT canonicalized: the QA DB kept /var/…
    }

    let home = app_core::test_support::TempDir::new("rune-qa-repro");
    let base = home.path().join("repos");
    std::fs::create_dir_all(&base).unwrap();
    let root_a = repo(&base, "repo");
    let root_b = repo(&base, "other/repo");
    git_ok(
        &root_a,
        &[
            "worktree",
            "add",
            &base.join("wt-a").display().to_string(),
            "-b",
            "wt-a",
        ],
    );
    git_ok(
        &root_a,
        &[
            "worktree",
            "add",
            &base.join("nested/wt-a2").display().to_string(),
            "-b",
            "wt-a2",
        ],
    );
    git_ok(
        &root_b,
        &[
            "worktree",
            "add",
            &base.join("other/wt-b").display().to_string(),
            "-b",
            "wt-b",
        ],
    );

    // Register VERBATIM non-canonical roots under the same display
    // name — `Store::add_project` stores the string it is given, which
    // is how the QA database ended up with /var/… roots.
    let storage = app_core::store::Storage::open(home.path());
    let store = storage.get().unwrap();
    let pa = store
        .add_project(
            "repo",
            root_a.to_str().unwrap(),
            app_core::store::DEFAULT_WORKSPACE_ID,
        )
        .unwrap();
    let pb = store
        .add_project(
            "repo",
            root_b.to_str().unwrap(),
            app_core::store::DEFAULT_WORKSPACE_ID,
        )
        .unwrap();
    assert_ne!(pa.id, pb.id);
    let storage = Some(storage);

    let (backend, rx) = crate::editor::backend::channel_backend();
    let mut s = State::new(test_handle());
    s.editor.backend = backend;
    s.view = View::Editor;

    // Startup project load + the per-project worktree ensure pass.
    s.editor.refresh_projects();
    drain_backend(&mut s, &rx, &storage);
    assert_eq!(s.editor.projects.len(), 2);
    assert!(
        s.editor
            .sidebar_worktrees
            .get(&pa.id)
            .and_then(|e| e.list.as_ref())
            .is_some_and(|l| l.worktrees.iter().any(|w| !w.is_root))
    );

    // The worktree row's checkout is the path `git worktree list`
    // reported, verbatim — exactly what sidebar.rs sends.
    let wt_path = s.editor.sidebar_worktrees[&pa.id]
        .list
        .as_ref()
        .unwrap()
        .worktrees
        .iter()
        .find(|w| !w.is_root && w.path.ends_with("wt-a"))
        .expect("linked worktree listed")
        .path
        .clone();

    // QA step A: sidebar project-B root row while in Terminal→Editor.
    crate::editor::navigation::navigate(
        &mut s,
        PendingNav::SelectCheckout {
            project_id: pb.id.clone(),
            checkout: PathBuf::from(&pb.root),
        },
        &mut rune::Tx::default(),
    );
    drain_backend(&mut s, &rx, &storage);
    assert_eq!(s.editor.project_id.as_deref(), Some(pb.id.as_str()));
    assert_eq!(
        s.editor.checkout.as_deref(),
        Some(std::path::Path::new(&pb.root)),
    );
    assert!(
        s.editor.changes.data.is_some(),
        "root checkout changes loaded"
    );
    assert!(!s.editor.changes.loading);

    // QA step B: while in Editor, the sidebar worktree row of project A.
    crate::editor::navigation::navigate(
        &mut s,
        PendingNav::SelectCheckout {
            project_id: pa.id.clone(),
            checkout: PathBuf::from(&wt_path),
        },
        &mut rune::Tx::default(),
    );
    drain_backend(&mut s, &rx, &storage);

    // The committed identity is the exact listed checkout…
    assert_eq!(s.editor.project_id.as_deref(), Some(pa.id.as_str()));
    assert_eq!(
        s.editor.checkout.as_deref(),
        Some(std::path::Path::new(&wt_path)),
        "worktree selection committed the exact listed path"
    );
    // …the picker has real options for it (not stuck on the placeholder)…
    assert!(
        !s.editor.worktrees.worktrees.is_empty(),
        "checkout picker populated for the selected project"
    );
    assert!(!s.editor.worktrees_loading);
    assert!(s.editor.worktrees_error.is_none());
    // …and Changes settled on the new checkout instead of spinning.
    assert!(
        s.editor.changes.data.is_some(),
        "changes loaded for the worktree checkout"
    );
    assert!(!s.editor.changes.loading, "changes loading settled");
    assert_eq!(
        s.editor.changes.checkout.as_deref(),
        s.editor.checkout_key.as_deref(),
        "changes data belongs to the committed checkout key"
    );
    // The sidebar highlight tracks the same committed identity.
    assert_eq!(
        s.active_workspace.as_deref(),
        Some(crate::data::checkout_key(&pa.id, &wt_path).as_str())
    );
}

// -- usage / accounts / theme replies ------------------------------------

use crate::editor::backend::{Reply, ReplyData, Req};

fn usage_view() -> app_core::accounts::AccountsView {
    let view = |active: &str, items: &[(&str, &str, &str, bool)]| app_core::accounts::AgentView {
        active: active.to_string(),
        items: items
            .iter()
            .map(
                |(id, name, dir, is_default)| app_core::accounts::AccountView {
                    id: id.to_string(),
                    name: name.to_string(),
                    dir: dir.to_string(),
                    is_default: *is_default,
                    login: None,
                    login_expired: false,
                    unshared: Vec::new(),
                },
            )
            .collect(),
    };
    app_core::accounts::AccountsView {
        claude: view(
            "default",
            &[
                ("default", "Default", "/me/.claude", true),
                ("aa11bb22", "work", "/accts/work", false),
            ],
        ),
        codex: view("default", &[("default", "Default", "/me/.codex", true)]),
        devin: view(
            "default",
            &[("default", "Default", "/me/.local/share", true)],
        ),
    }
}

fn reply(req: Req, result: Result<ReplyData, String>) -> Reply {
    Reply {
        req,
        generation: 0,
        checkout_key: None,
        result,
    }
}

// -- Task 4: removal confirmations ---------------------------------------

/// Press the menu item (or any element) carrying this label.
fn click_label(rt: &mut Runtime<State>, label: &str) {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("{label} is on screen"));
    let (x, y) = (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn texts_on(rt: &Runtime<State>) -> Vec<String> {
    els(rt).into_iter().filter_map(|e| e.text).collect()
}

#[test]
fn opening_a_worktree_removal_requests_its_projects_worktrees() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    let reqs = workspace_jobs(&rx);
    assert!(
        reqs.iter()
            .any(|req| matches!(req, Req::Worktrees(pid) if pid == "p1")),
        "{reqs:?}"
    );
}

#[test]
fn the_confirmation_shows_the_live_dirty_state_not_the_captured_one() {
    let mut s = sidebar_scene();
    s.editor
        .sidebar_worktrees
        .get_mut("p1")
        .unwrap()
        .list
        .as_mut()
        .unwrap()
        .worktrees
        .iter_mut()
        .find(|w| w.path == "/work/a/feat-a")
        .unwrap()
        .dirty = Some(true);
    s.sidebar_confirm = Some(sidebar::SidebarConfirm::RemoveWorktree {
        project_id: "p1".into(),
        path: "/work/a/feat-a".into(),
        name: "feat-a".into(),
        dirty: Some(false),
        sessions: 0,
        discard: false,
    });
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t.starts_with("It has uncommitted changes.")),
        "{:?}",
        texts_on(&rt)
    );
}

#[test]
fn an_ended_session_is_not_counted_in_the_removal_confirmation() {
    use protocol::session::{SessionId, SessionInfo, SessionState};

    let mut s = sidebar_scene();
    for state in [SessionState::Exited, SessionState::Running] {
        s.upsert_session(SessionInfo {
            id: SessionId::new(),
            title: "zsh".into(),
            argv: vec!["sh".into()],
            cwd: "/work/a/feat-a".into(),
            state,
            pid: None,
            exit_code: None,
            error: None,
            started_at: 0,
            ended_at: None,
        });
    }
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");

    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t.contains("1 session runs in it and keeps running.")),
        "{:?}",
        texts_on(&rt)
    );
}

#[test]
fn remove_worktree_waits_for_confirm_then_enqueues_once() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    assert!(
        !workspace_jobs(&rx)
            .iter()
            .any(|req| matches!(req, Req::RemoveWorktree { .. })),
        "nothing is removed before Confirm"
    );
    assert!(matches!(
        &rt.state.sidebar_confirm,
        Some(sidebar::SidebarConfirm::RemoveWorktree { path, .. }) if path == "/work/a/feat-a"
    ));

    click_key(&mut rt, "sidebar-confirm-remove");
    let reqs: Vec<Req> = workspace_jobs(&rx)
        .into_iter()
        .filter(|req| matches!(req, Req::RemoveWorktree { .. }))
        .collect();
    assert_eq!(reqs.len(), 1, "Confirm enqueues the removal once");
    assert!(matches!(
        &reqs[0],
        Req::RemoveWorktree { project_id, path, .. }
            if project_id == "p1" && path == "/work/a/feat-a"
    ));
    assert!(rt.state.sidebar_confirm.is_none());
}

#[test]
fn cancel_on_a_worktree_removal_enqueues_nothing() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    click_key(&mut rt, "sidebar-confirm-cancel");
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(
        !workspace_jobs(&rx)
            .iter()
            .any(|req| matches!(req, Req::RemoveWorktree { .. })),
        "cancel removes nothing"
    );
}

#[test]
fn a_dirty_worktree_says_it_has_uncommitted_changes() {
    let mut s = sidebar_scene();
    let list = s.editor.sidebar_worktrees.get_mut("p1").unwrap();
    list.list.as_mut().unwrap().worktrees[1].dirty = Some(true);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    let texts = texts_on(&rt);
    assert!(
        texts.iter().any(|t| t == "It has uncommitted changes."),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t == "Its branch stays. No sessions run in it."),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Remove worktree feat-a?"),
        "{texts:?}"
    );
}

#[test]
fn a_clean_or_unknown_worktree_says_so() {
    let mut s = sidebar_scene();
    let list = s.editor.sidebar_worktrees.get_mut("p1").unwrap();
    list.list.as_mut().unwrap().worktrees[1].dirty = Some(false);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t.contains("It has no uncommitted changes")),
    );

    rt.state.sidebar_confirm = None;
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.state
        .editor
        .sidebar_worktrees
        .get_mut("p1")
        .unwrap()
        .list
        .as_mut()
        .unwrap()
        .worktrees[1]
        .dirty = None;
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t == "Goko couldn't read its Git status."),
    );
}

#[test]
fn two_attached_sessions_are_counted_in_the_worktree_row() {
    let mut s = sidebar_scene();
    seed_session(&mut s, "one", "/work/a/feat-a");
    seed_session(&mut s, "two", "/work/a/feat-a");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t.contains("2 sessions run in it and keep running.")),
        "{:?}",
        texts_on(&rt)
    );
}

#[test]
fn a_vanished_worktree_shows_the_notice_and_enqueues_nothing() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");

    rt.state
        .editor
        .sidebar_worktrees
        .get_mut("p1")
        .unwrap()
        .list
        .as_mut()
        .unwrap()
        .worktrees
        .retain(|w| w.path != "/work/a/feat-a");
    rt.frame(1.0 / 60.0);
    click_key(&mut rt, "sidebar-confirm-remove");

    assert_eq!(
        rt.state.notice.as_deref(),
        Some("That item no longer exists")
    );
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(
        !workspace_jobs(&rx)
            .iter()
            .any(|req| matches!(req, Req::RemoveWorktree { .. })),
        "nothing is removed"
    );
}

/// A confirmation is modal: while the workspace removal asks, the sidebar
/// behind it takes no presses; a press outside or Escape cancels it.
#[test]
fn an_open_confirmation_keeps_the_sidebar_inert_and_escape_cancels() {
    let mut s = two_workspace_scene();
    s.workspace_remove_confirm = Some("w1".into());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    rt.frame(1.0);

    // A press on the sidebar lands on the dialog's backdrop: it cancels the
    // question and opens nothing behind it.
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    assert!(rt.state.sidebar_menu.is_none(), "the row menu stays shut");
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(
        rt.state.workspace_remove_confirm.is_none(),
        "outside cancels"
    );

    rt.state.workspace_remove_confirm = Some("w1".into());
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.workspace_remove_confirm.is_none(),
        "Escape cancels"
    );
    assert!(rt.state.workspaces.iter().any(|w| w.id == "w1"));
}
/// The workspace picker opened on `scene`, its surface settled.
fn open_workspace_picker(scene: State) -> Runtime<State> {
    let mut rt = Runtime::new(scene, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-workspace-selector");
    rt.frame(0.5);
    rt
}
/// Move the pointer onto `key` and let a frame pass: a row's buttons show once the row is
/// highlighted, as they do for a hand that moves before it presses.
fn hover_key(rt: &mut Runtime<State>, key: &str) {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("element {key} mounted"));
    rt.pointer_move(e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
    rt.frame(1.0 / 60.0);
}
#[test]
fn a_workspace_rows_buttons_act_on_that_row_not_the_selected_one() {
    let mut s = two_workspace_scene();
    s.selected_workspace = Some(app_core::store::DEFAULT_WORKSPACE_ID.into());
    let mut rt = open_workspace_picker(s);
    hover_key(&mut rt, "sidebar-workspace-action-w1-remove");
    click_key(&mut rt, "sidebar-workspace-action-w1-remove");
    assert!(!rt.state.workspace_picker.open);
    assert_eq!(rt.state.workspace_remove_confirm.as_deref(), Some("w1"));
    assert_eq!(
        rt.state.selected_workspace.as_deref(),
        Some(app_core::store::DEFAULT_WORKSPACE_ID),
        "the row was not chosen"
    );
    let mut s = two_workspace_scene();
    s.selected_workspace = Some(app_core::store::DEFAULT_WORKSPACE_ID.into());
    let mut rt = open_workspace_picker(s);
    hover_key(&mut rt, "sidebar-workspace-action-w1-rename");
    click_key(&mut rt, "sidebar-workspace-action-w1-rename");
    assert!(matches!(
        &rt.state.sidebar_input,
        Some(crate::sidebar::SidebarInput::WorkspaceRename { id }) if id == "w1"
    ));
    assert_eq!(rt.state.sidebar_text.text, "Work");
    assert_eq!(
        rt.state.selected_workspace.as_deref(),
        Some(app_core::store::DEFAULT_WORKSPACE_ID)
    );
}
#[test]
fn the_default_workspaces_buttons_say_why_they_do_nothing() {
    let mut rt = open_workspace_picker(two_workspace_scene());
    for (key, label) in [
        (
            "sidebar-workspace-action-default-rename",
            "Default can't be renamed",
        ),
        (
            "sidebar-workspace-action-default-remove",
            "Default can't be removed",
        ),
    ] {
        let button = els(&rt)
            .into_iter()
            .find(|el| el.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} mounts"));
        assert_eq!(button.label.as_deref(), Some(label));
        assert!(!button.focusable, "{key} is out of the keyboard's reach");
    }
    hover_key(&mut rt, "sidebar-workspace-action-default-remove");
    click_key(&mut rt, "sidebar-workspace-action-default-remove");
    assert!(
        rt.state.workspace_picker.open,
        "a disabled button does nothing"
    );
    assert!(rt.state.workspace_remove_confirm.is_none());
}
#[test]
fn a_workspace_button_is_reachable_from_the_keyboard() {
    let mut rt = open_workspace_picker(two_workspace_scene());
    press(&mut rt, Key::Tab);
    press(&mut rt, Key::Text(" ".into()));
    assert!(
        matches!(
            &rt.state.sidebar_input,
            Some(crate::sidebar::SidebarInput::WorkspaceRename { id }) if id == "w1"
        ),
        "Tab from the search lands on the highlighted row's first button, Space presses it"
    );
}

#[test]
fn remove_project_waits_for_confirm_then_enqueues_once() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:p1");
    click_label(&mut rt, "Remove project");
    assert!(
        workspace_jobs(&rx).is_empty(),
        "nothing runs before Confirm"
    );
    assert!(
        texts_on(&rt).iter().any(|t| t
            == "Only its registration in Goko is removed: its files stay on disk and its sessions become Unassigned."),
        "{:?}",
        texts_on(&rt)
    );

    click_key(&mut rt, "sidebar-confirm-remove");
    let reqs = workspace_jobs(&rx);
    assert_eq!(reqs.len(), 1, "Confirm enqueues once");
    assert!(matches!(&reqs[0], Req::RemoveProject { id } if id == "p1"));
    assert!(rt.state.sidebar_confirm.is_none());
}

#[test]
fn cancel_on_a_project_removal_enqueues_nothing() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);

    click_key(&mut rt, "sidebar-action:more:p1");
    click_label(&mut rt, "Remove project");
    click_key(&mut rt, "sidebar-confirm-cancel");
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(workspace_jobs(&rx).is_empty());
}

#[test]
fn a_vanished_project_shows_the_notice_and_enqueues_nothing() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:p1");
    click_label(&mut rt, "Remove project");

    rt.state.editor.projects.retain(|p| p.project.id != "p1");
    rt.frame(1.0 / 60.0);
    click_key(&mut rt, "sidebar-confirm-remove");

    assert_eq!(
        rt.state.notice.as_deref(),
        Some("That item no longer exists")
    );
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(workspace_jobs(&rx).is_empty());
}

/// Git gets `--force` only when "Delete my uncommitted changes too" was
/// ticked; a checkout with changes and no tick is not removed at all.
#[test]
fn only_a_ticked_removal_is_forced() {
    for (dirty, discard, sent) in [
        (Some(false), false, Some(false)),
        (None, false, Some(false)),
        (None, true, Some(true)),
        (Some(true), true, Some(true)),
        (Some(true), false, None),
    ] {
        let mut s = sidebar_scene();
        let (backend, rx) = crate::editor::backend::channel_backend();
        s.editor.backend = backend;
        let list = s.editor.sidebar_worktrees.get_mut("p1").unwrap();
        let worktrees = &mut list.list.as_mut().unwrap().worktrees;
        let row = worktrees.iter_mut().find(|w| w.path == "/work/a/feat-a");
        row.unwrap().dirty = dirty;
        s.sidebar_confirm = Some(sidebar::SidebarConfirm::RemoveWorktree {
            project_id: "p1".into(),
            path: "/work/a/feat-a".into(),
            name: "feat-a".into(),
            dirty,
            sessions: 0,
            discard,
        });
        s.confirm_sidebar_removal();
        let force = workspace_jobs(&rx).into_iter().find_map(|req| match req {
            Req::RemoveWorktree { force, .. } => Some(force),
            _ => None,
        });
        assert_eq!(force, sent, "dirty {dirty:?} discard {discard}");
    }
}

/// A worktree with uncommitted changes: the red button waits for the tick,
/// and the tick lets it remove with `--force`.
#[test]
fn a_dirty_worktree_needs_the_tick_before_remove() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let list = s.editor.sidebar_worktrees.get_mut("p1").unwrap();
    list.list.as_mut().unwrap().worktrees[1].dirty = Some(true);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:/work/a/feat-a");
    click_label(&mut rt, "Remove worktree");
    rt.frame(1.0);

    click_key(&mut rt, "sidebar-confirm-remove");
    assert!(rt.state.sidebar_confirm.is_some(), "disabled until ticked");
    assert!(
        !workspace_jobs(&rx)
            .iter()
            .any(|r| matches!(r, Req::RemoveWorktree { .. }))
    );

    click_label(&mut rt, "Delete my uncommitted changes too");
    click_key(&mut rt, "sidebar-confirm-remove");
    assert!(rt.state.sidebar_confirm.is_none());
    assert!(workspace_jobs(&rx).iter().any(|r| matches!(
        r,
        Req::RemoveWorktree { force: true, path, .. } if path == "/work/a/feat-a"
    )));
}

#[test]
fn a_failed_worktree_removal_sets_the_notice_and_keeps_the_list() {
    let mut s = sidebar_scene();
    let before = s.editor.sidebar_worktrees.get("p1").unwrap().list.clone();
    s.apply_reply(reply(
        Req::RemoveWorktree {
            project_id: "p1".into(),
            path: "/work/a/feat-a".into(),
            force: false,
        },
        Err("worktree has local changes".into()),
    ));

    assert_eq!(s.notice.as_deref(), Some("worktree has local changes"));
    assert_eq!(s.editor.sidebar_worktrees.get("p1").unwrap().list, before);
}

#[test]
fn a_failed_project_removal_sets_the_notice_and_keeps_the_projects() {
    let mut s = sidebar_scene();
    let before = s.editor.projects.len();
    s.apply_reply(reply(
        Req::RemoveProject { id: "p1".into() },
        Err("project is locked".into()),
    ));

    assert_eq!(s.notice.as_deref(), Some("project is locked"));
    assert_eq!(s.editor.projects.len(), before);
    assert!(s.editor.projects.iter().any(|p| p.project.id == "p1"));
}

#[test]
fn a_refused_worktree_removal_sets_the_notice() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    drop(rx);
    s.editor.backend = backend;
    s.remove_worktree("p1", "/work/a/feat-a", false);

    assert_eq!(
        s.notice.as_deref(),
        Some("the editor queue is full; try again")
    );
}

#[test]
fn a_refused_project_removal_sets_the_notice() {
    let mut s = sidebar_scene();
    let (backend, rx) = crate::editor::backend::channel_backend();
    drop(rx);
    s.editor.backend = backend;
    s.remove_project("p1");

    assert_eq!(
        s.notice.as_deref(),
        Some("the editor queue is full; try again")
    );
}

// -- Task 8: prune missing worktrees -------------------------------------

fn with_missing_feat_a(mut s: State) -> State {
    let list = s.editor.sidebar_worktrees.get_mut("p1").unwrap();
    let worktrees = &mut list.list.as_mut().unwrap().worktrees;
    worktrees
        .iter_mut()
        .find(|w| w.path == "/work/a/feat-a")
        .unwrap()
        .missing = true;
    s
}

#[test]
fn prune_is_absent_from_the_more_menu_without_a_missing_worktree() {
    let mut rt = Runtime::new(sidebar_scene(), view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:p1");
    assert!(!texts_on(&rt).iter().any(|t| t == "Prune missing worktrees"));
}

#[test]
fn prune_is_offered_on_a_project_and_a_worktree_row_with_a_missing_worktree() {
    let s = with_missing_feat_a(sidebar_scene());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:p1");
    assert!(texts_on(&rt).iter().any(|t| t == "Prune missing worktrees"));
    rt.update(|s, _| s.sidebar_menu = None);
    // The menu drops under its button, over the rows below: let it finish
    // closing before pressing the next row's button.
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }

    click_key(&mut rt, "sidebar-action:more:/work/a/feat-b");
    assert!(texts_on(&rt).iter().any(|t| t == "Prune missing worktrees"));
}

#[test]
fn choosing_prune_enqueues_once_and_closes_the_menu() {
    let mut s = with_missing_feat_a(sidebar_scene());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "sidebar-action:more:p1");
    click_label(&mut rt, "Prune missing worktrees");

    let reqs = workspace_jobs(&rx);
    assert_eq!(reqs.len(), 1, "one prune request");
    assert!(matches!(&reqs[0], Req::PruneWorktrees { project_id } if project_id == "p1"));
    assert!(rt.state.sidebar_menu.is_none());
}

#[test]
fn a_failed_prune_sets_the_notice_and_keeps_the_list() {
    let mut s = with_missing_feat_a(sidebar_scene());
    let before = s.editor.sidebar_worktrees.get("p1").unwrap().list.clone();
    s.apply_reply(reply(
        Req::PruneWorktrees {
            project_id: "p1".into(),
        },
        Err("not a git repository".into()),
    ));

    assert_eq!(s.notice.as_deref(), Some("not a git repository"));
    assert_eq!(s.editor.sidebar_worktrees.get("p1").unwrap().list, before);
}

#[test]
fn a_successful_prune_requests_the_worktree_list_again() {
    let mut s = with_missing_feat_a(sidebar_scene());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    s.apply_reply(reply(
        Req::PruneWorktrees {
            project_id: "p1".into(),
        },
        Ok(backend::ReplyData::Ok),
    ));

    assert!(s.notice.is_none());
    let reqs = workspace_jobs(&rx);
    assert!(
        reqs.iter()
            .any(|req| matches!(req, Req::Worktrees(pid) if pid == "p1")),
        "{reqs:?}"
    );
}

// -- Task 12: workspace mutations ----------------------------------------

fn workspace_jobs(rx: &std::sync::mpsc::Receiver<backend::Job>) -> Vec<Req> {
    rx.try_iter().map(|job| job.req).collect()
}

// -- Task 5: start buttons, New tab menu, unavailable agents ------------

fn agent(id: &str, label: &str, binary: Option<&str>, available: bool) -> crate::data::AgentInfo {
    crate::data::AgentInfo {
        id: id.into(),
        label: label.into(),
        available,
        path: available.then(|| format!("/usr/local/bin/{id}")),
        binary: binary.map(str::to_string),
    }
}

/// No tab open, two registered projects in Default, Claude and OpenCode
/// available, Codex missing from PATH.
fn start_scene() -> State {
    let mut s = State::new(test_handle());
    s.editor.projects = vec![
        project("p1", "web", "/work/a/web"),
        project("p2", "api", "/work/b/api"),
    ];
    s.data.connected = true;
    s.data.agents = vec![
        agent("shell", "Shell", None, true),
        agent("claude", "Claude Code", Some("claude"), true),
        agent("codex", "Codex", Some("codex"), false),
        agent("opencode", "OpenCode", Some("opencode"), true),
    ];
    s
}

fn element_with(rt: &Runtime<State>, role: &str, label: &str) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| e.role == role && e.label.as_deref() == Some(label))
}

/// Press the element with this role and label (a menu item or a button
/// whose label another element shares).
fn click_role(rt: &mut Runtime<State>, role: &str, label: &str) {
    let e = element_with(rt, role, label).unwrap_or_else(|| panic!("{label} is on screen"));
    let (x, y) = (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn an_empty_terminal_offers_each_available_agent_and_shell() {
    let mut rt = Runtime::new(start_scene(), view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    for label in ["Claude Code", "OpenCode", "Shell"] {
        assert!(
            element_with(&rt, "button", label).is_some(),
            "{label} button"
        );
    }
    assert!(
        element_with(&rt, "button", "Codex").is_none(),
        "an unavailable agent gets no start button"
    );
}

#[test]
fn a_workspace_without_projects_offers_only_add_project() {
    let mut s = start_scene();
    for project in &mut s.editor.projects {
        project.project.workspace_id = "elsewhere".into();
    }
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("terminal-add-project")),
        "Add Project is offered"
    );
    assert!(element_with(&rt, "button", "Claude Code").is_none());
    assert!(element_with(&rt, "button", "Shell").is_none());
}

#[test]
fn disconnected_start_buttons_are_disabled_with_the_reason() {
    let mut s = start_scene();
    s.data.connected = false;
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t == "Waiting for the Goko daemon"),
        "the start row says why it is disabled"
    );
    click_role(&mut rt, "button", "Claude Code");
    click_role(&mut rt, "button", "Shell");
    assert!(workspace_jobs(&rx).is_empty());
    assert!(rt.state.pending_argv.is_empty());
    assert!(rt.state.pending.is_empty());
}

/// Steps a picker or menu through its open (or close) animation.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

/// Every "start something" button opens the same picker, and an agent
/// missing from PATH is listed disabled with the reason: picking it starts
/// nothing.
#[test]
fn an_unavailable_agent_says_why_in_every_new_session_picker() {
    let reason = "codex not found on PATH";
    for trigger in ["new-tab-menu", "sidebar-action:new-session:p1"] {
        let (backend, rx) = crate::editor::backend::channel_backend();
        let mut s = start_scene();
        s.editor.backend = backend;
        let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click_key(&mut rt, trigger);
        settle(&mut rt);
        assert!(
            rt.state.new_session_picker.open,
            "{trigger} opens the picker"
        );
        assert!(
            texts_on(&rt).iter().any(|t| t == reason),
            "{trigger}: the reason is shown"
        );
        click_role(&mut rt, "option", "Codex");
        assert!(
            workspace_jobs(&rx).is_empty(),
            "{trigger}: a disabled entry starts nothing"
        );
    }
}

#[test]
fn new_tab_still_starts_one_shell() {
    let mut rt = Runtime::new(start_scene(), view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "New tab");
    assert_eq!(rt.state.pending.len(), 1, "one session.create");
    assert!(matches!(
        &rt.state.pending[0],
        crate::sessions::Pending::Create { launch, .. } if launch.agent == "shell"
    ));
    assert!(rt.state.pending_argv.is_empty());
}

// -- Task 6: app shortcuts ----------------------------------------------

/// Off macOS Rune sets `cmd` with every Ctrl, so the app's chords are
/// Ctrl+Shift there; Ctrl alone stays the shell's, and macOS keeps ⌘.
#[test]
fn app_chords_are_ctrl_shift_off_macos_and_cmd_on_it() {
    let chord = |c: char, mods: Mods| KeyEvent {
        key: Key::Command(c),
        mods,
    };
    let ctrl = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    let ctrl_shift = Mods {
        shift: true,
        ..ctrl
    };
    let cmd = Mods {
        cmd: true,
        ..Mods::default()
    };
    // Linux and Windows.
    assert_eq!(
        app_chord(&chord('t', ctrl_shift), Some('t'), false),
        Some('t')
    );
    assert_eq!(
        app_chord(&chord('<', ctrl_shift), Some(','), false),
        Some(',')
    );
    assert_eq!(
        app_chord(&chord('!', ctrl_shift), Some('1'), false),
        Some('1')
    );
    assert_eq!(
        app_chord(&chord('t', ctrl), Some('t'), false),
        None,
        "Ctrl+T is the shell's"
    );
    // macOS: ⌘ alone; ⌃⇧ is not an app chord there.
    assert_eq!(app_chord(&chord('t', cmd), Some('t'), true), Some('t'));
    assert_eq!(app_chord(&chord('t', ctrl_shift), Some('t'), true), None);
    let cmd_shift = Mods { shift: true, ..cmd };
    assert_eq!(
        app_chord(&chord('t', cmd_shift), Some('t'), true),
        None,
        "⇧⌘T is not ⌘T"
    );
}

/// The tooltips name the chord the platform takes.
#[test]
fn chord_labels_follow_the_platform() {
    let label = crate::theme::app_chord_label("T");
    if cfg!(target_os = "macos") {
        assert_eq!(label, "⌘T");
    } else {
        assert_eq!(label, "Ctrl+Shift+T");
        assert_eq!(crate::theme::primary_chord_label("C", false), "Ctrl+C");
    }
}

fn cmd_key(c: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(c),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    }
}

/// The window's runtime, with the app's key handler attached.
fn key_runtime(s: State) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.on_key = Some(on_key);
    rt.frame(0.0);
    rt
}

fn press_cmd(rt: &mut Runtime<State>, c: char) {
    rt.key(cmd_key(c));
    rt.frame(1.0 / 60.0);
}

fn alt_key(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            alt: true,
            ..Mods::default()
        },
    }
}

fn press_alt(rt: &mut Runtime<State>, key: Key) {
    rt.key(alt_key(key));
    rt.frame(1.0 / 60.0);
}

/// Two open tabs (one session each) in the Terminal view; the second is active.
fn two_tab_scene() -> State {
    let mut s = State::new(test_handle());
    s.view = View::Terminal;
    let first = seed_session(&mut s, "one", "/tmp");
    let second = seed_session(&mut s, "two", "/tmp");
    s.focus_session_tab(&first);
    s.focus_session_tab(&second);
    s
}

#[test]
fn cmd_t_starts_exactly_one_shell() {
    let mut rt = key_runtime(start_scene());
    press_cmd(&mut rt, 't');
    assert_eq!(rt.state.pending.len(), 1, "one session.create");
    assert!(matches!(
        &rt.state.pending[0],
        crate::sessions::Pending::Create { launch, .. } if launch.agent == "shell"
    ));
}

#[test]
fn cmd_digits_activate_the_nth_tab_and_a_missing_tab_does_nothing() {
    let mut rt = key_runtime(two_tab_scene());
    press_cmd(&mut rt, '1');
    assert_eq!(rt.state.active_tab, 0);
    press_cmd(&mut rt, '2');
    assert_eq!(rt.state.active_tab, 1);
    press_cmd(&mut rt, '9');
    assert_eq!(rt.state.active_tab, 1, "no ninth tab");
    assert_eq!(rt.state.view, View::Terminal);
}

#[test]
fn cmd_digit_in_the_editor_view_switches_only_when_the_tab_exists() {
    let mut rt = key_runtime(two_tab_scene());
    rt.update(|s, _| s.view = View::Editor);
    press_cmd(&mut rt, '9');
    assert_eq!(rt.state.view, View::Editor, "no ninth tab");
    press_cmd(&mut rt, '2');
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(rt.state.active_tab, 1);
}

#[test]
fn cmd_comma_opens_then_closes_settings() {
    let mut rt = key_runtime(editor_scene());
    press_cmd(&mut rt, ',');
    assert_eq!(rt.state.view, View::Settings);
    press_cmd(&mut rt, ',');
    assert_eq!(rt.state.view, View::Editor, "back where it was opened");
}

#[test]
fn closing_settings_goes_back_to_the_view_it_was_opened_from() {
    for start in [View::Bots, View::Editor, View::Terminal] {
        let mut rt = key_runtime(editor_scene());
        rt.update(move |s, _| s.view = start);
        press_cmd(&mut rt, ',');
        assert_eq!(rt.state.view, View::Settings, "from {start:?}");
        press_cmd(&mut rt, ',');
        assert_eq!(rt.state.view, start, "back to {start:?}");
    }
}

#[test]
fn cmd_comma_with_a_dirty_draft_raises_the_guard_instead() {
    let mut rt = key_runtime(dirty_scene());
    press_cmd(&mut rt, ',');
    assert!(rt.state.editor.guard.is_some(), "the draft guard is up");
    assert_eq!(rt.state.view, View::Editor, "the view did not switch");
}

#[test]
fn shortcuts_do_not_fire_under_a_confirmation_or_a_composition() {
    let mut s = two_tab_scene();
    s.sidebar_confirm = Some(crate::sidebar::SidebarConfirm::RemoveWorktree {
        project_id: "p1".into(),
        path: "/work/a/web".into(),
        name: "web".into(),
        dirty: Some(false),
        sessions: 0,
        discard: false,
    });
    let mut rt = key_runtime(s);
    press_cmd(&mut rt, 't');
    press_cmd(&mut rt, '1');
    press_cmd(&mut rt, ',');
    assert!(rt.state.pending.is_empty(), "no session starts");
    assert_eq!(rt.state.active_tab, 1, "no tab switch");
    assert_eq!(rt.state.view, View::Terminal, "no settings toggle");

    rt.update(|s, _| {
        s.sidebar_confirm = None;
        s.preedit = "vie".into();
    });
    press_cmd(&mut rt, 't');
    press_cmd(&mut rt, '1');
    press_cmd(&mut rt, ',');
    assert!(
        rt.state.pending.is_empty(),
        "no session starts while composing"
    );
    assert_eq!(rt.state.active_tab, 1);
    assert_eq!(rt.state.view, View::Terminal);
}

#[test]
fn cmd_t_is_consumed_by_the_app_before_the_terminal_sees_it() {
    let mut rt = key_runtime(two_tab_scene());
    rt.update(|s, tx| {
        assert!(on_key(s, &cmd_key('t'), tx), "the app takes ⌘T");
        assert!(
            !terminal_key(s, &cmd_key('t'), None),
            "the terminal never types a ⌘ chord"
        );
    });
}

#[test]
fn cmd_f_opens_the_terminals_find_bar_and_the_typing_stays_out_of_the_shell() {
    let mut s = two_tab_scene();
    let key = s.focused_session_key().expect("a focused pane");
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: b"build failed\r\n".to_vec(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let letter = KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods::default(),
    };
    let mut rt = key_runtime(s);
    rt.update(|s, tx| {
        assert!(!s.terminal_find_focused());
        assert!(
            on_key(s, &cmd_key('f'), tx),
            "⌘F belongs to the app in the Terminal view"
        );
        assert!(s.attachments[&key].find.open);
        assert!(s.terminal_find_focused());
        assert!(
            !on_key(s, &letter, tx),
            "the query takes the letter, the shell does not"
        );
        s.close_terminal_find(&key, tx);
        assert!(!s.attachments[&key].find.open);
        assert!(!s.terminal_find_focused());
        assert!(on_key(s, &letter, tx), "the shell types again");
    });
}

#[test]
fn the_find_bar_takes_the_typing_and_marks_the_matching_rows() {
    let mut s = two_tab_scene();
    let key = s.focused_session_key().expect("a focused pane");
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: b"compiling\r\nbuild failed\r\nretry the Build\r\n".to_vec(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let ink = s.ink;
    let att = s.attachments.get_mut(&key).unwrap();
    let lines = att.term.lines(&ink).to_vec();
    att.set_lines(&lines, &key);
    let mut rt = key_runtime(s);
    rt.frame(0.0);
    press_cmd(&mut rt, 'f');
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.role == "textbox" && e.label.as_deref() == Some("Find")),
        "the bar is drawn over the pane"
    );
    for ch in "build".chars() {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
    }
    rt.frame(1.0 / 60.0);
    let att = &rt.state.attachments[&key];
    assert_eq!(att.find.query.text, "build", "typing edits the query");
    assert_eq!(att.find.matches.len(), 2, "any case, both rows");
    assert_eq!(att.marks.iter().map(Vec::len).sum::<usize>(), 2);
    // The bar starts at the newest match, the one nearest the bottom row.
    assert_eq!(att.find.count_label(), "2 of 2");
}

#[test]
fn coming_back_to_a_tab_never_leaves_the_find_bar_swallowing_the_typing() {
    let mut s = State::new(test_handle());
    s.view = View::Terminal;
    let first = seed_session(&mut s, "one", "/tmp");
    let second = seed_session(&mut s, "two", "/tmp");
    s.focus_session_tab(&first);
    s.focus_session_tab(&second);
    let session = s.session_id(&second).unwrap();
    let (_tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    attach(&mut s, &second, term::Terminal::new(session, rx, ready_rx));
    let mut rt = key_runtime(s);
    rt.frame(0.0);
    press_cmd(&mut rt, 'f');
    assert!(rt.state.terminal_find_focused());
    rt.update(|s, _| s.focus_session_tab(&first));
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| s.focus_session_tab(&second));
    rt.frame(1.0 / 60.0);
    let says_focused = rt.state.terminal_find_focused();
    rt.key(KeyEvent {
        key: Key::Text("a".into()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    let typed = rt.state.attachments[&second].find.query.text == "a";
    assert_eq!(
        says_focused, typed,
        "the bar holds the keyboard exactly when the field takes the letter"
    );
}

#[test]
fn shortcuts_wait_behind_the_pickers_and_the_sidebar_menu() {
    type Block = fn(&mut State);
    let blocks: [(&str, Block); 3] = [
        ("the checkout picker", |s| {
            s.editor.checkout_picker.open = true
        }),
        ("the project picker", |s| {
            s.editor.project_picker.open = true
        }),
        ("the sidebar menu", |s| {
            s.open_menu(
                crate::sidebar::RowTarget::Project {
                    project_id: "p1".into(),
                },
                crate::sidebar::MenuKind::More,
            );
        }),
    ];
    for (what, block) in blocks {
        let mut s = two_tab_scene();
        block(&mut s);
        let mut rt = key_runtime(s);
        press_cmd(&mut rt, 't');
        press_cmd(&mut rt, '1');
        press_cmd(&mut rt, ',');
        assert!(
            rt.state.pending.is_empty(),
            "no session starts under {what}"
        );
        assert_eq!(rt.state.active_tab, 1, "no tab switch under {what}");
        assert_eq!(rt.state.view, View::Terminal, "no Settings under {what}");
    }
}

#[test]
fn shifted_and_option_chords_are_not_app_shortcuts() {
    let mut rt = key_runtime(start_scene());
    let view_before = rt.state.view;
    for mods in [
        Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            alt: true,
            ..Mods::default()
        },
    ] {
        rt.key(KeyEvent {
            key: Key::Command('t'),
            mods,
        });
        rt.frame(1.0 / 60.0);
    }
    rt.key(KeyEvent {
        key: Key::Command(','),
        mods: Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);

    assert!(rt.state.pending.is_empty(), "⇧⌘T and ⌥⌘T start no shell");
    assert_eq!(rt.state.view, view_before, "⇧⌘, does not toggle Settings");
}

#[test]
fn alt_digits_activate_the_nth_tab_like_cmd_digits() {
    let mut rt = key_runtime(two_tab_scene());
    press_alt(&mut rt, Key::Text("1".into()));
    assert_eq!(rt.state.active_tab, 0);
    press_alt(&mut rt, Key::Text("2".into()));
    assert_eq!(rt.state.active_tab, 1);
    press_alt(&mut rt, Key::Text("9".into()));
    assert_eq!(rt.state.active_tab, 1, "no ninth tab");
    assert_eq!(rt.state.view, View::Terminal);
}

#[test]
fn alt_arrows_cycle_tabs_and_wrap_around() {
    let mut rt = key_runtime(two_tab_scene());
    // two_tab_scene leaves the second tab active.
    press_alt(&mut rt, Key::Left);
    assert_eq!(rt.state.active_tab, 0);
    press_alt(&mut rt, Key::Left);
    assert_eq!(rt.state.active_tab, 1, "wraps to the last tab");
    press_alt(&mut rt, Key::Right);
    assert_eq!(rt.state.active_tab, 0, "wraps to the first tab");
    press_alt(&mut rt, Key::Right);
    assert_eq!(rt.state.active_tab, 1);
}

#[test]
fn alt_arrows_with_a_single_tab_fall_through_to_the_shell() {
    let mut s = start_scene();
    let session = seed_session(&mut s, "one", "/tmp");
    s.focus_session_tab(&session);
    let mut rt = key_runtime(s);
    rt.update(|s, tx| {
        assert!(
            !alt_shortcut(s, &alt_key(Key::Left), tx),
            "one tab: nothing to cycle, word motion reaches the shell"
        );
        assert!(!alt_shortcut(s, &alt_key(Key::Right), tx));
    });
    assert_eq!(rt.state.active_tab, 0);
}

#[test]
fn alt_up_down_walks_the_sidebar_rows_in_render_order() {
    let mut s = sidebar_scene();
    s.view = View::Terminal;
    let root_sess = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let wt_sess = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    let p2_sess = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    let loose = seed_session(&mut s, "loose", "/tmp");
    let mut rt = key_runtime(s);

    // The walk's list is the sidebar's own order: project, its root
    // sessions, the worktree group and each worktree's sessions, then
    // the next project — Unassigned last while no project is active.
    let keys: Vec<String> = crate::sidebar::rows(&rt.state)
        .iter()
        .map(|row| row.key.clone())
        .collect();
    assert_eq!(
        keys,
        vec![
            "sidebar-project:p1".to_string(),
            format!("sidebar-session:{root_sess}"),
            "sidebar-wtgroup:p1".to_string(),
            "sidebar-worktree:p1:0".to_string(),
            format!("sidebar-session:{wt_sess}"),
            "sidebar-worktree:p1:1".to_string(),
            "sidebar-project:p2".to_string(),
            format!("sidebar-session:{p2_sess}"),
            "sidebar-wtgroup:p2".to_string(),
            "sidebar-worktree:p2:0".to_string(),
            "sidebar-unassigned".to_string(),
            format!("sidebar-session:{loose}"),
        ]
    );

    // First press lands on the first row: p1's project row selects its
    // root checkout through the same guarded path a click takes — and
    // activating a project hides the Unassigned group, so the list
    // shrinks under the cursor.
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some("sidebar-project:p1")
    );
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert_eq!(rt.state.editor.checkout, Some(PathBuf::from("/work/a/web")));
    assert_eq!(
        crate::sidebar::rows(&rt.state).len(),
        10,
        "Unassigned is gone"
    );

    // Next is p1's root session: the row's own focus+show action.
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some(format!("sidebar-session:{root_sess}").as_str())
    );
    assert_eq!(
        rt.state.selected_session.as_deref(),
        Some(root_sess.as_str())
    );

    // The worktree group header is a row too: landing on it toggles —
    // closed, p1's worktree rows leave the list and the walk lands on
    // p2's project row.
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some("sidebar-wtgroup:p1")
    );
    assert_eq!(rt.state.worktree_groups.get("p1"), Some(&false));
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some("sidebar-project:p2")
    );
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p2"));

    // Back onto the header reopens the group; the next press enters
    // feat-a's checkout row, then its session.
    press_alt(&mut rt, Key::Up);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some("sidebar-wtgroup:p1")
    );
    assert_eq!(rt.state.worktree_groups.get("p1"), Some(&true));
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some("sidebar-worktree:p1:0")
    );
    assert_eq!(
        rt.state.editor.checkout,
        Some(PathBuf::from("/work/a/feat-a"))
    );
    press_alt(&mut rt, Key::Down);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some(format!("sidebar-session:{wt_sess}").as_str())
    );
    assert_eq!(rt.state.selected_session.as_deref(), Some(wt_sess.as_str()));
}

#[test]
fn alt_up_from_nowhere_lands_on_the_last_row() {
    let mut s = sidebar_scene();
    s.view = View::Terminal;
    let loose = seed_session(&mut s, "loose", "/tmp");
    let mut rt = key_runtime(s);
    // No project is active, so Unassigned and its session close the list.
    press_alt(&mut rt, Key::Up);
    assert_eq!(
        rt.state.sidebar_cursor.as_deref(),
        Some(format!("sidebar-session:{loose}").as_str())
    );
    assert_eq!(rt.state.selected_session.as_deref(), Some(loose.as_str()));
    assert_eq!(
        rt.state.active_workspace.as_deref(),
        Some(crate::data::UNASSIGNED_WORKSPACE)
    );
}

#[test]
fn alt_up_down_with_an_empty_sidebar_fall_through() {
    let mut s = State::new(test_handle());
    s.view = View::Terminal;
    let mut rt = key_runtime(s);
    rt.update(|s, tx| {
        assert!(!alt_shortcut(s, &alt_key(Key::Down), tx));
        assert!(!alt_shortcut(s, &alt_key(Key::Up), tx));
    });
    assert!(rt.state.sidebar_cursor.is_none());
}

#[test]
fn alt_chords_wait_behind_the_sidebar_menu() {
    let mut s = two_tab_scene();
    s.open_menu(
        crate::sidebar::RowTarget::Project {
            project_id: "p1".into(),
        },
        crate::sidebar::MenuKind::More,
    );
    let mut rt = key_runtime(s);
    press_alt(&mut rt, Key::Right);
    press_alt(&mut rt, Key::Text("1".into()));
    assert_eq!(rt.state.active_tab, 1, "no tab switch under the menu");
}

#[test]
fn alt_arrows_in_the_editor_view_are_left_to_word_motion() {
    let mut rt = key_runtime(two_tab_scene());
    rt.update(|s, _| s.view = View::Editor);
    rt.update(|s, tx| {
        assert!(!alt_shortcut(s, &alt_key(Key::Left), tx));
        assert!(!alt_shortcut(s, &alt_key(Key::Down), tx));
    });
    assert_eq!(rt.state.active_tab, 1);
}

#[test]
fn a_stale_preedit_does_not_block_shortcuts_outside_the_terminal() {
    let mut s = start_scene();
    s.view = View::Editor;
    s.preedit = "vie".into();
    let mut rt = key_runtime(s);
    press_cmd(&mut rt, 't');
    assert_eq!(
        rt.state.pending.len(),
        1,
        "⌘T still starts a shell in the Editor"
    );
}

#[test]
fn choosing_an_agent_in_the_new_tab_menu_requests_it_for_the_active_checkout() {
    let mut s = start_scene();
    s.editor.project_id = Some("p1".into());
    s.editor.checkout = Some(PathBuf::from("/work/a/web"));
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "new-tab-menu");
    settle(&mut rt);
    click_role(&mut rt, "option", "Claude Code");
    assert!(matches!(
        workspace_jobs(&rx).as_slice(),
        [Req::AgentArgv { agent, .. }] if agent == "claude"
    ));
    assert_eq!(rt.state.pending_argv.len(), 1);
    let pending = &rt.state.pending_argv[0];
    assert_eq!(pending.agent, "claude");
    assert_eq!(
        pending.target,
        crate::sidebar::RowTarget::Worktree {
            project_id: "p1".into(),
            path: "/work/a/web".into(),
        }
    );
}

#[test]
fn the_new_tab_menu_lists_each_account_and_launches_the_picked_one() {
    let mut s = start_scene();
    s.editor.project_id = Some("p1".into());
    s.editor.checkout = Some(PathBuf::from("/work/a/web"));
    s.data.accounts = Some(usage_view());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "new-tab-menu");
    settle(&mut rt);
    // Claude Code's accounts sit under one header, each row only its name:
    // the header is not an option, and Default (active) comes first.
    let options: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| e.role == "option")
        .filter_map(|e| e.label.clone())
        .collect();
    let default = options.iter().position(|label| label == "Default");
    let work = options.iter().position(|label| label == "work");
    assert!(default.is_some() && default < work, "{options:?}");
    assert!(
        !options.iter().any(|label| label == "Claude Code"),
        "{options:?}"
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Claude Code")),
        "the group header shows"
    );
    // Default is active, so its row starts it and "work" starts its own.
    click_role(&mut rt, "option", "work");
    let jobs = workspace_jobs(&rx);
    assert!(
        matches!(
            jobs.as_slice(),
            [Req::AgentArgv { agent, account: Some(account), cwd: Some(cwd), .. }]
                if agent == "claude" && account == "aa11bb22" && cwd == "/work/a/web"
        ),
        "{jobs:?}"
    );
}

#[test]
fn a_second_create_while_one_is_pending_enqueues_once() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    s.submit_workspace_create("Work");
    s.submit_workspace_create("Work");
    let creates = workspace_jobs(&rx)
        .into_iter()
        .filter(|req| matches!(req, Req::CreateWorkspace { .. }))
        .count();
    assert_eq!(creates, 1, "a double Enter sends one request");
}

#[test]
fn a_second_rename_while_one_is_pending_enqueues_once() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    s.submit_workspace_rename("w1", "Work");
    s.submit_workspace_rename("w1", "Work");
    let renames = workspace_jobs(&rx)
        .into_iter()
        .filter(|req| matches!(req, Req::RenameWorkspace { .. }))
        .count();
    assert_eq!(renames, 1, "a double Enter sends one request");
}

#[test]
fn the_next_submission_is_accepted_after_the_first_reply() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    s.submit_workspace_create("Work");
    let token = s.workspace_pending.expect("first submission in flight");
    s.apply_reply(reply(
        Req::CreateWorkspace {
            name: "Work".into(),
            token,
        },
        Err("a workspace named 'Work' already exists".into()),
    ));
    s.submit_workspace_create("Other");
    let creates = workspace_jobs(&rx)
        .into_iter()
        .filter(|req| matches!(req, Req::CreateWorkspace { .. }))
        .count();
    assert_eq!(creates, 2, "the second name is sent once the first settled");
}

#[test]
fn a_refused_selection_still_applies_and_says_it_was_not_saved() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    drop(rx);
    s.editor.backend = backend;
    s.select_workspace("w1");
    assert_eq!(s.workspace_id(), "w1", "the choice applies for this run");
    assert_eq!(
        s.notice.as_deref(),
        Some("the editor queue is full; the workspace choice was not saved")
    );
}

#[test]
fn a_refused_remove_keeps_the_selection_and_the_confirmation() {
    let mut s = State::new(test_handle());
    s.select_workspace("w1");
    s.workspace_remove_confirm = Some("w1".into());
    let (backend, rx) = crate::editor::backend::channel_backend();
    drop(rx);
    s.editor.backend = backend;
    s.remove_workspace("w1");
    assert_eq!(s.workspace_id(), "w1");
    assert_eq!(s.workspace_remove_confirm.as_deref(), Some("w1"));
    assert_eq!(
        s.notice.as_deref(),
        Some("the editor queue is full; try again")
    );
}

#[test]
fn a_refused_move_sets_the_notice() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    drop(rx);
    s.editor.backend = backend;
    s.move_project("p1", "w1");
    assert_eq!(
        s.notice.as_deref(),
        Some("the editor queue is full; try again")
    );
}

#[test]
fn a_usage_reply_stores_the_snapshot_and_accounts() {
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::Usage {
            previous: app_core::usage::UsageSnapshot::default(),
        },
        Ok(ReplyData::Usage {
            snapshot: Box::new(app_core::usage::UsageSnapshot {
                claude: app_core::usage::ClaudeUsage {
                    updated_at: Some(42),
                    ..Default::default()
                },
                ..Default::default()
            }),
            accounts: usage_view(),
            records: vec![app_core::usage_records::UsageRecord {
                id: "devin".to_string(),
                ..Default::default()
            }],
        }),
    ));
    assert!(s.data.usage.is_some());
    assert_eq!(s.data.usage.as_ref().unwrap().claude.updated_at, Some(42));
    assert_eq!(s.data.accounts.as_ref().unwrap().claude.items.len(), 2);
    assert_eq!(s.agent_usage.len(), 1, "the records come with the reply");
    assert_eq!(s.agent_usage[0].id, "devin");
}

#[test]
fn a_failed_account_mutation_leaves_the_cache_and_sets_the_notice() {
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::AccountRemove {
            agent: "claude".into(),
            id: "x".into(),
        },
        Err("boom".into()),
    ));
    assert!(s.data.accounts.is_none(), "cache mutates only on success");
    assert_eq!(s.notice.as_deref(), Some("boom"));
}

#[test]
fn a_set_active_reply_swaps_the_view_and_refreshes_usage() {
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::AccountSetActive {
            agent: "claude".into(),
            id: "aa11bb22".into(),
        },
        Ok(ReplyData::Accounts(usage_view())),
    ));
    assert!(s.data.accounts.is_some());
}

#[test]
fn an_add_reply_asks_for_the_new_accounts_sign_in() {
    let mut s = State::new(test_handle());
    // The reply carries the view `add` produced — the new account is
    // active, so it is the one sign-in is requested for.
    let mut view = usage_view();
    view.claude.active = "aa11bb22".into();
    s.apply_reply(reply(
        Req::AccountAdd {
            agent: "claude".into(),
            name: "work".into(),
            dir: "/accts/work".into(),
            token: 1,
        },
        Ok(ReplyData::Accounts(view)),
    ));
    assert_eq!(
        s.data.accounts.as_ref().unwrap().claude.active,
        "aa11bb22",
        "the added account is active"
    );
}

#[test]
fn a_sign_in_reply_opens_the_terminal_view() {
    let mut s = State::new(test_handle());
    s.view = View::Settings;
    s.apply_reply(reply(
        Req::AccountSignIn {
            agent: "devin".into(),
            id: "d1".into(),
        },
        Ok(ReplyData::SignIn {
            argv: vec!["/usr/bin/env".into(), "devin".into(), "auth".into()],
            cwd: "/tmp".into(),
            title: "Sign in · Work".into(),
        }),
    ));
    assert_eq!(s.view, View::Terminal);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn devin_account_view() -> app_core::accounts::AccountsView {
    let mut view = usage_view();
    view.devin.items.push(app_core::accounts::AccountView {
        id: "d1".into(),
        name: "Work".into(),
        dir: "/accts/devin work".into(),
        is_default: false,
        login: None,
        login_expired: false,
        unshared: Vec::new(),
    });
    view
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn adding_a_devin_account_requests_sign_in_for_that_provider() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let token = s.settings.begin_account_add();
    let mut view = devin_account_view();
    view.devin.active = "d1".into();
    s.apply_reply(reply(
        Req::AccountAdd {
            agent: "devin".into(),
            name: "Work".into(),
            dir: "/accts/devin work".into(),
            token,
        },
        Ok(ReplyData::Accounts(view)),
    ));
    assert!(matches!(
        workspace_jobs(&rx).as_slice(),
        [Req::AccountSignIn { agent, id }] if agent == "devin" && id == "d1"
    ));
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn devin_account_switcher_works_without_usage_and_preserves_old_labels() {
    let mut s = State::new(test_handle());
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    s.data.accounts = Some(devin_account_view());
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_key(&mut rt, "agents-button");
    settle(&mut rt);
    click_label(&mut rt, "Devin account Work");
    let select = workspace_jobs(&rx)
        .into_iter()
        .find(|req| matches!(req, Req::AccountSetActive { .. }))
        .expect("selecting Work enqueues a worker request");
    assert!(matches!(
        &select,
        Req::AccountSetActive { agent, id } if agent == "devin" && id == "d1"
    ));
    let mut updated = devin_account_view();
    updated.devin.active = "d1".into();
    rt.state
        .apply_reply(reply(select, Ok(ReplyData::Accounts(updated))));
    let accounts = rt.state.data.accounts.as_ref();
    assert_eq!(accounts.unwrap().devin.active, "d1");
    assert_eq!(
        data::account_name_of("devin", &["devin".into()], accounts).as_deref(),
        Some("Default")
    );
    assert_eq!(
        data::account_name_of(
            "devin",
            &[
                "/usr/bin/env".into(),
                "-u".into(),
                "WINDSURF_API_KEY".into(),
                "XDG_DATA_HOME=/accts/devin work".into(),
                "devin".into(),
            ],
            accounts,
        )
        .as_deref(),
        Some("Work")
    );
}

// -- launch correlation ---------------------------------------------------

/// Two launches in flight: each answer starts its own request. The
/// second answer landing first must not take the first one's context.
#[test]
fn two_launches_keep_their_own_answer() {
    let mut s = State::new(test_handle());
    let first_row = crate::sidebar::RowTarget::Worktree {
        project_id: "p1".into(),
        path: "/w/one".into(),
    };
    let second_row = crate::sidebar::RowTarget::Worktree {
        project_id: "p1".into(),
        path: "/w/two".into(),
    };
    s.request_session_argv(first_row, "claude".into());
    s.request_session_argv(second_row, "codex".into());
    assert_eq!(s.pending_argv.len(), 2, "both launches wait");

    let claude_token = s.pending_argv[0].token;
    let codex_token = s.pending_argv[1].token;

    // The codex answer lands first.
    let launch = s
        .resolved_launch(codex_token, vec!["codex".into()])
        .expect("the codex launch");
    assert_eq!(launch.agent, "codex");
    assert_eq!(launch.argv, vec!["codex".to_string()]);
    assert_eq!(launch.cwd, "/w/two", "the second row's checkout");
    assert_eq!(s.pending_argv.len(), 1, "the claude launch still waits");
    assert_eq!(s.pending_argv[0].token, claude_token);

    // The claude answer still starts its own launch — in its own row.
    let launch = s
        .resolved_launch(claude_token, vec!["claude".into()])
        .expect("the claude launch");
    assert_eq!(launch.agent, "claude");
    assert_eq!(launch.cwd, "/w/one", "the first row's checkout");
    assert!(s.pending_argv.is_empty());
}

/// The same agent asked for twice: the answers must not cross over.
#[test]
fn two_launches_of_the_same_agent_keep_their_own_row() {
    let mut s = State::new(test_handle());
    s.request_session_argv(
        crate::sidebar::RowTarget::Worktree {
            project_id: "p1".into(),
            path: "/w/one".into(),
        },
        "claude".into(),
    );
    s.request_session_argv(
        crate::sidebar::RowTarget::Worktree {
            project_id: "p1".into(),
            path: "/w/two".into(),
        },
        "claude".into(),
    );
    let first = s.pending_argv[0].token;
    let second = s.pending_argv[1].token;

    let launch = s
        .resolved_launch(first, vec!["claude-a".into()])
        .expect("the first launch");
    assert_eq!(launch.cwd, "/w/one");
    assert_eq!(launch.argv, vec!["claude-a".to_string()]);
    assert_eq!(
        s.pending_argv.len(),
        1,
        "the second launch keeps waiting for its own answer"
    );
    assert_eq!(s.pending_argv[0].token, second);
}

/// A refused launch must say why, and it must not consume another
/// request's launch context.
#[test]
fn a_failed_agent_argv_surfaces_the_error_and_keeps_the_other_launch() {
    let mut s = State::new(test_handle());
    s.request_session_argv(
        crate::sidebar::RowTarget::Project {
            project_id: "p1".into(),
        },
        "claude".into(),
    );
    s.request_session_argv(
        crate::sidebar::RowTarget::Project {
            project_id: "p2".into(),
        },
        "codex".into(),
    );
    let claude_token = s.pending_argv[0].token;
    let codex_token = s.pending_argv[1].token;

    s.apply_reply(reply(
        Req::AgentArgv {
            agent: "claude".into(),
            token: claude_token,
            account: None,
            cwd: None,
        },
        Err("the account folder /accts/work no longer exists".into()),
    ));
    assert_eq!(
        s.notice.as_deref(),
        Some("the account folder /accts/work no longer exists"),
        "the failure is visible"
    );
    assert_eq!(s.pending_argv.len(), 1, "the other launch still waits");
    assert_eq!(s.pending_argv[0].token, codex_token);
}

#[test]
fn a_sign_in_reply_launches_a_session_with_the_title() {
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::AccountSignIn {
            agent: "claude".into(),
            id: "aa11bb22".into(),
        },
        Ok(ReplyData::SignIn {
            argv: vec![
                "/usr/bin/env".into(),
                "CLAUDE_CONFIG_DIR=/a".into(),
                "claude".into(),
            ],
            cwd: "/a".into(),
            title: "Claude sign-in".into(),
        }),
    ));
    // The daemon isn't connected in tests: the launch is queued (or the
    // notice explains the refusal) — never a panic on the reply path.
    assert!(
        !s.pending.is_empty() || s.notice.is_some(),
        "the sign-in launch must at least be attempted"
    );
}

#[test]
fn a_sign_in_error_surfaces_as_the_notice() {
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::AccountSignIn {
            agent: "claude".into(),
            id: "x".into(),
        },
        Err("no account".into()),
    ));
    assert_eq!(s.notice.as_deref(), Some("no account"));
    assert!(s.pending.is_empty());
}

#[test]
fn the_stored_theme_restores_on_its_getsetting_reply() {
    let mut s = State::new(test_handle());
    assert_eq!(s.theme_choice, crate::theme::Theme::Dark);
    s.apply_reply(reply(
        Req::GetSetting {
            key: crate::theme::THEME_KEY.to_string(),
        },
        Ok(ReplyData::Setting(Some("dracula".into()))),
    ));
    assert_eq!(s.theme_choice, crate::theme::Theme::Dracula);
    // A missing row leaves the default alone.
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::GetSetting {
            key: crate::theme::THEME_KEY.to_string(),
        },
        Ok(ReplyData::Setting(None)),
    ));
    assert_eq!(s.theme_choice, crate::theme::Theme::Dark);
}

#[test]
fn the_stored_list_aside_side_restores_on_its_getsetting_reply() {
    let mut s = State::new(test_handle());
    assert_eq!(s.list_aside_side, crate::sidebar::Side::Left);
    s.apply_reply(reply(
        Req::GetSetting {
            key: crate::editor::files::LIST_ASIDE_SIDE_KEY.to_string(),
        },
        Ok(ReplyData::Setting(Some("right".into()))),
    ));
    assert_eq!(s.list_aside_side, crate::sidebar::Side::Right);
    // An unrecognized value falls back to Left.
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::GetSetting {
            key: crate::editor::files::LIST_ASIDE_SIDE_KEY.to_string(),
        },
        Ok(ReplyData::Setting(Some("corner".into()))),
    ));
    assert_eq!(s.list_aside_side, crate::sidebar::Side::Left);
}

#[test]
fn the_stored_scroll_speed_restores_on_its_getsetting_reply() {
    let mut s = State::new(test_handle());
    assert_eq!(s.scroll_speed, 1.0);
    s.apply_reply(reply(
        Req::GetSetting {
            key: settings::SCROLL_SPEED_KEY.to_string(),
        },
        Ok(ReplyData::Setting(Some("1.5".into()))),
    ));
    assert_eq!(s.scroll_speed, 1.5);
    // A missing row leaves the default alone.
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::GetSetting {
            key: settings::SCROLL_SPEED_KEY.to_string(),
        },
        Ok(ReplyData::Setting(None)),
    ));
    assert_eq!(s.scroll_speed, 1.0);
}

#[test]
fn the_done_sound_setting_restores_on_its_getsetting_reply() {
    let mut s = State::new(test_handle());
    assert!(s.sound_done, "absent means on");
    s.apply_reply(reply(
        Req::GetSetting {
            key: settings::SOUND_DONE_KEY.to_string(),
        },
        Ok(ReplyData::Setting(Some("0".into()))),
    ));
    assert!(!s.sound_done);
    // A missing row leaves the default alone.
    let mut s = State::new(test_handle());
    s.apply_reply(reply(
        Req::GetSetting {
            key: settings::SOUND_DONE_KEY.to_string(),
        },
        Ok(ReplyData::Setting(None)),
    ));
    assert!(s.sound_done);
}

#[test]
fn an_activity_flip_to_done_chimes_once() {
    let mut s = State::new(test_handle());
    s.window_focused = false;
    let reply_with = |activity: HashMap<String, app_core::activity::Activity>| {
        reply(
            Req::Activity {
                sessions: Vec::new(),
                previous: HashMap::new(),
            },
            Ok(ReplyData::Activity(activity)),
        )
    };
    let mut activity = HashMap::new();
    activity.insert("sess-1".to_string(), app_core::activity::Activity::Working);
    s.apply_reply(reply_with(activity.clone()));
    assert_eq!(crate::sound::test_plays(), 0, "working is not done");
    activity.insert("sess-1".to_string(), app_core::activity::Activity::Done);
    s.apply_reply(reply_with(activity.clone()));
    assert_eq!(crate::sound::test_plays(), 1, "the flip chimes");
    // Past the debounce, the same done state does not chime again.
    s.now_ms += 2_000;
    s.apply_reply(reply_with(activity));
    assert_eq!(crate::sound::test_plays(), 1);
    // Focused windows stay silent even on a fresh flip.
    s.window_focused = true;
    let mut next = HashMap::new();
    next.insert("sess-2".to_string(), app_core::activity::Activity::Done);
    s.apply_reply(reply_with(next));
    assert_eq!(crate::sound::test_plays(), 1);
}

#[test]
fn poll_usage_paces_the_worker_reads() {
    let mut s = State::new(test_handle());
    assert!(s.poll_usage(0.0), "the first read goes out");
    assert!(!s.poll_usage(1.0), "inside the 5 s window");
    assert!(!s.poll_usage(4.9));
    assert!(s.poll_usage(5.1), "the cadence allows the next read");
}

/// A running session's dot spins on the renderer's own clock: the poll
/// must not ask for a frame (or report a change) every tick for it.
#[test]
fn a_running_session_does_not_keep_the_poll_redrawing() {
    let mut s = State::new(test_handle());
    s.data.sessions.push(data::SessionView::new(
        protocol::session::SessionInfo {
            id: protocol::session::SessionId::new(),
            title: "shell".into(),
            argv: vec!["/bin/zsh".into()],
            cwd: "/work/repo".into(),
            state: protocol::session::SessionState::Running,
            pid: None,
            exit_code: None,
            error: None,
            started_at: 1_700_000_000_000,
            ended_at: None,
        },
        None,
    ));
    assert!(s.data.sessions[0].info.state.working());
    poll(&mut s, 0.0, &mut Tx::default());
    for tick in 1..=5 {
        let mut tx = Tx::default();
        assert!(!poll(&mut s, tick as f64 * 0.033, &mut tx), "tick {tick}");
    }
}

#[test]
fn theme_parse_and_resolve_follow_the_desktop() {
    use crate::theme::Theme;
    assert_eq!(Theme::parse("system"), Theme::System);
    assert_eq!(Theme::parse("one-dark"), Theme::OneDark);
    assert_eq!(Theme::parse("catppuccin-mocha"), Theme::CatppuccinMocha);
    assert_eq!(Theme::parse("dracula"), Theme::Dracula);
    assert_eq!(Theme::parse("nonsense"), Theme::Dark, "unknown → Dark+");
    assert_eq!(Theme::System.resolve(true), Theme::Dark);
    assert_eq!(Theme::System.resolve(false), Theme::Light);
    assert_eq!(Theme::Dracula.resolve(false), Theme::Dracula);
    assert_eq!(Theme::parse("github-dark"), Theme::GitHubDark);
    assert_eq!(Theme::parse("github-light"), Theme::GitHubLight);
    assert!(Theme::GitHubDark.dark());
    assert!(
        !Theme::GitHubLight.dark(),
        "GitHub Light uses the light kit"
    );
}

/// Every theme's secondary text stays readable on its background (WCAG AA,
/// 4.5:1), and the named themes carry their own kit, code hues and terminal
/// colours rather than Dark+'s.
#[test]
fn every_theme_reads_and_the_named_ones_carry_their_own_colours() {
    use crate::theme::{Ink, Theme};
    fn contrast(a: rune::Color, b: rune::Color) -> f32 {
        let (a, b) = (a.luminance(), b.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    let dark_plus = Theme::Dark.kit();
    for theme in Theme::OPTIONS {
        let ink = Ink::for_theme(theme);
        assert!(
            contrast(ink.muted, ink.bg) >= 4.5,
            "{}: muted text is {:.2}:1",
            theme.label(),
            contrast(ink.muted, ink.bg)
        );
        if matches!(theme, Theme::System | Theme::Dark | Theme::Light) {
            assert!(theme.syntax_hues().is_none());
            continue;
        }
        assert!(theme.syntax_hues().is_some(), "{}", theme.label());
        assert_ne!(theme.ansi16(), Theme::Dark.ansi16(), "{}", theme.label());
        assert_ne!(
            theme.kit().c.bg_base,
            dark_plus.c.bg_base,
            "{}: the kit follows the theme",
            theme.label()
        );
    }
    // Light's terminal white and yellow are dark enough to read on paper.
    let light = Theme::Light.ansi16();
    assert_ne!(light[7], Theme::Dark.ansi16()[7]);
}

/// The Agents dropdown mounts only while it is open, and needs neither an
/// accounts view nor usage data to do so.
#[test]
fn the_agents_usage_dropdown_mounts_only_while_open() {
    let mut s = State::new(test_handle());
    let mut layer = Vec::new();
    assert!(chrome::usage_menu_layer(&s, &mut layer).is_none());
    assert!(layer.is_empty());
    s.usage_menu = Some("agents".to_string());
    assert!(chrome::usage_menu_layer(&s, &mut layer).is_some());
    assert!(!layer.is_empty(), "the popover goes on the overlay layer");
    s.data.accounts = Some(usage_view());
    assert!(chrome::usage_menu_layer(&s, &mut layer).is_some());
}

/// The Settings page alone, so its controls can be counted.
fn settings_view(s: &State, _cx: &mut Cx<State>) -> El {
    settings::view(s, &s.ink)
}

/// Default has no sign-in of its own — the core refuses it — so the
/// Accounts section must not offer the button for it.
#[test]
fn the_default_account_has_no_sign_in_button() {
    let mut s = State::new(test_handle());
    s.settings.section = crate::settings::Section::Accounts;
    // The view: Default plus one named Claude account, and Codex with
    // Default only.
    s.data.accounts = Some(usage_view());
    let mut rt = Runtime::new(s, settings_view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let sign_ins = els(&rt)
        .iter()
        .filter(|element| element.label.as_deref() == Some("Sign in"))
        .count();
    assert_eq!(sign_ins, 1, "only the named account can sign in");
}

/// An expired login says so on its row and offers Sign in, Default's too,
/// and nothing else in its place: no Check login, no Switch login.
#[test]
fn an_expired_login_shows_sign_in_on_its_row() {
    let mut s = State::new(test_handle());
    s.view = crate::View::Settings;
    s.settings.section = crate::settings::Section::Accounts;
    let mut accounts = usage_view();
    for item in &mut accounts.claude.items {
        item.login = Some(format!("{}@example.com", item.name));
        item.login_expired = true;
    }
    accounts.codex.items[0].login = Some("me@example.com".into());
    s.data.accounts = Some(accounts);
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let sign_ins = els(&rt)
        .iter()
        .filter(|element| element.label.as_deref() == Some("Sign in"))
        .count();
    assert_eq!(sign_ins, 2, "both expired Claude rows offer Sign in");
    let expired = els(&rt)
        .iter()
        .filter(|element| element.text.as_deref() == Some("login expired"))
        .count();
    assert_eq!(expired, 2, "each expired row says so");
    click_key(&mut rt, "settings-account-more:claude:aa11bb22");
    settle(&mut rt);
    for gone in ["Check login", "Switch login"] {
        assert!(
            !els(&rt).iter().any(|e| e.label.as_deref() == Some(gone)),
            "an expired row's menu has no {gone}"
        );
    }
}

/// An account row keeps one button at most: Sign in while it has no login.
/// The dot picks the account for new tabs, and the rest waits in its menu.
#[test]
fn an_account_row_keeps_one_button_and_puts_the_rest_in_its_menu() {
    let mut s = State::new(test_handle());
    s.view = crate::View::Settings;
    s.settings.section = crate::settings::Section::Accounts;
    let mut accounts = usage_view();
    accounts.claude.items[0].login = Some("me@example.com".into());
    accounts.claude.items[1].login = Some("work@example.com".into());
    s.data.accounts = Some(accounts);
    let (backend, rx) = crate::editor::backend::channel_backend();
    s.editor.backend = backend;
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    for gone in [
        "Check login",
        "Set active",
        "Re-auth",
        "Rename",
        "Remove",
        "Sign in",
    ] {
        assert!(
            element_with(&rt, "button", gone).is_none(),
            "{gone} left the signed-in rows"
        );
    }
    // Goko reads Default's login itself, so its row has nothing to offer.
    assert!(
        !els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("settings-account-more:claude:default"))
    );
    click_key(&mut rt, "settings-account-more:claude:aa11bb22");
    settle(&mut rt);
    for item in ["Switch login", "Rename", "Remove…"] {
        assert!(
            els(&rt).iter().any(|e| e.label.as_deref() == Some(item)),
            "the menu offers {item}"
        );
    }
    click_label(&mut rt, "Rename");
    settle(&mut rt);
    assert!(
        rt.state.settings.account_menu.is_none(),
        "a pick closes the menu"
    );
    // The work row's dot makes it the account new tabs use.
    click_key(&mut rt, "settings-account-use:claude:aa11bb22");
    assert!(
        workspace_jobs(&rx)
            .iter()
            .any(|req| matches!(req, Req::AccountSetActive { agent, id } if agent == "claude" && id == "aa11bb22")),
        "the dot sets the account active"
    );
}

/// An open combobox reports `expanded` on its trigger — the chevron
/// and the a11y state come from the same flag.
#[test]
fn an_open_combobox_reports_expanded_on_its_trigger() {
    let mut s = State::new(test_handle());
    s.settings.section = crate::settings::Section::Editor;
    let mut rt = Runtime::new(s, settings_view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let expanded = |rt: &Runtime<State>| {
        els(rt)
            .iter()
            .find(|e| e.key.as_deref() == Some("settings-indent-value-trigger"))
            .expect("the indent picker mounts")
            .expanded
    };
    assert_eq!(expanded(&rt), Some(false), "closed reports collapsed");
    click_key(&mut rt, "settings-indent-value-trigger");
    assert!(rt.state.settings.indent_picker.open, "press opens the list");
    assert_eq!(expanded(&rt), Some(true), "open reports expanded");
}

/// Settings → Updates names the running version, and offers the install
/// command only once a newer release is known.
#[test]
fn settings_updates_shows_the_version_and_the_install_command_when_one_is_out() {
    let page = |status: update::Status| {
        let mut s = State::new(test_handle());
        s.settings.section = crate::settings::Section::Updates;
        s.update = status;
        let mut rt = Runtime::new(s, settings_view, (1512.0, 814.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let infos = els(&rt);
        let has = |wanted: &str| {
            infos
                .iter()
                .any(|e| e.label.as_deref() == Some(wanted) || e.text.as_deref() == Some(wanted))
        };
        (
            has(&format!("Goko {}", update::CURRENT)),
            has("Check for updates"),
            has("Copy install command"),
            has("Goko 9.9.9 is available."),
        )
    };
    let (version, check, copy, said) = page(update::Status::UpToDate);
    assert!(
        version && check,
        "the version and the check button are always there"
    );
    assert!(!copy && !said, "nothing to install yet");
    let (version, _, copy, said) = page(update::Status::Available("9.9.9".into()));
    assert!(
        version && copy && said,
        "the new release comes with the command"
    );
}

/// Where this copy can be replaced, a found release offers "Update now" in
/// place of the command, and shows what changed in it.
#[test]
fn settings_updates_offers_update_now_and_the_release_notes() {
    let page = |dir: Option<std::path::PathBuf>, status: update::Status| {
        let mut s = State::new(test_handle());
        s.settings.section = crate::settings::Section::Updates;
        s.update = status;
        s.update_dir = dir;
        let mut rt = Runtime::new(s, settings_view, (1512.0, 814.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let infos = els(&rt);
        let has = |wanted: &str| {
            infos
                .iter()
                .any(|e| e.label.as_deref() == Some(wanted) || e.text.as_deref() == Some(wanted))
        };
        (
            has("Update now"),
            has("Copy install command"),
            has("What's new in Goko 9.9.9"),
            has("• Find in the terminal"),
        )
    };
    let release = || update::Release {
        version: "9.9.9".into(),
        notes: "### Added\n\n- Find in the `terminal`".into(),
    };
    let here = Some(std::env::temp_dir());
    let (now, copy, heading, bullet) = page(here.clone(), update::Status::Available(release()));
    assert!(
        now && !copy,
        "this copy can be replaced, so no command to paste"
    );
    assert!(heading && bullet, "the notes say what changed");
    let (now, copy, ..) = page(None, update::Status::Available(release()));
    assert!(
        !now && copy,
        "a copy that cannot be replaced gets the command"
    );
    let (now, _, heading, _) = page(here.clone(), update::Status::Installing(release()));
    assert!(!now && heading, "no second install while one runs");
    let (_, _, heading, _) = page(here, update::Status::Available("9.9.9".into()));
    assert!(!heading, "a release without notes shows none");
}

// -- Terminal row geometry ------------------------------------------------

/// The rows pane `pane_key`'s grid draws, each its text and where it is
/// drawn, plus the pane cell's own rect — a pane holds one terminal's grid.
fn pane_rows(rt: &Runtime<State>, pane_key: &str) -> (Vec<(String, [f32; 4])>, [f32; 4]) {
    let want = format!("pane:{}", panes::pane_id(pane_key));
    let els = els(rt);
    let cell = els
        .iter()
        .position(|e| e.key.as_deref() == Some(want.as_str()))
        .expect("the pane cell is mounted");
    // The grid draws its rows one cell line apart from its own top.
    let grid = grid_rect(rt, pane_key);
    let (_, line_h) = term::cell_metrics();
    let rows = rt
        .state
        .attachments
        .get(pane_key)
        .map(|att| {
            att.lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let top = grid[1] + i as f32 * line_h;
                    (line.text(), [grid[0], top, grid[2], line_h])
                })
                // Rows past the grid's height are clipped, not drawn.
                .filter(|(_, rect)| rect[1] + rect[3] <= grid[1] + grid[3] + 0.5)
                .collect()
        })
        .unwrap_or_default();
    (rows, els[cell].rect)
}

/// Where pane `pane_key`'s terminal grid was laid out.
fn grid_rect(rt: &Runtime<State>, pane_key: &str) -> [f32; 4] {
    let want = format!("grid:{}", panes::pane_id(pane_key));
    let grid = els(rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some(want.as_str()))
        .expect("the pane's grid is mounted");
    assert_eq!(grid.role, "terminal");
    grid.rect
}

/// The rows any mounted terminal grid draws whose text starts with
/// `prefix`, each its text and where it is drawn, top to bottom. The grid
/// draws a pane's rows as one element, so a row has no element of its own.
fn terminal_rows(rt: &Runtime<State>, prefix: &str) -> Vec<(String, [f32; 4])> {
    let mounted = els(rt);
    let mut keys: Vec<&String> = rt
        .state
        .attachments
        .keys()
        .filter(|key| {
            let want = format!("grid:{}", panes::pane_id(key));
            mounted
                .iter()
                .any(|e| e.key.as_deref() == Some(want.as_str()))
        })
        .collect();
    keys.sort();
    let mut rows: Vec<(String, [f32; 4])> = keys
        .into_iter()
        .flat_map(|key| pane_rows(rt, key).0)
        .filter(|(text, _)| text.starts_with(prefix))
        .collect();
    rows.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
    rows
}

/// A frame like the agent TUI draws: styled banner lines (colour runs,
/// spaces to wrap at, and 'W's wider than the measured cell), a blank
/// stretch, then home. 'W' shapes wider than the cell in the test
/// fonts — what a real frame's wide glyphs do — so a wrapping row is
/// reproduced, not hoped for.
fn feed_tui_frame(tx: &mpsc::Sender<daemon::Output>, seq: &mut u64) {
    let mut data = Vec::new();
    for _ in 0..6 {
        data.extend_from_slice("\u{1b}[31m".as_bytes());
        data.extend_from_slice("W ".repeat(60).as_bytes());
        data.extend_from_slice("\u{1b}[32m".as_bytes());
        data.extend_from_slice("W ".repeat(60).as_bytes());
        data.extend_from_slice("\u{1b}[0m\r\n".as_bytes());
    }
    data.extend_from_slice("\r\n".repeat(4).as_bytes());
    data.extend_from_slice("\u{1b}[H".as_bytes());
    let len = data.len() as u64;
    tx.send(daemon::Output { seq: *seq, data }).unwrap();
    *seq += len;
}

/// Address the input prompt onto the grid's last line — where a
/// full-screen program keeps its input frame.
fn feed_last_row_marker(tx: &mpsc::Sender<daemon::Output>, seq: &mut u64, row: usize) {
    let data = format!("\u{1b}[{row};1H\u{276f} PROMPT-MARKER").into_bytes();
    let len = data.len() as u64;
    tx.send(daemon::Output { seq: *seq, data }).unwrap();
    *seq += len;
}

/// The terminal's rows inside a column deliberately narrower than the
/// text: the same mount the pane gives, squeezed.
fn narrow_term_view(s: &State, _cx: &mut Cx<State>) -> El {
    let (cell_w, line_h) = term::cell_metrics();
    let grid = s.attachments.values().next().map(|att| {
        let rows = att.grid.borrow_mut().rows(
            &att.lines, &att.links, &att.marks, None, &s.ink, cell_w, line_h,
        );
        term::term_grid(att.term.size().0, rows, &s.ink).key("narrow-grid")
    });
    col().w(220.0).min_h(0.0).children(grid)
}

#[test]
fn a_terminal_row_stays_one_cell_line_wide_or_not() {
    // Every drawn grid row is a single line: `rich` wrapped a row
    // wider than the pane onto a second line, and the extra height
    // pushed the grid's bottom rows — a TUI's input frame — out of
    // view. Narrow the column under the rows to force the check.
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let mut seq = 0u64;
    feed_tui_frame(&tx, &mut seq);
    terminal.feed();
    attach(&mut s, &key, terminal);
    let ink = s.ink;
    let lines = s
        .attachments
        .get_mut(&key)
        .unwrap()
        .term
        .lines(&ink)
        .to_vec();
    assert!(
        lines.iter().any(|l| l.text().contains("W W")),
        "the styled rows fed the grid"
    );
    s.attachments.get_mut(&key).unwrap().set_lines(&lines, &key);

    let rows = lines.len();
    let mut rt = Runtime::new(s, narrow_term_view, (400.0, 300.0), Env::new(true, 2.0));
    rt.frame(0.0);
    // The grid is its rows' cell lines tall however narrow its column: a row
    // never wraps onto a second line.
    let (_, line_h) = term::cell_metrics();
    let grid = els(&rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some("narrow-grid"))
        .expect("the grid is mounted");
    assert!(
        (grid.rect[3] - rows as f32 * line_h).abs() < 0.5,
        "the grid is {:.1}pt tall for {rows} rows of {line_h}pt",
        grid.rect[3]
    );
}

#[test]
fn the_pane_ends_inside_the_window() {
    for (w, h) in [(963.0, 780.0), (1512.0, 814.0), (900.0, 560.0)] {
        let mut s = State::new(test_handle());
        let key = seed_session(&mut s, "claude", "/work/repo");
        s.focus_session_tab(&key);
        let session = s.session_id(&key).unwrap();
        let (_tx, rx) = mpsc::channel();
        let (_ready_tx, ready_rx) = mpsc::channel();
        let terminal = term::Terminal::new(session, rx, ready_rx);
        attach(&mut s, &key, terminal);
        let pk = key.clone();
        let mut rt = Runtime::new(s, view, (w, h), Env::new(true, 2.0));
        rt.poll = Some(poll);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        // The tab bar and controls sit above the pane: it must take
        // what they leave, not the whole column's height.
        let (_, rect) = pane_rows(&rt, &pk);
        assert!(
            rect[1] + rect[3] <= h + 0.5,
            "the pane runs below the window at {w}x{h}: {rect:?}"
        );
    }
}

#[test]
fn the_wheel_over_a_pane_scrolls_its_history() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..200).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let top = |rt: &mut Runtime<State>| {
        let mut text = String::new();
        rt.update(|s, _| text = s.attachments[&pane_key].lines[0].text());
        text.trim_end().to_string()
    };
    let live = top(&mut rt);
    rt.wheel_event(rune::WheelEvent::new(0.0, 160.0).at(700.0, 400.0));
    rt.frame(1.0 / 60.0);
    let up = top(&mut rt);
    assert_ne!(up, live, "the wheel moved the view into the history");
    rt.update(|s, _| {
        let ev = rune::KeyEvent {
            key: rune::Key::Text("a".into()),
            mods: rune::Mods::default(),
        };
        assert!(
            terminal_key(s, &ev, None),
            "the key reached the live session"
        );
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(top(&mut rt), live, "typing returned to the live screen");
}

#[test]
fn files_dropped_on_a_pane_are_typed_into_its_session() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..200).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let top = |rt: &mut Runtime<State>| {
        let mut text = String::new();
        rt.update(|s, _| text = s.attachments[&pane_key].lines[0].text());
        text.trim_end().to_string()
    };
    let live = top(&mut rt);
    rt.wheel_event(rune::WheelEvent::new(0.0, 160.0).at(700.0, 400.0));
    rt.frame(1.0 / 60.0);
    assert_ne!(top(&mut rt), live, "the view is in the history");

    let file = std::path::PathBuf::from("/tmp/a b.txt");
    rt.drag_files(vec![file.clone()], Some((700.0, 400.0)));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.drop_pane.as_deref(),
        Some(key.as_str()),
        "the pane shows the drop ring"
    );
    rt.drop_files(vec![file], Some((700.0, 400.0)));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.drop_pane, None, "the ring went with the drop");
    assert_eq!(top(&mut rt), live, "the drop typed into the live session");
}

#[test]
fn a_working_session_row_shows_rune_kits_spinner_in_place_of_its_icon() {
    let mut s = sidebar_scene();
    let key = seed_session(&mut s, "agent", "/work/a/web");
    s.focus_session_tab(&key);
    s.activity
        .insert(key.clone(), app_core::activity::Activity::Working);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let row = format!("sidebar-session:{key}");
    // The radar's 25 dots (`d0`–`d24`) mount inside the session's row.
    let dots = |rt: &Runtime<State>| {
        els(rt)
            .iter()
            .filter(|e| {
                e.path.contains(&row) && e.key.as_deref().is_some_and(|k| k.starts_with('d'))
            })
            .count()
    };
    assert_eq!(dots(&rt), 25, "the working row draws the spinner");

    // Done: the agent icon and its green dot come back.
    rt.update(|s, _| {
        s.activity
            .insert(key.clone(), app_core::activity::Activity::Done);
    });
    // The spinner fades out through its exit presence first (~0.3 s).
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(dots(&rt), 0, "a finished row has no spinner");
}

#[test]
fn the_terminal_hands_keyboard_focus_back_from_chrome_rows() {
    // Rune focus left on a pressable eats Space — it re-fires
    // `on_press` — before `on_key` sees it. A chrome press yields the
    // focus in the same frame, so the keystroke reaches the terminal.
    let mut s = sidebar_scene();
    let key = seed_session(&mut s, "agent", "/work/a/web");
    s.focus_session_tab(&key);
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    // Click the tab pill left of centre — on the title, away from the
    // close X — the way a stray click lands focus on chrome.
    let tab_key = format!("tab:tab-{key}");
    let tab = els(&rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some(tab_key.as_str()))
        .expect("the session's tab pill mounted");
    let (x, y) = (tab.rect[0] + 24.0, tab.rect[1] + tab.rect[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let stuck: Vec<_> = els(&rt)
        .iter()
        .filter(|e| e.focused)
        .map(|e| (e.key.clone(), e.role, e.path.clone()))
        .collect();
    assert!(stuck.is_empty(), "chrome kept rune focus: {stuck:?}");
}

#[test]
fn dragging_across_terminal_rows_selects_them_and_cmd_c_copies() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..60).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let rows: Vec<[f32; 4]> = terminal_rows(&rt, "row")
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    assert!(rows.len() > 4, "terminal rows are laid out: {}", rows.len());
    let (first, last) = (rows[1], rows[rows.len() - 2]);
    let (x0, y0) = (first[0] + 2.0, first[1] + first[3] / 2.0);
    let (x1, y1) = (last[0] + 20.0, last[1] + last[3] / 2.0);
    rt.pointer_down(x0, y0);
    rt.pointer_move((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    rt.pointer_move(x1, y1);
    rt.pointer_up(x1, y1);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.attachments[&key].term.selection_text().is_some(),
        "the drag selected rows"
    );
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    let copied = rt
        .copy_request
        .as_ref()
        .map(|w| w.content().text().to_owned())
        .unwrap_or_default();
    assert!(copied.contains("row"), "copied {copied:?}");
    assert!(copied.contains('\n'), "several rows: {copied:?}");
    assert!(
        copied.lines().all(|l| l == l.trim_end()),
        "no grid padding: {copied:?}"
    );
    assert_eq!(rt.state.notice.as_deref(), Some("Copied to clipboard"));
}

/// A drag along one drawn row selects that row's text, not a neighbour's:
/// the pointer's row is the row drawn under it.
#[test]
fn dragging_along_one_row_selects_exactly_that_row() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..60).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let (cell_w, _) = term::cell_metrics();
    let rows: Vec<(String, [f32; 4])> = terminal_rows(&rt, "row")
        .into_iter()
        .map(|(text, rect)| (text.trim_end().to_string(), rect))
        .collect();
    assert!(rows.len() > 6, "terminal rows are laid out: {}", rows.len());
    for (text, rect) in [&rows[2], &rows[rows.len() / 2], &rows[rows.len() - 2]] {
        let y = rect[1] + rect[3] / 2.0;
        let (x0, x1) = (rect[0] + 2.0, rect[0] + text.len() as f32 * cell_w - 2.0);
        rt.pointer_move(x0, y);
        rt.pointer_down(x0, y);
        rt.pointer_move((x0 + x1) / 2.0, y);
        rt.pointer_move(x1, y);
        rt.pointer_up(x1, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.attachments[&key].term.selection_text().as_deref(),
            Some(text.as_str()),
            "the drag along {text:?} selected another row"
        );
        // Far enough in time that the next press starts a new click run.
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }
}

#[test]
fn a_finished_selection_copies_without_cmd_c() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..60).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let rows: Vec<[f32; 4]> = terminal_rows(&rt, "row")
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    let (first, last) = (rows[1], rows[rows.len() - 2]);
    let (x0, y0) = (first[0] + 2.0, first[1] + first[3] / 2.0);
    let (x1, y1) = (last[0] + 20.0, last[1] + last[3] / 2.0);
    rt.pointer_down(x0, y0);
    rt.pointer_move((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    rt.pointer_move(x1, y1);
    // Mid-drag frames hear the change as `dragging`: nothing copies yet.
    rt.frame(1.0 / 60.0);
    assert!(
        rt.copy_request.is_none(),
        "a drag in progress must not copy"
    );
    rt.pointer_up(x1, y1);
    rt.frame(1.0 / 60.0);
    let copied = rt
        .copy_request
        .as_ref()
        .map(|w| w.content().text().to_owned())
        .unwrap_or_default();
    assert!(copied.contains("row"), "release copied {copied:?}");
    assert!(copied.contains('\n'), "several rows: {copied:?}");
    assert!(
        copied.lines().all(|l| l == l.trim_end()),
        "no grid padding: {copied:?}"
    );
    assert_eq!(rt.state.notice.as_deref(), Some("Copied to clipboard"));
}

/// A pane whose program captures the mouse (`prefix` turns the mode on)
/// over 60 numbered rows, mounted with the poll running.
fn captured_pane_runtime(prefix: &str) -> Runtime<State> {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let rows: String = (0..60).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: format!("{prefix}{rows}").into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    rt
}

/// Drag from the second shown row to the second-to-last and release.
fn drag_across_rows(rt: &mut Runtime<State>) {
    let rows: Vec<[f32; 4]> = terminal_rows(rt, "row")
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    let (first, last) = (rows[1], rows[rows.len() - 2]);
    let (x0, y0) = (first[0] + 2.0, first[1] + first[3] / 2.0);
    let (x1, y1) = (last[0] + 20.0, last[1] + last[3] / 2.0);
    rt.pointer_down(x0, y0);
    rt.pointer_move((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    rt.pointer_move(x1, y1);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x1, y1);
    rt.frame(1.0 / 60.0);
}

/// A drag that leaves the pane at the top scrolls the history and keeps
/// selecting, so the copy holds rows that were never on screen together.
#[test]
fn dragging_past_the_top_scrolls_and_selects_into_the_history() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..200).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let rows: Vec<[f32; 4]> = terminal_rows(&rt, "row")
        .into_iter()
        .map(|(_, rect)| rect)
        .collect();
    let (top, bottom) = (rows[0], rows[rows.len() - 2]);
    let x = bottom[0] + 20.0;
    let y = bottom[1] + bottom[3] / 2.0;
    rt.pointer_down(x, y);
    rt.pointer_move(x, y - 20.0);
    for _ in 0..8 {
        rt.pointer_move(x, top[1] - 30.0);
    }
    rt.pointer_up(x, top[1] - 30.0);
    rt.frame(1.0 / 60.0);
    let term = &rt.state.attachments[&key].term;
    assert!(term.display_offset() > 0, "the view scrolled into history");
    let text = term.selection_text().unwrap_or_default();
    assert!(
        text.lines().count() > rows.len(),
        "more rows than one screen: {}",
        text.lines().count()
    );
}

/// Claude Code's fullscreen mode asks for every motion (?1003) on the
/// alternate screen. While the button is held, each move must reach it as
/// a drag (button 0 held, code 32), never also as a bare hover (code 35):
/// a hover says no button is down, which ends its selection mid-drag.
#[test]
fn a_drag_on_the_alt_screen_never_reports_a_buttonless_move() {
    let mode = "\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
    let mut rt = captured_pane_runtime(mode);
    rt.update(|s, _| s.mouse_sent.clear());
    drag_across_rows(&mut rt);
    let sent: Vec<String> = rt
        .state
        .mouse_sent
        .iter()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    let press = sent
        .iter()
        .position(|r| r.starts_with("\x1b[<0;") && r.ends_with('M'));
    let release = sent.iter().rposition(|r| r.ends_with('m'));
    let (Some(press), Some(release)) = (press, release) else {
        panic!("no press and release reported: {sent:?}");
    };
    let held = &sent[press..release];
    assert!(
        held.iter().any(|r| r.starts_with("\x1b[<32;")),
        "the drag reported its moves: {sent:?}"
    );
    assert!(
        !held.iter().any(|r| r.starts_with("\x1b[<35;")),
        "a bare hover went out while the button was held: {sent:?}"
    );
}

#[test]
fn a_drag_selects_and_copies_while_the_program_captures_the_mouse() {
    let mode = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
    let copied = |rt: &Runtime<State>| {
        rt.copy_request
            .as_ref()
            .map(|w| w.content().text().to_owned())
            .unwrap_or_default()
    };
    // A plain drag selects, and its release copies.
    let mut rt = captured_pane_runtime(mode);
    drag_across_rows(&mut rt);
    let text = copied(&rt);
    assert!(
        text.contains("row") && text.contains('\n'),
        "drag copied {text:?}"
    );

    // Shift selects too, and takes the clicks back from the program.
    let mut rt = captured_pane_runtime(mode);
    rt.update(|s, _| {
        s.editor.set_modifiers(Mods {
            shift: true,
            ..Mods::default()
        })
    });
    rt.frame(1.0 / 60.0);
    drag_across_rows(&mut rt);
    assert!(copied(&rt).contains("row"), "shift-drag copied");

    // On the alternate screen (Claude Code's fullscreen mode) there is no history
    // to select in: the program gets a plain drag, and scrolls and selects itself.
    let mut rt = captured_pane_runtime(&format!("\x1b[?1049h{mode}"));
    drag_across_rows(&mut rt);
    assert!(
        rt.copy_request.is_none(),
        "an alt-screen drag selected locally"
    );

    // Option hands the drag to the program: nothing is selected locally.
    let mut rt = captured_pane_runtime(mode);
    rt.update(|s, _| {
        s.editor.set_modifiers(Mods {
            alt: true,
            ..Mods::default()
        })
    });
    rt.frame(1.0 / 60.0);
    drag_across_rows(&mut rt);
    assert!(rt.copy_request.is_none(), "a captured drag copied");
}

#[test]
fn a_program_copy_on_the_shown_pane_reaches_the_clipboard() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let terminal = term::Terminal::new(session, rx, ready_rx);
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    // The live stream starts with the daemon's paint; then the program
    // copies its own selection with OSC 52 ("copied" in base64).
    tx.send(daemon::Output {
        seq: protocol::frame::PAINT_SEQ,
        data: b"\x1bc".to_vec(),
    })
    .unwrap();
    tx.send(daemon::Output {
        seq: 0,
        data: b"\x1b]52;c;Y29waWVk\x07".to_vec(),
    })
    .unwrap();
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.copy_request
            .as_ref()
            .map(|w| w.content().text().to_owned())
            .as_deref(),
        Some("copied")
    );
}

#[test]
fn a_trackpad_scrolls_the_history_even_with_rows_selected() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..200).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let top = |rt: &mut Runtime<State>| {
        let mut text = String::new();
        rt.update(|s, _| text = s.attachments[&pane_key].lines[0].text());
        text.trim_end().to_string()
    };
    let live = top(&mut rt);
    rt.pointer_down(560.0, 300.0);
    rt.pointer_move(600.0, 380.0);
    rt.pointer_move(640.0, 460.0);
    rt.pointer_up(640.0, 460.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.attachments[&pane_key]
            .term
            .selection_text()
            .is_some(),
        "rows are selected"
    );
    for ph in [
        rune::GesturePhase::Began,
        rune::GesturePhase::Moved,
        rune::GesturePhase::Moved,
        rune::GesturePhase::Ended,
    ]
    .into_iter()
    {
        rt.wheel_event(
            rune::WheelEvent::new(0.0, 12.0)
                .at(700.0, 400.0)
                .phase(ph)
                .precise(true),
        );
        rt.frame(1.0 / 60.0);
    }
    assert_ne!(
        top(&mut rt),
        live,
        "trackpad scrolled, selected {:?}",
        rt.state.attachments[&pane_key].term.selection_text()
    );
}

#[test]
fn a_terminal_link_opens_on_click_and_never_takes_tab() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: b"see nope/zzz.rs:3 now\r\n".to_vec(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let row = terminal_rows(&rt, "see nope")
        .first()
        .map(|(_, rect)| *rect)
        .expect("the row is laid out");
    let (cell_w, _) = term::cell_metrics();
    let (x, y) = (row[0] + cell_w * 8.0, row[1] + row[3] / 2.0);

    // Tab stays the terminal's: no link takes keyboard focus from it.
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.elements().iter().any(|e| e.focused && e.role == "link"),
        "Tab focused a link"
    );

    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some("nope/zzz.rs: no such file"),
        "a click resolved the file"
    );
}

#[test]
fn an_input_method_composes_at_the_cursor_and_commits_into_the_session() {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", "/work/repo");
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    let data: String = (0..200).map(|n| format!("row{n}\r\n")).collect();
    tx.send(daemon::Output {
        seq: 0,
        data: data.into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let pane_key = key.clone();
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    // The window turns the input method on at the focused pane's cursor.
    assert!(
        rt.ime_area.is_some(),
        "the cursor asks for the input method"
    );

    rt.update(|s, tx| {
        assert!(on_ime(
            s,
            &rune::Ime::Preedit("vie".into(), None, Vec::new()),
            tx
        ));
    });
    rt.frame(1.0 / 60.0);
    assert!(
        els(&rt).iter().any(|e| e.text.as_deref() == Some("vie")),
        "the marked text is drawn at the cursor"
    );

    let top = |rt: &mut Runtime<State>| {
        let mut text = String::new();
        rt.update(|s, _| text = s.attachments[&pane_key].lines[0].text());
        text.trim_end().to_string()
    };
    let live = top(&mut rt);
    rt.wheel_event(rune::WheelEvent::new(0.0, 160.0).at(700.0, 400.0));
    rt.frame(1.0 / 60.0);
    assert_ne!(top(&mut rt), live, "the view is in the history");
    rt.update(|s, tx| {
        assert!(on_ime(s, &rune::Ime::Commit("việt".into()), tx));
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.preedit.is_empty(),
        "the commit ended the composition"
    );
    assert_eq!(top(&mut rt), live, "the commit typed into the live session");
}

#[test]
fn the_last_terminal_row_stays_inside_its_pane() {
    // The regression the missing Claude input frame reported: the
    // grid's bottom row must land inside the pane, at full width and
    // squeezed.
    for (w, h) in [(1512.0, 814.0), (900.0, 560.0)] {
        let mut s = State::new(test_handle());
        let key = seed_session(&mut s, "claude", "/work/repo");
        s.focus_session_tab(&key);
        let session = s.session_id(&key).unwrap();
        let (tx, rx) = mpsc::channel();
        let (_ready_tx, ready_rx) = mpsc::channel();
        let terminal = term::Terminal::new(session, rx, ready_rx);
        attach(&mut s, &key, terminal);
        let pane_key = key.clone();
        let mut seq = 0u64;
        feed_tui_frame(&tx, &mut seq);

        let mut rt = Runtime::new(s, view, (w, h), Env::new(true, 2.0));
        rt.poll = Some(poll);
        rt.frame(0.0);
        // The first layout measures the pane and resizes the grid;
        // the next frames let the pane and its rows settle.
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let mut rows = 0;
        rt.update(|s, _| {
            rows = s.attachments.get(&pane_key).unwrap().rows;
        });
        feed_last_row_marker(&tx, &mut seq, rows);
        // The poll consumes the chunk (a burst opens), then the
        // repaint waits for the output to settle.
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        rt.frame(1.0 / 60.0);

        // Rows of the old, taller grid fade out over a few frames:
        // let them go before measuring what is mounted.
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            rt.frame(1.0 / 60.0);
        }
        let (rows, pane_rect) = pane_rows(&rt, &pane_key);
        assert!(!rows.is_empty(), "the pane drew its grid at {w}x{h}");
        let pane_bottom = pane_rect[1] + pane_rect[3];
        for (_, rect) in &rows {
            assert!(
                rect[1] + rect[3] <= pane_bottom + 0.5,
                "a terminal row sits below its pane: {rect:?} vs {pane_bottom} at {w}x{h}"
            );
        }
        assert!(
            rows.iter().any(|(text, _)| text.contains("PROMPT-MARKER")),
            "the input row on the grid's last line is mounted at {w}x{h}"
        );
    }
}

#[test]
fn split_panes_keep_their_last_rows_inside() {
    // Two panes side by side: each is narrower, so a wrapped row
    // pushes its bottom rows out sooner — both panes are checked.
    let mut s = State::new(test_handle());
    let a = seed_session(&mut s, "claude-a", "/work/repo");
    s.focus_session_tab(&a);
    let b = seed_session(&mut s, "claude-b", "/work/repo");
    s.place_session(
        &b,
        "claude-b",
        panes::Placement::Split {
            tab: s.open_tabs[0].id.clone(),
            pane: panes::pane_id(&a),
            direction: panes::Direction::SideBySide,
        },
    );
    for key in [&a, &b] {
        let session = s.session_id(key).unwrap();
        let (tx, rx) = mpsc::channel();
        let (_ready_tx, ready_rx) = mpsc::channel();
        let terminal = term::Terminal::new(session, rx, ready_rx);
        let mut seq = 0u64;
        feed_tui_frame(&tx, &mut seq);
        attach(&mut s, key, terminal);
    }
    let (a2, b2) = (a.clone(), b.clone());

    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    std::thread::sleep(std::time::Duration::from_millis(30));
    rt.frame(1.0 / 60.0);

    for key in [&a2, &b2] {
        let (rows, pane_rect) = pane_rows(&rt, key);
        assert!(!rows.is_empty(), "pane {key} drew its grid");
        let pane_bottom = pane_rect[1] + pane_rect[3];
        for (_, rect) in &rows {
            assert!(
                rect[1] + rect[3] <= pane_bottom + 0.5,
                "a terminal row sits below pane {key}: {rect:?} vs {pane_bottom}"
            );
        }
    }
}
#[test]
fn terminal_tab_shows_the_focused_panes_agent_icon() {
    fn set_agent(s: &mut State, key: &str, agent: &str) {
        let meta = s.session_metas.get_mut(key).expect("meta");
        meta.agent = agent.into();
        let meta = meta.clone();
        s.data
            .sessions
            .iter_mut()
            .find(|view| view.info.id == key)
            .expect("session")
            .meta = Some(meta);
    }
    let mut s = sidebar_scene();
    let claude = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let shell = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    set_agent(&mut s, &shell, "shell");
    s.place_session(&claude, "Claude", panes::Placement::Tab);
    let tab = s.open_tabs[0].id.clone();
    s.place_session(
        &shell,
        "Claude",
        panes::Placement::Split {
            tab: tab.clone(),
            pane: panes::pane_id(&claude),
            direction: panes::Direction::SideBySide,
        },
    );
    let (claude_pane, shell_pane) = (panes::pane_id(&claude), panes::pane_id(&shell));
    s.editor.project_id = Some("p1".into());
    s.focus_pane(&tab, &claude_pane);
    let mut rt = key_runtime(s);
    let icon_tint = |rt: &Runtime<State>| {
        let els = els(rt);
        let tab = els
            .iter()
            .position(|el| el.key.as_deref() == Some(&format!("tab:{tab}")))
            .expect("tab mounted");
        els.iter()
            .enumerate()
            .find(|(index, el)| {
                let mut node = Some(*index);
                while let Some(at) = node {
                    if at == tab {
                        return el.role == "icon";
                    }
                    node = els[at].parent;
                }
                false
            })
            .map(|(_, el)| el.text_color)
            .expect("tab icon")
    };
    assert_eq!(icon_tint(&rt), Some(rt.state.ink.claude));
    rt.update(|s, _| s.focus_pane(&tab, &shell_pane));
    // The tint is a colour track: it springs to the new agent's colour.
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }
    let tint = icon_tint(&rt).expect("tab icon");
    let muted = rt.state.ink.muted;
    assert!(
        (tint.r - muted.r).abs() < 0.01
            && (tint.g - muted.g).abs() < 0.01
            && (tint.b - muted.b).abs() < 0.01,
        "the shell pane's tint settles on muted: {tint:?}"
    );
}

#[test]
fn a_sidebar_session_switches_terminal_to_its_project_without_moving_the_editor() {
    let mut s = sidebar_scene();
    let b = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    s.place_session(&b, "B tab", panes::Placement::Tab);
    let mut rt = key_runtime(s);
    click_key(&mut rt, &format!("sidebar-session:{b}"));
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(rt.state.active_project_in_view(), Some("p2"));
    assert!(
        rt.state.editor.project_id.is_none(),
        "the editor gains no project"
    );
    assert_eq!(rt.state.selected_session.as_ref(), Some(&b));
    click_key(&mut rt, "sidebar-project:p1");
    assert_eq!(rt.state.active_project_in_view(), Some("p1"));
}

#[test]
fn workspace_only_view_keeps_project_tabs_hidden_until_a_project_is_activated() {
    let mut s = two_workspace_scene();
    let a_first = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let a_last = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    let b = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    let loose = seed_session_in(&mut s, "/tmp", None);
    for (key, title) in [
        (&a_first, "A first"),
        (&a_last, "A last"),
        (&b, "B tab"),
        (&loose, "Standalone"),
    ] {
        s.place_session(key, title, panes::Placement::Tab);
    }
    editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
    s.focus_session_tab(&a_last);
    let mut rt = key_runtime(s);

    let tab_labels = |rt: &Runtime<State>| {
        els(rt)
            .into_iter()
            .filter(|el| !el.exiting && el.key.as_deref().is_some_and(|k| k.starts_with("tab:")))
            .filter_map(|el| el.label)
            .collect::<Vec<_>>()
    };
    let default = app_core::store::DEFAULT_WORKSPACE_ID;
    rt.update(|s, _| s.select_workspace(default));
    rt.frame(1.0 / 60.0);
    assert_eq!(tab_labels(&rt), ["Standalone"]);
    assert_eq!(rt.state.selected_session.as_ref(), Some(&loose));
    rt.update(|s, _| s.select_workspace("w1"));
    assert_eq!(rt.state.selected_session.as_ref(), Some(&a_last));

    rt.update(|s, _| {
        s.select_workspace(default);
        s.editor.doc = Some(dirty_doc());
    });
    rt.frame(1.0 / 60.0);
    click_key(&mut rt, &format!("sidebar-session:{b}"));
    assert_eq!(tab_labels(&rt), ["B tab"]);
    assert_eq!(rt.state.active_project_in_view(), Some("p2"));
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p1"));
    assert!(rt.state.editor.doc.as_ref().unwrap().dirty());
    assert_eq!(rt.state.selected_session.as_ref(), Some(&b));
    assert_eq!(rt.state.open_tabs.len(), 4);
    assert!(rt.state.pending.is_empty());
}

#[test]
fn project_terminals_filter_rows_tabs_and_shortcuts_and_restore_split_focus() {
    let mut s = sidebar_scene();
    let a = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let b = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    let a2 = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    let a3 = seed_session_in(&mut s, "/work/a/feat-a", Some("p1"));
    let unassigned = seed_session_in(&mut s, "/tmp", None);
    for (key, title) in [
        (&a, "A shell"),
        (&b, "B shell"),
        (&a2, "A worktree"),
        (&a3, "A split"),
        (&unassigned, "Unassigned shell"),
    ] {
        s.data
            .sessions
            .iter_mut()
            .find(|view| &view.info.id == key)
            .unwrap()
            .info
            .title = title.into();
    }
    s.focus_session_tab(&a);
    s.focus_session_tab(&b);
    s.focus_session_tab(&a2);
    let split_tab = s.open_tabs[2].id.clone();
    s.place_session(
        &a3,
        "A split",
        panes::Placement::Split {
            tab: split_tab.clone(),
            pane: panes::pane_id(&a2),
            direction: panes::Direction::SideBySide,
        },
    );
    editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
    let mut rt = key_runtime(s);
    let live = els(&rt)
        .into_iter()
        .filter(|el| !el.exiting)
        .collect::<Vec<_>>();
    for key in ["sidebar-project:p1", "sidebar-project:p2"] {
        assert!(live.iter().any(|el| el.key.as_deref() == Some(key)));
    }
    assert!(
        live.iter()
            .any(|el| el.text.as_deref() == Some("A worktree"))
    );
    for hidden in ["B shell", "Unassigned shell"] {
        assert!(!live.iter().any(|el| el.text.as_deref() == Some(hidden)));
    }
    assert_eq!(
        live.iter()
            .filter(|el| el.key.as_deref().is_some_and(|key| key.starts_with("tab:")))
            .count(),
        2
    );
    press_cmd(&mut rt, '1');
    assert_eq!(rt.state.selected_session.as_deref(), Some(a.as_str()));
    press_cmd(&mut rt, '2');
    assert_eq!(rt.state.selected_session.as_deref(), Some(a3.as_str()));
    press_cmd(&mut rt, '3');
    assert_eq!(rt.state.selected_session.as_deref(), Some(a3.as_str()));
    click_key(&mut rt, "sidebar-project:p2");
    assert_eq!(rt.state.visible_tabs().count(), 1);
    assert_eq!(rt.state.selected_session.as_deref(), Some(b.as_str()));
    click_key(&mut rt, "sidebar-project:p1");
    assert_eq!(rt.state.selected_session.as_deref(), Some(a3.as_str()));
    assert_eq!(rt.state.open_tabs[rt.state.active_tab].id, split_tab);
    assert!(matches!(
        &rt.state.open_tabs[rt.state.active_tab].layout,
        panes::Layout::Split(_)
    ));
    assert_eq!(rt.state.open_tabs.len(), 3);
    assert_eq!(rt.state.data.sessions.len(), 5);
    assert!(
        rt.state.pending.is_empty(),
        "switching does not stop or delete sessions"
    );
}

#[test]
fn project_terminals_empty_project_has_no_selection_input_or_controls() {
    let mut s = sidebar_scene();
    let a = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    s.focus_session_tab(&a);
    editor::navigation::select_checkout(&mut s, "p1".into(), PathBuf::from("/work/a/web"));
    let mut rt = key_runtime(s);
    assert!(
        els(&rt)
            .iter()
            .any(|el| el.key.as_deref() == Some("controls-bar"))
    );
    click_key(&mut rt, "sidebar-project:p2");
    assert!(rt.state.selected_session.is_none());
    assert!(rt.state.focused_terminal_session().is_none());
    assert!(rt.state.focused_session_key().is_none());
    assert!(!rt.state.can_split());
    assert_eq!(
        rt.state.active_workspace,
        Some(data::checkout_key("p2", "/work/b/api"))
    );
    let live = els(&rt)
        .into_iter()
        .filter(|el| !el.exiting)
        .collect::<Vec<_>>();
    assert!(live.iter().any(|el| {
        el.text
            .as_deref()
            .is_some_and(|text| text.starts_with("No terminal sessions"))
    }));
    assert!(
        !live
            .iter()
            .any(|el| el.key.as_deref() == Some("controls-bar"))
    );
    press_cmd(&mut rt, '1');
    assert!(rt.state.selected_session.is_none());
    click_key(&mut rt, "sidebar-project:p1");
    assert_eq!(rt.state.selected_session.as_deref(), Some(a.as_str()));
}

#[test]
fn project_terminals_editor_picker_and_background_placement_keep_project_focus() {
    let mut s = sidebar_scene();
    let a = seed_session_in(&mut s, "/work/a/web", Some("p1"));
    let b = seed_session_in(&mut s, "/work/b/api", Some("p2"));
    s.focus_session_tab(&a);
    s.focus_session_tab(&b);
    editor::navigation::select_project(&mut s, "p2".into());
    let info = protocol::session::SessionInfo {
        id: protocol::session::SessionId::new(),
        title: "late A".into(),
        argv: vec!["/bin/zsh".into()],
        cwd: "/work/a/feat-a".into(),
        state: protocol::session::SessionState::Running,
        pid: None,
        exit_code: None,
        error: None,
        started_at: 0,
        ended_at: None,
    };
    let late = data::SessionInfo::key(info.id);
    let (reply_tx, reply) = std::sync::mpsc::channel();
    s.pending.push(sessions::Pending::Create {
        reply,
        launch: sessions::SessionLaunch {
            argv: info.argv.clone(),
            cwd: info.cwd.clone(),
            project_id: Some("p1".into()),
            agent: "shell".into(),
            title: info.title.clone(),
        },
        placement: panes::Placement::Tab,
        workspace_id: None,
        handoff: None,
        show: false,
    });
    reply_tx.send(Ok(info)).unwrap();
    assert!(s.drain_pending());
    assert_eq!(s.selected_session.as_deref(), Some(b.as_str()));
    assert_eq!(s.visible_tabs().count(), 1);
    editor::navigation::select_project(&mut s, "p1".into());
    assert_eq!(s.visible_tabs().count(), 2);
    assert_eq!(s.selected_session.as_deref(), Some(a.as_str()));
    s.remove_session_everywhere(&a);
    assert_eq!(s.selected_session.as_deref(), Some(late.as_str()));
    assert_eq!(s.focused_terminal_session(), s.session_id(&late));
    s.remove_session_everywhere(&late);
    assert!(s.selected_session.is_none());
    assert!(s.focused_terminal_session().is_none());
    assert!(s.session_placed(&b));
}

#[test]
fn project_map_opens_from_shortcut_or_button_and_switch_hides_foreign_terminal() {
    for button in [false, true] {
        let mut s = two_workspace_scene();
        let sid = seed_session_in(&mut s, "/work/a/web", Some("p1"));
        s.focus_session_tab(&sid);
        let mut rt = key_runtime(s);
        if button {
            click_key(&mut rt, "project-map-button");
        } else {
            press_cmd(&mut rt, 'k');
        }
        assert!(rt.state.project_map.open);
        click_key(&mut rt, "project-map-project:p2");
        assert!(!rt.state.project_map.open);
        assert_eq!(rt.state.workspace_id(), "default");
        assert_eq!(rt.state.editor.project_id.as_deref(), Some("p2"));
        assert_eq!(rt.state.view, View::Terminal);
        assert!(rt.state.selected_session.is_none());
        assert!(rt.state.focused_terminal_session().is_none());
        assert_eq!(rt.state.visible_tabs().count(), 0);
        assert!(rt.state.session_by_key(&sid).is_some());
        assert_eq!(rt.state.open_tabs.len(), 1);
        assert!(rt.state.pending.is_empty());
    }
}

#[test]
fn project_map_types_filters_and_consumes_underlying_shortcuts() {
    let mut rt = key_runtime(two_workspace_scene());
    press_cmd(&mut rt, 'k');
    rt.key(KeyEvent {
        key: Key::Text("API".into()),
        mods: Mods::default(),
    });
    rt.frame(0.1);
    assert_eq!(rt.state.project_map.query.text, "API");
    assert!(
        els(&rt)
            .iter()
            .any(|el| el.key.as_deref() == Some("project-map-project:p2"))
    );
    assert!(
        !els(&rt)
            .iter()
            .any(|el| el.key.as_deref() == Some("project-map-project:p1"))
    );
    press_cmd(&mut rt, 't');
    press_cmd(&mut rt, ',');
    assert_eq!(rt.state.view, View::Terminal);
    assert!(rt.state.pending.is_empty());
    rt.key(KeyEvent {
        key: Key::Down,
        mods: Mods::default(),
    });
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(0.2);
    assert_eq!(rt.state.editor.project_id.as_deref(), Some("p2"));
}

#[test]
fn project_map_shortcut_respects_settings_ime_modifiers_and_modal_owners() {
    type Block = fn(&mut State);
    let blocks: [Block; 9] = [
        |s| s.view = View::Settings,
        |s| s.preedit = "đ".into(),
        |s| s.editor.project_picker.open = true,
        |s| s.editor.checkout_picker.open = true,
        |s| s.editor.quick_open.open = true,
        |s| s.editor.history.branch_picker.open = true,
        |s| s.workspace_remove_confirm = Some("w1".into()),
        |s| s.editor.commit.agent_picker.open = true,
        |s| s.workspace_picker.open = true,
    ];
    for block in blocks {
        let mut s = two_workspace_scene();
        block(&mut s);
        let mut tx = Tx::default();
        on_key(&mut s, &cmd_key('k'), &mut tx);
        assert!(!s.project_map.open);
    }
    for mods in [
        Mods {
            cmd: true,
            shift: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            alt: true,
            ..Mods::default()
        },
        Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    ] {
        let mut s = two_workspace_scene();
        on_key(
            &mut s,
            &KeyEvent {
                key: Key::Command('k'),
                mods,
            },
            &mut Tx::default(),
        );
        assert!(!s.project_map.open);
    }
}

#[test]
fn project_map_dismissal_and_editor_focus_restore() {
    let mut s = two_workspace_scene();
    s.view = View::Editor;
    let mut rt = key_runtime(s);
    for close_button in [false, true] {
        press_cmd(&mut rt, 'k');
        assert!(rt.state.project_map.open);
        if close_button {
            click_label(&mut rt, "Close");
        } else {
            rt.key(KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            });
        }
        rt.frame(0.2);
        assert!(!rt.state.project_map.open);
        assert_eq!(rt.state.workspace_id(), "w1");
        assert!(rt.state.editor.project_id.is_none());
        assert_eq!(rt.state.view, View::Editor);
    }
}

#[test]
fn project_map_fits_narrow_window_in_both_themes() {
    for theme in [theme::Theme::Light, theme::Theme::Dark] {
        let mut s = two_workspace_scene();
        s.theme_choice = theme;
        s.apply_theme();
        project_map::open(&mut s, &mut Tx::default());
        let mut rt = Runtime::new(
            s,
            view,
            (760.0, 480.0),
            Env::new(theme == theme::Theme::Dark, 2.0),
        );
        rt.frame(0.0);
        let card = els(&rt)
            .into_iter()
            .find(|e| e.key.as_deref() == Some("project-map-dialog"))
            .unwrap();
        assert!(card.rect[0] >= 0.0 && card.rect[1] >= 0.0);
        assert!(card.rect[0] + card.rect[2] <= 760.0);
        assert!(card.rect[1] + card.rect[3] <= 480.0);
    }
}

#[test]
fn project_map_paste_stays_in_search_and_sidebar_reveals_distant_target() {
    let mut s = two_workspace_scene();
    for i in 0..35 {
        s.editor.projects.push(project(
            &format!("extra-{i}"),
            &format!("Extra {i}"),
            &format!("/tmp/extra-{i}"),
        ));
    }
    let mut rt = key_runtime(s);
    press_cmd(&mut rt, 'k');
    rt.paste("Extra 34");
    rt.frame(0.1);
    assert_eq!(rt.state.project_map.query.text, "Extra 34");
    click_key(&mut rt, "project-map-project:extra-34");
    for i in 1..20 {
        rt.frame(0.1 + i as f64 * 0.1);
    }
    assert_eq!(rt.state.workspace_id(), "default");
    let elements = els(&rt);
    let viewport = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(sidebar::PROJECTS_SCROLL_KEY))
        .unwrap();
    let target = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("sidebar-project:extra-34"))
        .unwrap();
    assert!(
        target.rect[1] >= viewport.rect[1],
        "target above viewport: {:?}",
        target.rect
    );
    assert!(
        target.rect[1] + target.rect[3] <= viewport.rect[1] + viewport.rect[3] + 1.0,
        "target below viewport: {:?}, {:?}",
        target.rect,
        viewport.rect
    );
}
#[test]
fn project_map_ime_composes_in_search_and_fallback_cannot_type_into_terminal() {
    let mut rt = key_runtime(two_workspace_scene());
    press_cmd(&mut rt, 'k');
    rt.ime(rune::Ime::Preedit("vie".into(), None, Vec::new()));
    rt.frame(0.1);
    assert!(rt.state.preedit.is_empty());
    rt.ime(rune::Ime::Commit("việt".into()));
    rt.frame(0.2);
    assert_eq!(rt.state.project_map.query.text, "việt");
    assert!(rt.state.preedit.is_empty());
    rt.update(|s, tx| assert!(on_ime(s, &rune::Ime::Commit("blocked".into()), tx)));
    assert_eq!(rt.state.project_map.query.text, "việt");
}

#[test]
fn project_map_scrim_dismissal_restores_focused_trigger_and_tab_is_trapped() {
    let mut rt = key_runtime(two_workspace_scene());
    click_key(&mut rt, "project-map-button");
    rt.key(KeyEvent {
        key: Key::Tab,
        mods: Mods::default(),
    });
    rt.frame(0.1);
    let focused = els(&rt)
        .into_iter()
        .filter(|e| e.focused)
        .collect::<Vec<_>>();
    assert!(
        focused.iter().any(|e| e.label.as_deref() == Some("Close")),
        "{focused:?}"
    );
    rt.pointer_down(20.0, 400.0);
    rt.pointer_up(20.0, 400.0);
    rt.frame(0.2);
    assert!(!rt.state.project_map.open);
    assert!(
        els(&rt)
            .iter()
            .any(|e| e.focused && e.key.as_deref() == Some("project-map-button"))
    );
}

#[test]
fn project_map_status_distinguishes_loading_errors_empty_and_no_matches() {
    for (kind, want) in [
        (0, "Loading projects and workspaces…"),
        (1, "read failed"),
        (2, "No registered projects"),
        (3, "No matching projects or workspaces"),
    ] {
        let mut s = two_workspace_scene();
        project_map::open(&mut s, &mut Tx::default());
        match kind {
            0 => s.editor.projects_loading = true,
            1 => s.workspaces_error = Some("read failed".into()),
            2 => s.editor.projects.clear(),
            _ => s.project_map.query.text = "no-such-project".into(),
        }
        let mut rt = Runtime::new(s, view, (760.0, 480.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(
            texts_on(&rt).iter().any(|t| t == want),
            "{kind}: {:?}",
            texts_on(&rt)
        );
    }
}

// ---------------------------------------------------------------------------
// Bots: the list, create/edit/delete, Home items, and Chat.
// ---------------------------------------------------------------------------

fn bot_info(id: &str, name: &str) -> protocol::bot::BotInfo {
    protocol::bot::BotInfo {
        id: id.into(),
        name: name.into(),
        slug: name.to_lowercase(),
        purpose: "Watch the repo".into(),
        agent_id: "opencode".into(),
        agent_label: "OpenCode".into(),
        extra_args: Vec::new(),
        permission_mode: protocol::bot::PermissionMode::Ask,
        model: None,
        effort: None,
        paused: false,
        home_path: format!("/tmp/bots/{id}"),
        chat_id: format!("chat-{id}"),
        created_at: 1,
        updated_at: 2,
    }
}

fn bot_turn(status: protocol::bot::TurnStatus) -> protocol::bot::BotTurn {
    protocol::bot::BotTurn {
        turn_id: "t1".into(),
        status,
        message: None,
        started_at: 1,
        ended_at: None,
    }
}

pub(crate) fn bot_entry(
    id: &str,
    name: &str,
    turn: Option<protocol::bot::BotTurn>,
    needs_you: u32,
) -> protocol::bot::BotListEntry {
    protocol::bot::BotListEntry {
        bot: bot_info(id, name),
        turn,
        needs_you,
        last_activity_at: 2,
    }
}

pub(crate) fn bot_item(
    number: i64,
    title: &str,
    status: protocol::bot::ItemStatus,
) -> protocol::bot::BotItem {
    protocol::bot::BotItem {
        id: format!("item-{number}"),
        number,
        title: title.into(),
        description: String::new(),
        done_means: String::new(),
        status,
        created_at: 1,
        updated_at: 2,
        closed_at: None,
    }
}

fn bot_message(
    id: &str,
    seq: i64,
    role: protocol::bot::MessageRole,
    kind: protocol::bot::MessageKind,
    body: serde_json::Value,
) -> protocol::bot::BotMessage {
    protocol::bot::BotMessage {
        id: id.into(),
        seq,
        role,
        kind,
        body,
        created_at: 1,
    }
}

fn chat_state(chat_id: &str) -> bots::state::ChatState {
    bots::state::ChatState {
        chat_id: chat_id.into(),
        messages: Vec::new(),
        turn: None,
        streaming: None,
        permissions: Vec::new(),
        has_more: false,
        sending: false,
        queued: false,
        expanded: std::collections::HashSet::new(),
        full: std::collections::HashSet::new(),
    }
}

fn bots_scene() -> State {
    let mut s = State::new(test_handle());
    s.daemon.set_version("0.3.0");
    s.view = View::Bots;
    s.bots.loaded = true;
    s.bots.list = vec![bot_entry("b1", "Scout", None, 0)];
    s.bots.selected = Some("b1".into());
    s.editor.acp.agents = vec![app_core::acp::AcpAgent {
        id: "opencode".into(),
        label: "OpenCode".into(),
        enabled: true,
        command: "opencode acp".into(),
        prompt: String::new(),
        available: true,
        is_default: true,
    }];
    s
}

fn bot_has(rt: &Runtime<State>, wanted: &str) -> bool {
    els(rt).iter().any(|element| {
        element.text.as_deref() == Some(wanted) || element.label.as_deref() == Some(wanted)
    })
}

fn assert_element_fits(rt: &Runtime<State>, key: &str, width: f32) {
    let element = els(rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no element with key {key}"));
    assert!(
        element.rect[0] + element.rect[2] <= width + 0.5,
        "{key} overflows {width}px: {element:?}"
    );
}

fn button_enabled(rt: &Runtime<State>, label: &str) -> bool {
    els(rt)
        .into_iter()
        .find(|element| element.label.as_deref() == Some(label))
        .is_some_and(|element| element.focusable)
}

fn team_role(bot_id: &str, name: &str) -> protocol::team::TeamRoleSnapshot {
    protocol::team::TeamRoleSnapshot {
        bot_id: bot_id.into(),
        name: name.into(),
        guidance: String::new(),
    }
}

fn empty_role() -> protocol::team::TeamRoleSnapshot {
    team_role("", "")
}

fn team_preset(id: &str, name: &str, members: &[(&str, &str)]) -> protocol::team::TeamPreset {
    let members: Vec<protocol::team::TeamMember> = members
        .iter()
        .map(|(bot_id, name)| protocol::team::TeamMember {
            bot_id: (*bot_id).into(),
            name: (*name).into(),
            role: String::new(),
            instructions: String::new(),
        })
        .collect();
    let role = |index: usize| {
        members
            .get(index)
            .map_or_else(empty_role, |member| team_role(&member.bot_id, &member.name))
    };
    protocol::team::TeamPreset {
        id: id.into(),
        revision: 3,
        name: name.into(),
        roles: protocol::team::TeamRoles {
            pm: role(0),
            dev: role(1),
            qa: role(2),
        },
        members,
        instructions: String::new(),
        lead_runs_workers: false,
        lead_answers_prompts: false,
        worker_agent_id: String::new(),
        worker_model: None,
        worker_effort: None,
        worker_permission: None,
    }
}

fn team_without_dev(id: &str, name: &str, members: &[(&str, &str)]) -> protocol::team::TeamPreset {
    let mut preset = team_preset(id, name, members);
    preset.roles.dev = empty_role();
    preset.roles.qa = preset
        .members
        .get(1)
        .map_or_else(empty_role, |member| team_role(&member.bot_id, &member.name));
    preset
}

fn feed_team_list(
    s: &mut State,
    rows: Vec<(protocol::team::TeamPreset, Vec<protocol::team::TeamRole>)>,
) {
    let presets: Vec<_> = rows
        .into_iter()
        .map(|(preset, missing)| serde_json::json!({ "preset": preset, "missing": missing }))
        .collect();
    bots::state::feed_teams(
        s,
        bots::team_runs::Pending::Preset(bots::team_presets::Pending::List(None)),
        serde_json::json!({ "presets": presets, "next": null }),
    );
}

#[test]
fn bots_view_switch_shows_three_segments() {
    let s = State::new(test_handle());
    s.daemon.set_version("0.3.0");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let labels: Vec<String> = els(&rt)
        .into_iter()
        .filter(|element| element.role == "segment")
        .filter_map(|element| element.label)
        .collect();
    assert!(labels.contains(&"Terminal".to_string()));
    assert!(labels.contains(&"Editor".to_string()));
    assert!(labels.contains(&"Bots".to_string()));
}

#[test]
fn bots_sidebar_wraps_empty_state_and_long_errors() {
    const EMPTY: &str = "New bot creates one with a home, a purpose, and a chat.";
    let error = "Unavailable".repeat(20);
    let mut s = bots_scene();
    s.bots.selected = None;
    s.bots.list.clear();
    s.bots.error = Some(error.clone());
    let mut rt = Runtime::new(s, view, (1040.0, 614.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let elements = els(&rt);
    let panel = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("bots-list"))
        .unwrap();
    let title = elements
        .iter()
        .find(|e| e.text.as_deref() == Some("No bots yet."))
        .unwrap();
    for wanted in [EMPTY, error.as_str()] {
        let text = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(wanted))
            .unwrap();
        assert!(
            text.rect[0] + text.rect[2] <= panel.rect[0] + panel.rect[2],
            "{wanted:?} overflows the sidebar: text {:?}, panel {:?}",
            text.rect,
            panel.rect
        );
        assert!(
            text.rect[3] > title.rect[3],
            "{wanted:?} should wrap onto multiple lines"
        );
    }
}

#[test]
fn bots_view_renders_the_list_with_status_and_needs_you() {
    let mut s = bots_scene();
    s.bots.list = vec![bot_entry(
        "b1",
        "Scout",
        Some(bot_turn(protocol::bot::TurnStatus::WaitingPermission)),
        2,
    )];
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Scout"));
    assert!(bot_has(&rt, "OpenCode"));
    assert!(bot_has(&rt, "2"));
    assert!(bot_has(&rt, "waiting for you"));
}

#[test]
fn bots_create_lists_the_acp_agents_and_sends_bot_create() {
    let mut s = bots_scene();
    s.bots.dialog = Some(bots::state::Dialog::Create(bots::state::BotForm::new(
        Some("opencode".into()),
    )));
    let form = s.bots.form_mut().unwrap();
    form.name = rune::edit::TextEdit::new("Scout");
    form.purpose = rune::edit::TextEdit::new("Watch the repo");
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "New bot"));
    assert!(bot_has(&rt, "OpenCode"));
    bots::state::create_bot(&mut rt.state);
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotCreate { name, agent, .. }) => {
            assert_eq!(name, "Scout");
            assert!(agent.command.is_empty());
        }
        other => panic!("expected bot.create, got {other:?}"),
    }
}

#[test]
fn bots_edit_sends_bot_update() {
    let mut s = bots_scene();
    let mut form = bots::state::BotForm::from_bot(&bot_info("b1", "Scout"));
    form.name = rune::edit::TextEdit::new("Scout Two");
    form.paused = true;
    s.bots.dialog = Some(bots::state::Dialog::Edit {
        bot_id: "b1".into(),
        form,
    });
    bots::state::update_bot(&mut s);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotUpdate {
            bot_id,
            name,
            paused,
            ..
        }) => {
            assert_eq!(bot_id, "b1");
            assert_eq!(name.as_deref(), Some("Scout Two"));
            assert_eq!(*paused, Some(true));
        }
        other => panic!("expected bot.update, got {other:?}"),
    }
}

#[test]
fn bots_saving_a_changed_agent_command_sends_bot_update_for_the_matching_bot() {
    let mut s = bots_scene();
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "Other", None, 0),
    ];
    s.bots.list[1].bot.agent_id = "claude".into();
    let overrides = vec![app_core::acp::AcpOverride {
        id: "opencode".into(),
        enabled: true,
        command: "opencode acp --new".into(),
        prompt: String::new(),
    }];
    bots::state::follow_agent_changes(&mut s, &overrides);
    let updates: Vec<_> = s
        .bots
        .sent
        .iter()
        .filter_map(|request| match request {
            protocol::message::Request::BotUpdate { bot_id, agent, .. } => {
                Some((bot_id.clone(), agent.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 1, "only the bot on that agent follows it");
    assert_eq!(updates[0].0, "b1");
    assert_eq!(
        updates[0].1.as_ref().map(|agent| agent.command.as_str()),
        Some("opencode acp --new")
    );
}

#[test]
fn bots_delete_asks_about_the_home_and_sends_bot_delete() {
    let mut s = bots_scene();
    s.bots.dialog = Some(bots::state::Dialog::Delete {
        bot_id: "b1".into(),
        delete_home: false,
    });
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Also delete the home folder"));
    assert!(bot_has(&rt, "Delete bot"));
    assert!(
        bot_has(&rt, "Scout"),
        "the bot list stays beside the confirmation"
    );
    bots::state::delete_bot(&mut rt.state, true);
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotDelete {
            bot_id,
            delete_home,
            ..
        }) => {
            assert_eq!(bot_id, "b1");
            assert!(*delete_home);
        }
        other => panic!("expected bot.delete, got {other:?}"),
    }
}

#[test]
fn bots_gate_on_0_3_0() {
    let mut s = State::new(test_handle());
    s.daemon.set_version("0.2.0");
    s.view = View::Bots;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Bots need a newer daemon"));
    assert!(bot_has(
        &rt,
        "Bots need gokod 0.3.0 or newer. Update Goko, then restart the app. Goko never restarts a daemon that may own sessions."
    ));
    rt.state.daemon.set_version("0.3.0");
    assert!(rt.state.daemon.supports_bots());
}

#[test]
fn bots_project_runs_require_a_new_daemon_and_start_with_no_target() {
    let s = bots_scene();
    let mut rt = Runtime::new(s, view, (1260.0, 820.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(!bot_has(&rt, "Project runs"));
    assert!(bot_has(&rt, "Chat"));

    rt.state.daemon.set_version("0.4.0");
    rt.invalidate();
    rt.frame(0.1);
    click_label(&mut rt, "Project runs");
    rt.frame(0.2);
    click_label(&mut rt, "Run on project");
    rt.frame(0.3);
    assert!(bot_has(&rt, "Project"));
    assert!(bot_has(&rt, "Base branch"));
    assert!(bot_has(&rt, "Done means"));
    assert!(!rt.state.bots.sent.iter().any(|request| matches!(
        request,
        protocol::message::Request::BotProjectRunStart { .. }
    )));
}

#[test]
fn bots_teams_are_gated_on_0_5_0() {
    let s = bots_scene();
    s.daemon.set_version("0.4.1");
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(!bot_has(&rt, "Teams"));
    assert!(!bot_has(&rt, "New team"));
    assert!(bot_has(&rt, "Bots"));
    assert!(bot_has(&rt, "New bot"));

    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(&mut s, Vec::new());
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Teams"));
    assert!(bot_has(&rt, "New team"));
}

#[test]
fn bots_teams_sidebar_lists_each_team_and_its_member_count() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(
        &mut s,
        vec![(
            team_preset(
                "t1",
                "Alpha",
                &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
            ),
            Vec::new(),
        )],
    );
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Teams"));
    assert!(bot_has(&rt, "New team"));
    assert!(bot_has(&rt, "Alpha"));
    assert!(bot_has(&rt, "3 members"));
}

#[test]
fn bots_teams_empty_section_offers_the_header_button() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(&mut s, Vec::new());
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(
        &rt,
        "No teams yet. Create one to chat with several bots at once."
    ));
}

#[test]
fn bots_selecting_a_team_opens_its_header_and_missing_dev_warns() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(
        &mut s,
        vec![
            (
                team_preset(
                    "t1",
                    "Alpha",
                    &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
                ),
                Vec::new(),
            ),
            (
                team_without_dev("t2", "Beta", &[("b1", "Scout"), ("b3", "QA")]),
                Vec::new(),
            ),
        ],
    );
    let mut rt = Runtime::new(s, view, (1260.0, 820.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    rt.frame(0.1);
    assert!(bot_has(&rt, "Lead: Scout · Dev: Dev · QA: QA · 3 members"));
    assert!(!bot_has(&rt, "Add Dev and QA to run code tasks"));

    click_label(&mut rt, "Beta");
    rt.frame(0.1);
    assert!(
        bot_has(&rt, "Lead: Scout · QA: QA · 2 members"),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Add Dev and QA to run code tasks"));
    click_label(&mut rt, "Add Dev and QA to run code tasks");
    rt.frame(0.1);
    assert!(bot_has(&rt, "Beta settings"));
}

#[test]
fn bots_team_header_says_when_the_lead_is_missing() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    let mut preset = team_preset(
        "t1",
        "Alpha",
        &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
    );
    preset.roles.pm = empty_role();
    feed_team_list(&mut s, vec![(preset, Vec::new())]);
    let mut rt = Runtime::new(s, view, (1260.0, 820.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    rt.frame(0.1);
    assert!(
        bot_has(&rt, "No lead · Dev: Dev · QA: QA · 3 members"),
        "{:?}",
        texts_on(&rt)
    );
}

#[test]
fn bots_new_team_requires_name_member_and_lead_then_saves_members_and_roles() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "PM", None, 0),
        bot_entry("b3", "QA", None, 0),
    ];
    feed_team_list(&mut s, Vec::new());
    let mut rt = Runtime::new(s, view, (1400.0, 1400.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "New team");
    settle(&mut rt);
    assert!(bot_has(&rt, "Create team"));
    assert!(!button_enabled(&rt, "Create team"));
    assert!(bot_has(&rt, "Team settings (optional)"));
    assert!(!bot_has(&rt, "Team instructions"));
    rt.state.bots.teams.form.as_mut().unwrap().settings_open = true;
    rt.invalidate();
    rt.frame(0.1);
    assert!(bot_has(&rt, "Team instructions"));
    assert!(bot_has(&rt, "Lead can run workers"));

    rt.state.bots.teams.form.as_mut().unwrap().name = rune::edit::TextEdit::new("Alpha");
    rt.invalidate();
    rt.frame(0.1);
    assert!(
        !button_enabled(&rt, "Create team"),
        "a name alone is not enough"
    );

    bots::team_form::add_member(&mut rt.state, "b1");
    assert_eq!(
        rt.state.bots.teams.form.as_ref().unwrap().lead.as_deref(),
        Some("b1"),
        "the first added bot is suggested as lead"
    );
    bots::team_form::add_member(&mut rt.state, "b2");
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Pm, Some("b1"));
    rt.invalidate();
    rt.frame(0.1);
    assert!(button_enabled(&rt, "Create team"));

    // Each member's own instructions start as the default for its place, and
    // follow the lead while nobody has edited them.
    let texts = |rt: &Runtime<State>| -> Vec<String> {
        rt.state
            .bots
            .teams
            .form
            .as_ref()
            .unwrap()
            .members
            .iter()
            .map(|member| member.instructions.text.clone())
            .collect()
    };
    let (lead_default, member_default) = (
        protocol::team::DEFAULT_LEAD_INSTRUCTIONS.to_owned(),
        protocol::team::DEFAULT_MEMBER_INSTRUCTIONS.to_owned(),
    );
    assert_eq!(texts(&rt), [lead_default.clone(), member_default.clone()]);
    assert!(bot_has(&rt, "Instructions (default)"));
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Pm, Some("b2"));
    assert_eq!(texts(&rt), [member_default.clone(), lead_default.clone()]);
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Pm, Some("b1"));
    rt.state.bots.teams.form.as_mut().unwrap().members[1].instructions =
        rune::edit::TextEdit::new("Only answer about tests.");
    rt.state.bots.teams.form.as_mut().unwrap().members[1].instructions_open = true;
    rt.invalidate();
    rt.frame(0.1);
    assert!(bot_has(&rt, "Reset to default"));
    assert!(button_enabled(&rt, "Reset to default"));
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Pm, Some("b2"));
    assert_eq!(
        texts(&rt),
        [
            member_default.clone(),
            "Only answer about tests.".to_owned()
        ],
        "an edited text stays when its member becomes the lead"
    );
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Pm, Some("b1"));
    rt.invalidate();
    rt.frame(0.1);
    click_label(&mut rt, "Reset to default");
    assert_eq!(texts(&rt), [lead_default.clone(), member_default.clone()]);
    rt.state.bots.teams.form.as_mut().unwrap().members[1].instructions_open = false;

    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Dev, Some("b1"));
    rt.invalidate();
    rt.frame(0.1);
    assert!(
        !button_enabled(&rt, "Create team"),
        "Lead and Dev must be different members"
    );
    bots::team_form::set_role(&mut rt.state, protocol::team::TeamRole::Dev, Some("b2"));

    let long = "x".repeat(2049);
    rt.state.bots.teams.form.as_mut().unwrap().instructions.text = long;
    rt.invalidate();
    settle(&mut rt);
    assert!(!button_enabled(&rt, "Create team"));
    let counter = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some("2049/2048"))
        .expect("the byte counter");
    assert_eq!(
        counter.text_color,
        Some(rt.state.ink.danger),
        "{counter:?} / danger {:?}",
        rt.state.ink.danger
    );

    rt.state.bots.teams.form.as_mut().unwrap().instructions.text = String::new();
    rt.invalidate();
    rt.frame(0.1);
    click_label(&mut rt, "Create team");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamPresetAct { action, .. }) => {
            match action.as_ref() {
                protocol::team::TeamPresetAction::Save {
                    preset_id,
                    revision,
                    name,
                    roles,
                    members,
                    instructions,
                    ..
                } => {
                    assert_eq!(*preset_id, None);
                    assert_eq!(*revision, None);
                    assert_eq!(name, "Alpha");
                    assert_eq!(roles.pm.bot_id, "b1");
                    assert_eq!(roles.pm.name, "Scout");
                    assert_eq!(roles.dev.bot_id, "b2");
                    assert_eq!(roles.dev.name, "PM");
                    assert_eq!(roles.qa.bot_id, "");
                    assert_eq!(
                        members
                            .iter()
                            .map(|member| member.bot_id.as_str())
                            .collect::<Vec<_>>(),
                        vec!["b1", "b2"]
                    );
                    assert!(instructions.is_empty());
                    assert_eq!(
                        members
                            .iter()
                            .map(|member| member.instructions.as_str())
                            .collect::<Vec<_>>(),
                        vec![
                            protocol::team::DEFAULT_LEAD_INSTRUCTIONS,
                            protocol::team::DEFAULT_MEMBER_INSTRUCTIONS
                        ]
                    );
                }
                other => panic!("expected a save action, got {other:?}"),
            }
        }
        other => panic!("expected bot.team_preset.act, got {other:?}"),
    }
}

#[test]
fn bots_team_settings_prefills_fields_and_deletes_with_the_revision() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "Dev", None, 0),
        bot_entry("b3", "QA", None, 0),
    ];
    let mut preset = team_preset(
        "t1",
        "Alpha",
        &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
    );
    preset.revision = 7;
    feed_team_list(&mut s, vec![(preset, Vec::new())]);
    let mut rt = Runtime::new(s, view, (1400.0, 900.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    settle(&mut rt);
    click_label(&mut rt, "Team settings");
    settle(&mut rt);
    assert!(bot_has(&rt, "Alpha settings"));
    {
        let form = rt.state.bots.teams.form.as_ref().unwrap();
        assert_eq!(form.name.text, "Alpha");
        assert_eq!(form.lead.as_deref(), Some("b1"));
        assert_eq!(form.dev.as_deref(), Some("b2"));
        assert_eq!(form.qa.as_deref(), Some("b3"));
        assert_eq!(form.members.len(), 3);
    }
    assert!(!button_enabled(&rt, "Save"), "nothing changed yet");

    rt.state.bots.teams.form.as_mut().unwrap().name = rune::edit::TextEdit::new("Alpha 2");
    rt.invalidate();
    settle(&mut rt);
    assert!(button_enabled(&rt, "Save"));

    scroll_team_settings_to_bottom(&mut rt);
    click_label(&mut rt, "Delete team");
    settle(&mut rt);
    scroll_team_settings_to_bottom(&mut rt);
    assert!(bot_has(&rt, "Delete Alpha? Bots and their chats are kept."));
    click_label(&mut rt, "Delete team");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamPresetAct { action, .. }) => {
            match action.as_ref() {
                protocol::team::TeamPresetAction::Remove {
                    preset_id,
                    revision,
                } => {
                    assert_eq!(preset_id, "t1");
                    assert_eq!(*revision, 7);
                }
                other => panic!("expected a remove action, got {other:?}"),
            }
        }
        other => panic!("expected bot.team_preset.act, got {other:?}"),
    }
}

fn scroll_team_settings_to_bottom(rt: &mut Runtime<State>) {
    let form = els(rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some("team-form"))
        .expect("scrollable team settings");
    rt.wheel(
        form.rect[0] + form.rect[2] / 2.0,
        form.rect[1] + form.rect[3] / 2.0,
        -4000.0,
    );
    settle(rt);
}

#[test]
fn bots_team_form_create_bot_returns_to_the_draft_with_the_new_member() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(&mut s, Vec::new());
    let mut rt = Runtime::new(s, view, (1400.0, 1400.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "New team");
    settle(&mut rt);
    click_label(&mut rt, "Create bot");
    settle(&mut rt);
    assert!(
        bot_has(
            &rt,
            "Give it a name, a purpose, and an agent. You can change all of it later in Settings."
        ),
        "the existing new-bot form opens"
    );

    let mut ada = bot_info("b9", "Ada");
    ada.agent_label = "OpenCode".into();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(serde_json::to_value(ada).unwrap())).unwrap();
    rt.state
        .bots
        .pending
        .push((bots::state::PendingKind::Create, rx));
    bots::state::poll(&mut rt.state);
    rt.invalidate();
    settle(&mut rt);

    assert!(rt.state.bots.dialog.is_none());
    let form = rt.state.bots.teams.form.as_ref().expect("the draft stays");
    assert!(!form.pending_member);
    assert!(
        form.members
            .iter()
            .any(|member| member.bot_id == "b9" && member.name == "Ada")
    );
    assert!(bot_has(&rt, "Ada"));
    assert!(!bot_has(
        &rt,
        "Give it a name, a purpose, and an agent. You can change all of it later in Settings."
    ));
}

#[test]
fn bots_team_export_reports_the_omitted_team_fields() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(
        &mut s,
        vec![(
            team_preset(
                "t1",
                "Alpha",
                &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
            ),
            Vec::new(),
        )],
    );
    let mut rt = Runtime::new(s, view, (1400.0, 900.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    settle(&mut rt);
    click_label(&mut rt, "Team settings");
    settle(&mut rt);
    scroll_team_settings_to_bottom(&mut rt);
    click_label(&mut rt, "Export team file");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamPresetAct { action, .. })
            if matches!(action.as_ref(), protocol::team::TeamPresetAction::Export { .. })
    ));
    bots::state::feed_teams(
        &mut rt.state,
        bots::team_runs::Pending::Preset(bots::team_presets::Pending::Export),
        serde_json::json!({
            "name": "Alpha",
            "text": "{}",
            "omitted_launch": false,
            "omitted_team_fields": true,
        }),
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(
        &rt,
        "Extra members, member roles and team instructions are not included in the file."
    ));
}

fn team_thread(
    id: &str,
    team_id: &str,
    title: &str,
    updated_at: i64,
) -> protocol::team::TeamThread {
    protocol::team::TeamThread {
        id: id.into(),
        team_id: team_id.into(),
        title: title.into(),
        created_at: updated_at,
        updated_at,
        last_seq: 1,
        target: None,
        project_id: None,
        project_skills_disabled: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn team_post(
    id: &str,
    thread_id: &str,
    seq: i64,
    kind: protocol::team::TeamPostKind,
    bot_id: Option<&str>,
    name: &str,
    text: &str,
    status: protocol::team::TeamPostStatus,
) -> protocol::team::TeamPost {
    protocol::team::TeamPost {
        id: id.into(),
        thread_id: thread_id.into(),
        seq,
        kind,
        bot_id: bot_id.map(str::to_owned),
        name: name.into(),
        text: text.into(),
        chat_id: None,
        status,
        created_at: seq,
        run_id: None,
        worker_id: None,
        context: None,
    }
}

fn team_run(
    id: &str,
    status: protocol::team::TeamRunStatus,
    thread_id: &str,
) -> protocol::team::BotTeamRun {
    protocol::team::BotTeamRun {
        id: id.into(),
        revision: 2,
        status,
        project_id: "p1".into(),
        base_ref: "refs/heads/main".into(),
        base_sha: "abc1234".into(),
        roles: protocol::team::TeamRoles {
            pm: team_role("b1", "Scout"),
            dev: team_role("b2", "Dev"),
            qa: team_role("b3", "QA"),
        },
        preset: Some(protocol::team::TeamPresetSource {
            id: "t1".into(),
            name: "Alpha".into(),
            revision: 3,
        }),
        question: None,
        candidate: None,
        can_continue: false,
        note: None,
        thread_id: Some(thread_id.into()),
    }
}

fn team_detail(
    thread: protocol::team::TeamThread,
    posts: Vec<protocol::team::TeamPost>,
    runs: Vec<protocol::team::BotTeamRun>,
    active_run: Option<&str>,
) -> protocol::team::TeamThreadDetail {
    protocol::team::TeamThreadDetail {
        thread,
        posts,
        has_more: false,
        waiting: Vec::new(),
        runs,
        active_run: active_run.map(str::to_owned),
        tasks: Vec::new(),
        gates: Vec::new(),
        workers: Vec::new(),
        dispatches: Vec::new(),
        target: None,
    }
}

fn feed_thread_list(
    s: &mut State,
    team_id: &str,
    threads: Vec<protocol::team::TeamThread>,
    next: Option<i64>,
) {
    bots::state::feed_chat(
        s,
        bots::team_chat::Pending::Threads {
            team_id: team_id.into(),
            before: None,
        },
        serde_json::json!({ "threads": threads, "next": next }),
    );
}

fn feed_thread(s: &mut State, detail: protocol::team::TeamThreadDetail) {
    let thread_id = detail.thread.id.clone();
    bots::state::feed_chat(
        s,
        bots::team_chat::Pending::Thread {
            thread_id,
            before: None,
        },
        serde_json::to_value(detail).unwrap(),
    );
}

fn team_attempt(
    id: &str,
    stage: protocol::team::TeamStage,
    bot_id: &str,
    chat_id: Option<&str>,
    status: protocol::bot::TurnStatus,
) -> protocol::team::TeamAttempt {
    protocol::team::TeamAttempt {
        id: id.into(),
        stage,
        bot_id: bot_id.into(),
        chat_id: chat_id.map(str::to_owned),
        status,
        path: "/work/checkout".into(),
        sha: None,
        note: None,
    }
}

fn team_run_detail(
    run: protocol::team::BotTeamRun,
    attempts: Vec<protocol::team::TeamAttempt>,
) -> protocol::team::BotTeamRunDetail {
    protocol::team::BotTeamRunDetail {
        run,
        brief: "Fix the checkout".into(),
        checks: Vec::new(),
        attempts,
        plan: None,
        answers: Vec::new(),
    }
}

fn feed_run_detail(s: &mut State, detail: protocol::team::BotTeamRunDetail) {
    let run_id = detail.run.id.clone();
    let revision = detail.run.revision;
    bots::state::feed_chat(
        s,
        bots::team_chat::Pending::RunDetail { run_id, revision },
        serde_json::to_value(detail).unwrap(),
    );
}

fn team_permission(request_id: &str, chat_id: &str, title: &str) -> protocol::bot::BotPermission {
    protocol::bot::BotPermission {
        request_id: request_id.into(),
        chat_id: chat_id.into(),
        tool_call: serde_json::json!({ "title": title }),
        options: vec![protocol::bot::BotPermissionOption {
            option_id: "allow-once".into(),
            name: "Allow".into(),
            kind: "allow_once".into(),
        }],
    }
}

fn feed_run_permissions(
    s: &mut State,
    attempt: protocol::team::TeamAttempt,
    permissions: Vec<protocol::bot::BotPermission>,
) {
    let chat_id = attempt.chat_id.clone().unwrap_or_default();
    let attempt_id = attempt.id.clone();
    bots::state::feed_chat(
        s,
        bots::team_chat::Pending::RunPermissions {
            chat_id,
            attempt_id,
        },
        serde_json::to_value(protocol::team::TeamAttemptEvidence {
            attempt,
            history: None,
            check: None,
            more_checks: false,
            turn: None,
            permissions,
        })
        .unwrap(),
    );
}

/// A thread whose run has a running Dev attempt in chat "c1".
fn running_dev_attempt_scene() -> (Runtime<State>, protocol::team::TeamAttempt) {
    let thread = team_thread("th1", "t1", "Fix the checkout", 100);
    let run = team_run("r1", protocol::team::TeamRunStatus::Running, "th1");
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        "Task started: Fix the checkout",
        protocol::team::TeamPostStatus::Done,
    );
    post.run_id = Some("r1".into());
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, vec![post], vec![run.clone()], Some("r1")),
    );
    let attempt = team_attempt(
        "a1",
        protocol::team::TeamStage::Dev,
        "b2",
        Some("c1"),
        protocol::bot::TurnStatus::Running,
    );
    feed_run_detail(&mut rt.state, team_run_detail(run, vec![attempt.clone()]));
    (rt, attempt)
}

/// A team page with a team, one thread and the thread's detail.
fn team_chat_scene(
    preset: protocol::team::TeamPreset,
    detail: protocol::team::TeamThreadDetail,
) -> Runtime<State> {
    team_chat_scene_at(preset, detail, (1400.0, 900.0))
}

/// The same page at a chosen viewport.
fn team_chat_scene_at(
    preset: protocol::team::TeamPreset,
    detail: protocol::team::TeamThreadDetail,
    viewport: (f32, f32),
) -> Runtime<State> {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "Dev", None, 0),
        bot_entry("b3", "QA", None, 0),
    ];
    let team_id = preset.id.clone();
    feed_team_list(&mut s, vec![(preset, Vec::new())]);
    let mut rt = Runtime::new(s, view, viewport, Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    rt.frame(0.1);
    feed_thread_list(&mut rt.state, &team_id, vec![detail.thread.clone()], None);
    feed_thread(&mut rt.state, detail);
    rt.invalidate();
    settle(&mut rt);
    rt
}

fn alpha_team() -> protocol::team::TeamPreset {
    let mut preset = team_preset(
        "t1",
        "Alpha",
        &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
    );
    preset.members[1].role = "backend".into();
    preset
}

#[test]
fn a_member_post_shows_its_name_and_a_short_role_chip() {
    let thread = team_thread("th1", "t1", "Plan it", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    for (seq, (name, bot)) in [("Scout", "b1"), ("Dev", "b2")].into_iter().enumerate() {
        detail.posts.push(team_post(
            &format!("p{seq}"),
            "th1",
            seq as i64 + 1,
            protocol::team::TeamPostKind::Member,
            Some(bot),
            name,
            "Done.",
            protocol::team::TeamPostStatus::Done,
        ));
    }
    let mut preset = alpha_team();
    preset.members[1].role =
        "Makes the code changes the lead assigns and checks them before handing them on.".into();
    let rt = team_chat_scene_at(preset, detail, (1100.0, 720.0));
    let elements = els(&rt);
    let lead_chip = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("post-role:p0"))
        .expect("the lead's post has a role chip");
    assert!(
        elements
            .iter()
            .any(|e| e.text.as_deref() == Some("Lead") && e.rect[1] >= lead_chip.rect[1] - 1.0)
    );
    // Dev's name already says its role, so no chip; the long description stays out of the row.
    assert!(
        !elements
            .iter()
            .any(|e| e.key.as_deref() == Some("post-role:p1"))
    );
    assert!(!bot_has(
        &rt,
        "Makes the code changes the lead assigns and checks them before handing them on."
    ));
    let name = elements
        .iter()
        .find(|e| e.text.as_deref() == Some("Scout"))
        .expect("the name is shown");
    assert!(
        name.rect[2] > 30.0,
        "the name is not cut short: {:?}",
        name.rect
    );
}

#[test]
fn a_member_post_shows_how_full_its_context_was() {
    let thread = team_thread("th1", "t1", "Plan it", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    for (seq, (name, bot, used)) in [
        ("Scout", "b1", 40_000),
        ("Dev", "b2", 170_000),
        ("QA", "b3", 160_000),
        ("Big", "b4", 300_000),
        ("Roomy", "b5", 250_000),
    ]
    .into_iter()
    .enumerate()
    {
        // The last two run on a 1M-token window.
        let size = if used >= 250_000 { 1_000_000 } else { 200_000 };
        let mut post = team_post(
            &format!("p{seq}"),
            "th1",
            seq as i64 + 1,
            protocol::team::TeamPostKind::Member,
            Some(bot),
            name,
            "Done.",
            protocol::team::TeamPostStatus::Done,
        );
        post.context = Some(protocol::team::ContextUsage { used, size });
        detail.posts.push(post);
    }
    let rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let label = |text: &str| {
        els(&rt)
            .into_iter()
            .find(|element| element.text.as_deref() == Some(text))
            .unwrap_or_else(|| panic!("{text} is shown"))
    };
    assert_eq!(label("20% context").text_color, Some(rt.state.ink.muted));
    assert_eq!(
        label("85% context, compacting soon").text_color,
        Some(rt.state.ink.warning)
    );
    // On a 200K window the warning starts at 80%.
    assert_eq!(
        label("80% context, compacting soon").text_color,
        Some(rt.state.ink.warning)
    );
    // On a 1M window the agent compacts near 367K, so 30% already warns
    // and 25% does not.
    assert_eq!(
        label("30% context, compacting soon").text_color,
        Some(rt.state.ink.warning)
    );
    assert_eq!(label("25% context").text_color, Some(rt.state.ink.muted));
    // Each label sits in its member's header line.
    let post = els(&rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some("post:p1"))
        .expect("Dev's post is shown");
    let context = label("85% context, compacting soon");
    let middle = context.rect[1] + context.rect[3] / 2.0;
    assert!(
        middle > post.rect[1] && middle < post.rect[1] + 30.0,
        "{post:?} {context:?}"
    );
}

#[test]
fn a_team_member_file_uri_opens_only_within_a_registered_project() {
    let thread = team_thread("th1", "t1", "Read the plan", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.posts.push(team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b2"),
        "Dev",
        "See file:///work/a/web/docs/plan.md",
        protocol::team::TeamPostStatus::Done,
    ));
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let link = els(&rt)
        .into_iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("See file:///"))
        })
        .expect("the member's file URI is visible");
    let (x, y) = (link.rect[0] + 75.0, link.rect[1] + 7.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some("File links open only inside an added project.")
    );
}

/// A real project directory and a sibling worktree, each with `src/main.rs` and
/// `docs/plan.md`: a file link is resolved on disk before it previews.
fn chat_link_dirs(name: &str) -> (String, String) {
    let base = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("rune-{name}-{}", std::process::id()));
    let (web, feature) = (base.join("web"), base.join("web-feature"));
    for dir in [&web, &feature] {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(dir.join("docs/plan.md"), "# plan\n").unwrap();
    }
    (
        web.to_string_lossy().into_owned(),
        feature.to_string_lossy().into_owned(),
    )
}

#[test]
fn a_team_member_markdown_file_link_opens_a_read_only_preview() {
    let (web, _) = chat_link_dirs("team-link");
    let thread = team_thread("th1", "t1", "Read the plan", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.posts.push(team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b2"),
        "Dev",
        &format!("[source](file://{web}/docs/plan.md)"),
        protocol::team::TeamPostStatus::Done,
    ));
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    rt.state.editor.projects = vec![project("p1", "web", &web)];
    let link = els(&rt)
        .into_iter()
        .find(|e| e.role == "link" && e.text.as_deref() == Some("source"))
        .expect("member Markdown file link");
    let (x, y) = (
        link.rect[0] + link.rect[2] / 2.0,
        link.rect[1] + link.rect[3] / 2.0,
    );
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.view, View::Preview);
    assert_eq!(
        rt.state
            .preview
            .active_tab()
            .unwrap()
            .located
            .as_ref()
            .map(|l| l.relative.as_str()),
        Some("docs/plan.md")
    );
    assert!(rt.state.editor.doc.is_none());
    let _ = std::fs::remove_dir_all(std::path::Path::new(&web).parent().unwrap());
}

#[test]
fn a_worker_report_file_uri_stays_inert() {
    let uri = "file:///work/a/web/src/main.rs";
    let thread = team_thread("th1", "t1", "Read the plan", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        uri,
        protocol::team::TeamPostStatus::Done,
    );
    post.worker_id = Some("w1".into());
    detail.posts.push(post);
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    rt.state.editor.projects = vec![project("p1", "web", "/work/a/web")];
    let text = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some(uri))
        .expect("the worker report is visible");
    let (x, y) = (text.rect[0] + 50.0, text.rect[1] + 7.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.view, View::Bots);
    assert!(rt.state.notice.is_none());
}

#[test]
fn a_team_owner_file_uri_is_clickable_without_markdown_formatting() {
    let uri = "file:///work/a/web/docs/plan.md";
    let thread = team_thread("th1", "t1", "Read the plan", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.posts.push(team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Owner,
        None,
        "You",
        uri,
        protocol::team::TeamPostStatus::Done,
    ));
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let link = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some(uri))
        .expect("the owner's file URI is visible");
    let (x, y) = (link.rect[0] + 55.0, link.rect[1] + 7.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some("File links open only inside an added project.")
    );
}

#[test]
fn bots_team_chat_lists_threads_opens_one_and_renders_posts() {
    let thread = team_thread("th1", "t1", "Please fix the checkout", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.posts = vec![
        team_post(
            "p1",
            "th1",
            1,
            protocol::team::TeamPostKind::Owner,
            None,
            "You",
            "Please fix the checkout",
            protocol::team::TeamPostStatus::Done,
        ),
        team_post(
            "p2",
            "th1",
            2,
            protocol::team::TeamPostKind::Member,
            Some("b2"),
            "Dev",
            "On it.",
            protocol::team::TeamPostStatus::Done,
        ),
        team_post(
            "p3",
            "th1",
            3,
            protocol::team::TeamPostKind::System,
            None,
            "",
            "Task started: Fix the checkout",
            protocol::team::TeamPostStatus::Done,
        ),
    ];
    let second = team_thread("th2", "t1", "Second thread", 90);
    let mut rt = team_chat_scene(alpha_team(), detail);
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamThreadOpen { thread_id, .. }) if thread_id == "th1"
    ));
    assert!(
        bot_has(&rt, "Please fix the checkout"),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Dev"));
    assert!(bot_has(&rt, "On it."));
    assert!(bot_has(&rt, "Task started: Fix the checkout"));
    assert_no_horizontal_overflow(&rt, 1400.0);

    feed_thread_list(
        &mut rt.state,
        "t1",
        vec![
            second.clone(),
            team_thread("th1", "t1", "Please fix the checkout", 100),
        ],
        None,
    );
    rt.invalidate();
    settle(&mut rt);
    click_label(&mut rt, "Second thread");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamThreadOpen { thread_id, .. }) if thread_id == "th2"
    ));
    let _ = second;
}

#[test]
fn bots_team_chat_shows_tasks_gates_and_worker_facts_without_rendering_report_links() {
    use protocol::team::{
        TeamDispatch, TeamDispatchStatus, TeamGate, TeamTask, TeamTaskStatus, TeamWorker,
        TeamWorkerStatus,
    };

    let thread = team_thread("th1", "t1", "Shipping", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.tasks.push(TeamTask {
        id: "T1".into(),
        thread_id: "th1".into(),
        title: "Fix the invoice".into(),
        spec: "Do the work".into(),
        status: TeamTaskStatus::Blocked,
        block_reason: Some("Waiting for an answer".into()),
        depends_on: vec!["T0".into()],
        created_at: 1,
        updated_at: 2,
    });
    detail.gates.push(TeamGate {
        id: "G1".into(),
        thread_id: "th1".into(),
        task_id: "T1".into(),
        question: "Which currency should we use?".into(),
        options: vec!["USD".into(), "EUR".into()],
        resolution: None,
        created_at: 1,
        resolved_at: None,
    });
    detail.gates.push(TeamGate {
        id: "G2".into(),
        thread_id: "th1".into(),
        task_id: "T1".into(),
        question: "Choose a currency".into(),
        options: vec!["USD".into(), "EUR".into()],
        resolution: Some("USD".into()),
        created_at: 2,
        resolved_at: Some(3),
    });
    detail.workers.push(TeamWorker {
        id: "hidden-worker".into(),
        thread_id: "th1".into(),
        label: "W1".into(),
        task_id: "T1".into(),
        bot_id: "hidden-bot".into(),
        ad_hoc: true,
        agent_id: "devin".into(),
        agent_label: "devin".into(),
        chat_id: None,
        branch: "goko/worker-one".into(),
        path: "/tmp/worker-one".into(),
        base_sha: "abc1234".into(),
        status: TeamWorkerStatus::Running,
        cleared: false,
        accepted_sha: None,
        created_at: 1,
        updated_at: 2,
        context: None,
    });
    detail.workers.push(TeamWorker {
        id: "member-worker".into(),
        thread_id: "th1".into(),
        label: "W2".into(),
        task_id: "T1".into(),
        bot_id: "b2".into(),
        ad_hoc: false,
        agent_id: "opencode".into(),
        agent_label: "OpenCode".into(),
        chat_id: None,
        branch: "goko/worker-two".into(),
        path: "/tmp/worker-two".into(),
        base_sha: "abc1234".into(),
        status: TeamWorkerStatus::WaitingForYou,
        cleared: false,
        accepted_sha: None,
        created_at: 2,
        updated_at: 3,
        context: None,
    });
    detail.dispatches.push(TeamDispatch {
        id: "d1".into(),
        thread_id: "th1".into(),
        worker_id: "hidden-worker".into(),
        task_id: "T1".into(),
        attempt: 1,
        status: TeamDispatchStatus::Succeeded,
        outcome: Some("succeeded".into()),
        summary: Some("Ready for review.".into()),
        facts: Some(
            serde_json::json!({
                "branch": "goko/worker-one",
                "head": "0123456789abcdef",
                "clean": true,
                "changed": 3
            })
            .to_string(),
        ),
        created_at: 1,
        updated_at: 2,
    });
    let report = "[click](https://example.com) is untrusted";
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        report,
        protocol::team::TeamPostStatus::Done,
    );
    post.worker_id = Some("hidden-worker".into());
    detail.posts.push(post);
    // 41 pt taller than before: the Bots view now keeps the tab bar.
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 761.0));
    rt.state.editor.acp.agents.push(app_core::acp::AcpAgent {
        id: "devin".into(),
        label: "Devin".into(),
        enabled: true,
        command: "devin acp".into(),
        prompt: String::new(),
        available: true,
        is_default: false,
    });
    rt.invalidate();
    settle(&mut rt);
    let lines = texts_on(&rt);
    for text in [
        "Fix the invoice",
        "Waiting for an answer",
        "Which currency should we use?",
        "W1",
        "Devin",
        "Ready for review.",
        "0123456",
        "3 changed file(s)",
        "after T0",
        "Options: USD, EUR",
        "Resolved: USD",
        "2 workers",
        "1 waiting on you",
        "W2 - Dev",
        report,
    ] {
        assert!(
            lines.iter().any(|line| line.contains(text)),
            "{text}: {lines:?}"
        );
    }
    assert!(
        els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("worker-post:p1")),
        "worker report is quoted and attributed"
    );
    assert!(
        !els(&rt).iter().any(|e| e.role == "link"),
        "worker reports are quoted text, not markdown links"
    );
    let messages = els(&rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some("team-messages"))
        .expect("message column");
    assert!(
        messages.rect[3] > 80.0,
        "cards leave room for the thread: {:?}",
        messages.rect
    );
    assert_no_horizontal_overflow(&rt, 1100.0);
}

#[test]
fn bots_team_chat_new_posts_stay_visible_beside_many_settled_workers() {
    let mut detail = team_detail(
        team_thread("th1", "t1", "Work", 100),
        vec![team_post(
            "fresh",
            "th1",
            11,
            protocol::team::TeamPostKind::Owner,
            None,
            "You",
            "Latest owner note",
            protocol::team::TeamPostStatus::Done,
        )],
        Vec::new(),
        None,
    );
    for number in 1..=10 {
        detail.workers.push(protocol::team::TeamWorker {
            id: format!("worker-{number}"),
            thread_id: "th1".into(),
            label: format!("W{number}"),
            task_id: format!("T{number}"),
            bot_id: "b2".into(),
            ad_hoc: false,
            agent_id: "devin".into(),
            agent_label: "devin".into(),
            chat_id: None,
            branch: format!("worker-{number}"),
            path: "/tmp/work".into(),
            base_sha: "abc1234".into(),
            status: protocol::team::TeamWorkerStatus::Done,
            cleared: false,
            accepted_sha: None,
            created_at: i64::from(number),
            updated_at: i64::from(number),
            context: None,
        });
    }
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let note = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some("Latest owner note"))
        .expect("latest post is mounted");
    assert!(
        note.visible[3] > 0.5,
        "latest post hidden behind settled cards: {:?}",
        note
    );
    assert!(
        !bot_has(&rt, "0 workers"),
        "settled workers should not leave an empty tray"
    );
    let elements = els(&rt);
    let context = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("team-context"))
        .expect("bounded worker cards");
    let (x, y) = (
        context.rect[0] + context.rect[2] / 2.0,
        context.rect[1] + context.rect[3] / 2.0,
    );
    for _ in 0..5 {
        rt.wheel_event(rune::WheelEvent::new(0.0, -320.0).at(x, y));
        rt.frame(1.0 / 60.0);
    }
    let last = els(&rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some("team-worker:W10"))
        .expect("last worker card mounted");
    assert!(last.visible[3] > 0.5, "worker cards did not scroll");
}

#[test]
fn bots_team_chat_task_list_is_bounded_with_many_tasks() {
    let mut detail = team_detail(
        team_thread("th1", "t1", "Work", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    for number in 0..20 {
        detail.tasks.push(protocol::team::TeamTask {
            id: format!("T{number}"),
            thread_id: "th1".into(),
            title: format!("Task number {number}"),
            spec: String::new(),
            status: protocol::team::TeamTaskStatus::Ready,
            block_reason: None,
            depends_on: Vec::new(),
            created_at: i64::from(number),
            updated_at: i64::from(number),
        });
    }
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    // With the side panel closed the task list sits above the messages.
    bots::team_chat::toggle_panel(&mut rt.state);
    rt.invalidate();
    settle(&mut rt);
    let elements = els(&rt);
    let list = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("team-tasks"))
        .expect("task list");
    let messages = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("team-messages"))
        .expect("message pane");
    assert!(
        list.rect[3] <= 120.5,
        "task list is too tall: {:?}",
        list.rect
    );
    assert!(
        list.rect[1] + list.rect[3] <= messages.rect[1] + 0.5,
        "task list overlaps messages"
    );
    let last = elements
        .iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("Task number 19"))
        })
        .expect("last task mounted for scrolling");
    assert!(
        last.visible[3] < 0.5,
        "last task should be clipped by its scroll viewport: {:?}",
        last
    );
    let (x, y) = (
        list.rect[0] + list.rect[2] / 2.0,
        list.rect[1] + list.rect[3] / 2.0,
    );
    for _ in 0..3 {
        rt.wheel_event(rune::WheelEvent::new(0.0, -160.0).at(x, y));
        rt.frame(1.0 / 60.0);
    }
    let last = els(&rt)
        .into_iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("Task number 19"))
        })
        .expect("last task remains mounted");
    assert!(last.visible[3] > 0.5, "task list did not scroll to its end");
}

#[test]
fn bots_team_chat_worker_card_keeps_a_bounded_previous_report_during_follow_up() {
    use protocol::team::{
        TeamDispatch, TeamDispatchStatus, TeamTask, TeamTaskStatus, TeamWorker, TeamWorkerStatus,
    };

    let mut detail = team_detail(
        team_thread("th1", "t1", "Work", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    let long_title = "Fix a long task title ".repeat(8);
    detail.tasks.push(TeamTask {
        id: "T1".into(),
        thread_id: "th1".into(),
        title: long_title.clone(),
        spec: String::new(),
        status: TeamTaskStatus::Dispatched,
        block_reason: None,
        depends_on: Vec::new(),
        created_at: 1,
        updated_at: 2,
    });
    detail.workers.push(TeamWorker {
        id: "worker-1".into(),
        thread_id: "th1".into(),
        label: "W1".into(),
        task_id: "T1".into(),
        bot_id: "b2".into(),
        ad_hoc: false,
        agent_id: "opencode".into(),
        agent_label: "OpenCode".into(),
        chat_id: None,
        branch: "goko/worker".into(),
        path: "/tmp/work".into(),
        base_sha: "abc1234".into(),
        status: TeamWorkerStatus::Running,
        cleared: false,
        accepted_sha: None,
        created_at: 1,
        updated_at: 2,
        context: None,
    });
    let summary = format!("Review summary: {}", "word ".repeat(1200));
    detail.dispatches.push(TeamDispatch {
        id: "first".into(),
        thread_id: "th1".into(),
        worker_id: "worker-1".into(),
        task_id: "T1".into(),
        attempt: 1,
        status: TeamDispatchStatus::Succeeded,
        outcome: Some("succeeded".into()),
        summary: Some(summary),
        facts: Some(
            serde_json::json!({
                "branch": "goko/worker",
                "head": "deadbeef123",
                "clean": true,
                "changed": 1
            })
            .to_string(),
        ),
        created_at: 1,
        updated_at: 2,
    });
    let mut follow_up = detail.dispatches[0].clone();
    follow_up.id = "second".into();
    follow_up.attempt = 2;
    follow_up.status = TeamDispatchStatus::Running;
    follow_up.outcome = None;
    follow_up.summary = None;
    follow_up.facts = None;
    detail.dispatches.push(follow_up);

    let rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let elements = els(&rt);
    let excerpt = elements
        .iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|s| s.starts_with("Review summary:"))
        })
        .expect("the last settled report remains on the card");
    assert!(
        excerpt.text.as_ref().unwrap().len() <= 283
            && excerpt.text.as_ref().unwrap().ends_with("..."),
        "card excerpt should be short"
    );
    assert!(
        texts_on(&rt).iter().any(|text| text.contains("deadbee")),
        "prior observed commit remains visible"
    );
    let title = elements
        .iter()
        .find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains(&long_title))
        })
        .expect("full task title remains readable in the card");
    let context = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("team-context"))
        .expect("coordinator section");
    assert!(
        title.rect[0] >= context.rect[0]
            && title.rect[0] + title.rect[2] <= context.rect[0] + context.rect[2],
        "task title overflows its card: {:?}",
        title.rect
    );
    assert_no_horizontal_overflow(&rt, 1100.0);
}

#[test]
fn bots_team_chat_long_worker_report_stays_inside_a_narrow_thread() {
    let mut detail = team_detail(
        team_thread("th1", "t1", "Work", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    let report = format!("Report: {}", "unbroken_token".repeat(60));
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        &report,
        protocol::team::TeamPostStatus::Done,
    );
    post.worker_id = Some("W1".into());
    detail.posts.push(post);
    let rt = team_chat_scene_at(alpha_team(), detail, (1100.0, 720.0));
    let messages = els(&rt)
        .into_iter()
        .find(|element| element.key.as_deref() == Some("team-messages"))
        .expect("the message column is visible");
    let text = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some(report.as_str()))
        .expect("worker report is visible");
    assert!(
        text.rect[0] >= messages.rect[0]
            && text.rect[0] + text.rect[2] <= messages.rect[0] + messages.rect[2],
        "report is clipped: text={:?}, messages={:?}",
        text.rect,
        messages.rect
    );
    assert!(
        text.text_size
            .is_some_and(|size| size[0] <= text.rect[2] + 0.5),
        "the drawn glyphs must wrap inside the report: {:?}",
        text.text_size
    );
    assert_no_horizontal_overflow(&rt, 1100.0);
}

#[test]
fn bots_team_chat_composer_shows_the_audience_and_member_chips_insert_mentions() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, Vec::new(), Vec::new(), None),
    );
    let lines = |rt: &Runtime<State>| texts_on(rt);
    assert!(lines(&rt).iter().any(|text| text == "To Scout (lead)"));

    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("@Dev hi");
    rt.invalidate();
    settle(&mut rt);
    assert!(
        lines(&rt).iter().any(|text| text == "To Dev"),
        "{:?}",
        lines(&rt)
    );

    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("@Ghost hi");
    rt.invalidate();
    settle(&mut rt);
    assert!(
        lines(&rt)
            .iter()
            .any(|text| text == "@Ghost isn't in this team"),
        "{:?}",
        lines(&rt)
    );

    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("`@Dev` hi");
    rt.invalidate();
    settle(&mut rt);
    assert!(lines(&rt).iter().any(|text| text == "To Scout (lead)"));

    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("");
    rt.invalidate();
    settle(&mut rt);
    click_label(&mut rt, "Mention Dev");
    assert_eq!(rt.state.bots.teams.thread.draft.text, "@Dev ");
}

#[test]
fn bots_team_chat_recipient_chip_picks_who_gets_an_unaddressed_message() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, Vec::new(), Vec::new(), None),
    );
    assert!(bot_has(&rt, "To Scout (lead)"));
    assert!(!bot_has(&rt, "To Lead (lead)"));
    click_key(&mut rt, "team-recipient");
    settle(&mut rt);
    // Scout, Dev, QA, a separator, then Everyone.
    click_key(&mut rt, "team-recipient-menu-item1");
    settle(&mut rt);
    assert_eq!(
        rt.state.bots.teams.thread.recipient,
        bots::team_chat::Recipient::Member("b2".into())
    );
    assert!(bot_has(&rt, "To Dev"), "{:?}", texts_on(&rt));

    // A mention in the message wins over the chip.
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("@QA check this");
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "To QA"), "{:?}", texts_on(&rt));

    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("please fix the cart");
    bots::team_chat::send(&mut rt.state);
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadPost { text, .. }) => {
            assert_eq!(text, "@Dev please fix the cart");
        }
        other => panic!("expected bot.team_thread.post, got {other:?}"),
    }
}

#[test]
fn bots_team_chat_enter_sends_and_a_retry_reuses_the_message_id() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, Vec::new(), Vec::new(), None),
    );
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("hello");
    let enter = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    assert!(bots::team_chat::composer_key(&mut rt.state, &enter));
    let first = match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadPost {
            message_id, text, ..
        }) => {
            assert_eq!(text, "hello");
            message_id.clone()
        }
        other => panic!("expected bot.team_thread.post, got {other:?}"),
    };
    bots::state::feed_chat_error(
        &mut rt.state,
        bots::team_chat::Pending::Post {
            message_id: first.clone(),
        },
        app_core::error::BridgeError::new(
            app_core::error::Code::Daemon(protocol::message::ErrorCode::InvalidArgument),
            "the daemon refused the post",
        ),
    );
    assert_eq!(rt.state.bots.teams.thread.draft.text, "hello");
    assert!(bots::team_chat::composer_key(&mut rt.state, &enter));
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadPost { message_id, .. }) => {
            assert_eq!(
                message_id, &first,
                "a retry of the same draft reuses its UUID"
            );
        }
        other => panic!("expected bot.team_thread.post, got {other:?}"),
    }
    assert_eq!(
        rt.state
            .bots
            .sent
            .iter()
            .filter(|request| matches!(
                request,
                protocol::message::Request::BotTeamThreadPost { .. }
            ))
            .count(),
        2
    );
}

#[test]
fn bots_team_chat_pm_question_routes_send_to_the_run_answer() {
    let thread = team_thread("th1", "t1", "Clarify the checkout", 100);
    let mut run = team_run("r1", protocol::team::TeamRunStatus::NeedsYou, "th1");
    run.question = Some(protocol::team::TeamQuestion {
        id: "q1".into(),
        questions: vec!["Which total?".into()],
    });
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, Vec::new(), vec![run], Some("r1")),
    );
    assert!(bot_has(&rt, "PM asks: Which total?"), "{:?}", texts_on(&rt));
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("Only merchandise.");
    let enter = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    assert!(bots::team_chat::composer_key(&mut rt.state, &enter));
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamRunAct {
            run_id,
            revision,
            action,
            ..
        }) => {
            assert_eq!(run_id, "r1");
            assert_eq!(*revision, 2);
            assert_eq!(
                action,
                &protocol::team::TeamRunAction::Answer {
                    question_id: "q1".into(),
                    text: "Only merchandise.".into(),
                }
            );
        }
        other => panic!("expected bot.team_run.act, got {other:?}"),
    }
    assert!(!rt.state.bots.sent.iter().any(|request| matches!(
        request,
        protocol::message::Request::BotTeamThreadPost { .. }
    )));
}

#[test]
fn bots_team_settings_lead_switch_prefills_worker_defaults_and_saves_them() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "Dev", None, 0),
        bot_entry("b3", "QA", None, 0),
    ];
    feed_team_list(
        &mut s,
        vec![(
            team_preset(
                "t1",
                "Alpha",
                &[("b1", "Scout"), ("b2", "Dev"), ("b3", "QA")],
            ),
            Vec::new(),
        )],
    );
    let mut rt = Runtime::new(s, view, (1400.0, 1400.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "Alpha");
    settle(&mut rt);
    click_label(&mut rt, "Team settings");
    settle(&mut rt);
    assert!(!rt.state.bots.teams.form.as_ref().unwrap().lead_runs_workers);

    click_label(&mut rt, "Lead can run workers");
    settle(&mut rt);
    {
        let form = rt.state.bots.teams.form.as_ref().unwrap();
        assert!(form.lead_runs_workers);
        assert_eq!(form.worker_agent_id, "opencode");
        assert_eq!(
            form.worker_permission,
            Some(protocol::bot::PermissionMode::FullAccess)
        );
    }
    click_label(&mut rt, "Save");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamPresetAct { action, .. }) => {
            match action.as_ref() {
                protocol::team::TeamPresetAction::Save {
                    lead_runs_workers,
                    worker_agent_id,
                    worker_permission,
                    ..
                } => {
                    assert!(*lead_runs_workers);
                    assert_eq!(worker_agent_id, "opencode");
                    assert_eq!(
                        *worker_permission,
                        Some(protocol::bot::PermissionMode::FullAccess)
                    );
                }
                other => panic!("expected a save action, got {other:?}"),
            }
        }
        other => panic!("expected bot.team_preset.act, got {other:?}"),
    }
}

#[test]
fn bots_team_thread_target_chip_warning_and_target_sheet_needs_only_project_and_branch() {
    let dir = app_core::test_support::TempDir::new("team-target-sheet");
    let root = dir.path().join("web");
    let fix = dir.path().join("web-fix");
    let other = dir.path().join("api");
    for folder in [&root, &fix, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (root, fix, other) = (
        root.to_str().unwrap().to_owned(),
        fix.to_str().unwrap().to_owned(),
        other.to_str().unwrap().to_owned(),
    );
    let mut preset = alpha_team();
    preset.lead_runs_workers = true;
    let thread = team_thread("th1", "t1", "Fix the checkout", 100);
    let posts = vec![team_post(
        "o1",
        "th1",
        1,
        protocol::team::TeamPostKind::Owner,
        None,
        "You",
        &format!("The bug is in {fix}/src/cart.rs, please fix it."),
        protocol::team::TeamPostStatus::Done,
    )];
    let mut rt = team_chat_scene(preset, team_detail(thread, posts, Vec::new(), None));
    rt.state.editor.projects = vec![project("p1", "web", &root), project("p2", "api", &other)];
    // The editor shows another project; the path in the message wins.
    rt.state.editor.project_id = Some("p2".into());
    let mut linked = wt("web-fix", &fix, false);
    linked.branch = Some("fix-cart".into());
    linked.dirty = Some(true);
    rt.state.editor.sidebar_worktrees.insert(
        "p1".into(),
        crate::editor::state::SidebarWorktrees {
            list: Some(WorktreeList {
                repo: true,
                worktrees: vec![wt("web", &root, true), linked],
            }),
            loading: false,
            error: None,
        },
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Set project and branch"),
        "{:?}",
        texts_on(&rt)
    );
    assert!(!bot_has(&rt, "Set a project to let the lead run workers"));

    click_key(&mut rt, "team-target-chip");
    settle(&mut rt);
    {
        let sheet = rt.state.bots.teams.thread.start.as_ref().unwrap();
        assert_eq!(sheet.project.as_deref(), Some("p1"));
        assert_eq!(sheet.folder.as_deref(), Some(fix.as_str()));
    }
    // The base is the branch checked out in that worktree, not at the root.
    bots::team_runs::on_branches(
        &mut rt.state,
        "p1",
        &Ok(crate::editor::backend::ReplyData::WorktreeBranches(
            app_core::worktrees::WorktreeBranches {
                branches: vec![
                    app_core::worktrees::BranchInfo {
                        name: "main".into(),
                        checked_out_at: Some(root.clone()),
                    },
                    app_core::worktrees::BranchInfo {
                        name: "fix-cart".into(),
                        checked_out_at: Some(fix.clone()),
                    },
                ],
                bases: vec![
                    app_core::worktrees::BaseRef {
                        name: "main".into(),
                        kind: "local".into(),
                    },
                    app_core::worktrees::BaseRef {
                        name: "fix-cart".into(),
                        kind: "local".into(),
                    },
                ],
            },
        )),
    );
    rt.invalidate();
    settle(&mut rt);
    assert_eq!(
        rt.state
            .bots
            .teams
            .thread
            .start
            .as_ref()
            .unwrap()
            .base
            .as_deref(),
        Some("refs/heads/fix-cart")
    );
    assert!(bot_has(
        &rt,
        "web-fix has uncommitted changes. Workers start from the last commit of fix-cart, so those changes are not included."
    ));
    assert!(!bot_has(
        &rt,
        "I trust this project to run these checks on this computer"
    ));
    assert!(
        button_enabled(&rt, "Save"),
        "no checks and no trust are needed"
    );

    // Optional checks still need the trust confirmation.
    click_label(&mut rt, "Add checks (optional)");
    settle(&mut rt);
    rt.state.bots.teams.thread.start.as_mut().unwrap().command =
        rune::edit::TextEdit::new("cargo test");
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(
        &rt,
        "I trust this project to run these checks on this computer"
    ));
    assert!(
        !button_enabled(&rt, "Save"),
        "checks need the trust confirmation"
    );
    rt.state.bots.teams.thread.start.as_mut().unwrap().command = rune::edit::TextEdit::new("");
    rt.invalidate();
    settle(&mut rt);
    assert!(button_enabled(&rt, "Save"));
    click_label(&mut rt, "Save");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadSetTarget {
            thread_id,
            project_id,
            base_ref,
            checks,
            trust,
            ..
        }) => {
            assert_eq!(thread_id, "th1");
            assert_eq!(project_id, "p1");
            assert_eq!(base_ref, "refs/heads/fix-cart");
            assert!(checks.is_empty());
            assert!(!*trust);
        }
        other => panic!("expected bot.thread.set_target, got {other:?}"),
    }

    let mut saved = team_detail(
        team_thread("th1", "t1", "Fix the checkout", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    saved.target = Some(protocol::team::TeamTarget {
        project_id: "p1".into(),
        base_ref: "refs/heads/main".into(),
        checks: Vec::new(),
    });
    bots::state::feed_start(
        &mut rt.state,
        bots::team_chat_start::Pending::Target,
        serde_json::to_value(saved).unwrap(),
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "web · main"), "{:?}", texts_on(&rt));
    assert!(!bot_has(&rt, "Set project and branch"));
}

#[test]
fn bots_team_thread_target_chip_menu_holds_skills_and_a_new_thread_for_the_editor() {
    let mut thread = team_thread("th1", "t1", "Plan the work", 100);
    thread.project_id = Some("p1".into());
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![
        project("p1", "Checkout", "/work/checkout"),
        project("p2", "Payments", "/work/payments"),
    ];
    rt.state.editor.project_id = Some("p2".into());
    rt.invalidate();
    settle(&mut rt);
    assert!(!bot_has(&rt, "New thread for Payments"));
    click_label(&mut rt, "Thread options");
    settle(&mut rt);
    assert!(bot_has(&rt, "Set target"));
    assert!(bot_has(&rt, "Project skills"));
    click_label(&mut rt, "New thread for Payments");
    settle(&mut rt);
    assert!(rt.state.bots.teams.thread.selected_thread.is_none());
    assert!(matches!(
        rt.state.bots.teams.thread.choice,
        bots::team_thread_project::Choice::Project(ref id) if id == "p2"
    ));
}

#[test]
fn bots_team_chat_activity_line_shows_who_replies_works_and_waits() {
    let thread = team_thread("th1", "t1", "Ship it", 100);
    let posts = vec![team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b1"),
        "Scout",
        "Thinking…",
        protocol::team::TeamPostStatus::Running,
    )];
    let mut detail = team_detail(thread, posts, Vec::new(), None);
    detail.waiting = vec!["QA".into()];
    detail.tasks.push(protocol::team::TeamTask {
        id: "T1".into(),
        thread_id: "th1".into(),
        title: "Fix the cart".into(),
        spec: "Do it".into(),
        status: protocol::team::TeamTaskStatus::Dispatched,
        block_reason: None,
        depends_on: Vec::new(),
        created_at: 1,
        updated_at: 2,
    });
    detail.workers.push(worker_entry(
        "w1",
        "W1",
        protocol::team::TeamWorkerStatus::WaitingForYou,
        false,
    ));
    let rt = team_chat_scene(alpha_team(), detail);
    let line = els(&rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some("team-activity"))
        .expect("the activity line is mounted");
    let composer = els(&rt)
        .into_iter()
        .find(|e| e.key.as_deref() == Some("team-composer"))
        .expect("the composer is mounted")
        .rect[1];
    assert!(line.rect[1] < composer, "{line:?}");
    assert!(bot_has(&rt, "Scout is replying"), "{:?}", texts_on(&rt));
    assert!(bot_has(&rt, "Dev on T1: Fix the cart (waiting for you)"));
    assert!(bot_has(&rt, "Waiting: QA"));
}

#[test]
fn bots_team_chat_side_panel_lists_tasks_and_workers_and_folds_away() {
    let thread = team_thread("th1", "t1", "Ship it", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    detail.tasks.push(protocol::team::TeamTask {
        id: "T1".into(),
        thread_id: "th1".into(),
        title: "Fix the cart".into(),
        spec: "Do it".into(),
        status: protocol::team::TeamTaskStatus::Dispatched,
        block_reason: None,
        depends_on: Vec::new(),
        created_at: 1,
        updated_at: 2,
    });
    let mut worker = worker_entry("w1", "W1", protocol::team::TeamWorkerStatus::Done, false);
    worker.context = Some(protocol::team::ContextUsage {
        used: 85_000,
        size: 100_000,
    });
    detail.workers.push(worker);
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1280.0, 760.0));
    settle(&mut rt);
    let elements = els(&rt);
    let panel = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("team-side-panel"))
        .expect("the side panel is open by default");
    let messages = elements
        .iter()
        .find(|e| e.key.as_deref() == Some("team-messages"))
        .expect("the message pane");
    assert!(
        messages.rect[0] + messages.rect[2] <= panel.rect[0] + 0.5,
        "the panel sits beside the messages: {messages:?} {panel:?}"
    );
    assert!(panel.rect[0] + panel.rect[2] <= 1280.5, "{panel:?}");
    assert!(
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some("team-panel-task:T1"))
    );
    assert!(bot_has(&rt, "Dev"), "{:?}", texts_on(&rt));
    assert!(bot_has(&rt, "Dispatched"));
    assert!(bot_has(&rt, "T1 · Done"));
    let full = elements
        .iter()
        .find(|e| e.text.as_deref() == Some("85% context, compacting soon"))
        .expect("the worker's context is shown");
    assert_eq!(full.text_color, Some(rt.state.ink.warning));
    // The task strip above the messages moved into the panel.
    assert!(
        !elements
            .iter()
            .any(|e| e.key.as_deref() == Some("team-tasks"))
    );

    click_key(&mut rt, "team-panel-toggle");
    settle(&mut rt);
    assert!(!rt.state.bots.teams.thread.panel_open);
    assert!(
        !els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("team-side-panel"))
    );
    assert!(
        els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("team-tasks"))
    );
}

#[test]
fn bots_team_chat_member_chips_wrap_instead_of_clipping() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let preset = team_preset(
        "t1",
        "Alpha",
        &[
            ("b1", "Scout"),
            ("b2", "Dev"),
            ("b3", "QA"),
            ("b4", "Observer"),
            ("b5", "Reviewer"),
        ],
    );
    let rt = team_chat_scene_at(
        preset,
        team_detail(thread, Vec::new(), Vec::new(), None),
        (1000.0, 900.0),
    );
    let elements = els(&rt);
    let composer = elements
        .iter()
        .find(|element| element.key.as_deref() == Some("team-composer"))
        .expect("the composer is on screen");
    let chips: Vec<_> = elements
        .iter()
        .filter(|element| {
            element
                .label
                .as_deref()
                .is_some_and(|label| label.starts_with("Mention "))
        })
        .collect();
    assert_eq!(chips.len(), 5, "{:?}", texts_on(&rt));
    for chip in &chips {
        assert!(
            chip.rect[0] >= composer.rect[0] - 0.5
                && chip.rect[0] + chip.rect[2] <= composer.rect[0] + composer.rect[2] + 0.5,
            "chip {:?} is clipped by the composer {:?}",
            chip.rect,
            composer.rect
        );
    }
    assert!(
        chips
            .iter()
            .any(|chip| chip.rect[1] > chips[0].rect[1] + 1.0),
        "the chips stayed on one line: {:?}",
        chips.iter().map(|chip| chip.rect).collect::<Vec<_>>()
    );
}

#[test]
fn bots_team_chat_a_review_card_approves_the_candidate_sha() {
    let thread = team_thread("th1", "t1", "Fix the checkout", 100);
    let mut run = team_run("r1", protocol::team::TeamRunStatus::ReadyForReview, "th1");
    run.candidate = Some(protocol::team::TeamCandidate {
        sha: "9d98cf1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e".into(),
        branch: "goko/team-1".into(),
        path: "/work/checkout".into(),
    });
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        "Task started: Fix the checkout",
        protocol::team::TeamPostStatus::Done,
    );
    post.run_id = Some("r1".into());
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, vec![post], vec![run], Some("r1")),
    );
    for label in ["Review diff", "Open code", "Approve"] {
        assert!(bot_has(&rt, label), "missing {label}: {:?}", texts_on(&rt));
    }
    click_label(&mut rt, "Approve");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamRunAct { action, .. }) => {
            assert_eq!(
                action,
                &protocol::team::TeamRunAction::Accept {
                    sha: "9d98cf1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e".into(),
                }
            );
        }
        other => panic!("expected bot.team_run.act, got {other:?}"),
    }
}

#[test]
fn bots_team_chat_a_running_member_shows_thinking_and_stop_stops_the_thread() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b2"),
        "Dev",
        "",
        protocol::team::TeamPostStatus::Running,
    );
    post.chat_id = Some("c1".into());
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, vec![post], Vec::new(), None),
    );
    assert!(bot_has(&rt, "Thinking…"), "{:?}", texts_on(&rt));
    click_label(&mut rt, "Stop");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadStop { thread_id, .. }) => {
            assert_eq!(thread_id, "th1");
        }
        other => panic!("expected bot.team_thread.stop, got {other:?}"),
    }
}

#[test]
fn bots_team_chat_new_thread_and_task_history_switch_the_page() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, Vec::new(), Vec::new(), None),
    );
    click_label(&mut rt, "New thread");
    assert!(rt.state.bots.teams.thread.selected_thread.is_none());
    assert!(rt.state.bots.teams.thread.new_thread);
    assert!(rt.state.bots.teams.thread.draft.focused);

    click_label(&mut rt, "Task history");
    assert_eq!(rt.state.bots.teams.pane, bots::team_runs::TeamPane::History);
    assert!(bot_has(&rt, "Back to chat"), "{:?}", texts_on(&rt));
    click_label(&mut rt, "Back to chat");
    assert_eq!(rt.state.bots.teams.pane, bots::team_runs::TeamPane::Chat);
}

#[test]
fn bots_team_chat_show_work_opens_the_worker_transcript() {
    let thread = team_thread("th1", "t1", "Plan", 100);
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b2"),
        "Dev",
        "The change is in.",
        protocol::team::TeamPostStatus::Done,
    );
    post.chat_id = Some("c1".into());
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, vec![post], Vec::new(), None),
    );
    click_label(&mut rt, "Show work");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotChatHistory {
            bot_id, chat_id, ..
        }) => {
            assert_eq!(bot_id, "b2");
            assert_eq!(chat_id, "c1");
        }
        other => panic!("expected bot.chat.history, got {other:?}"),
    }
    assert!(bot_has(&rt, "Back to thread"));
    bots::state::feed_chat(
        &mut rt.state,
        bots::team_chat::Pending::WorkHistory {
            chat_id: "c1".into(),
        },
        serde_json::json!({
            "messages": [{
                "id": "m1",
                "seq": 1,
                "role": "assistant",
                "kind": "text",
                "body": {"text": "I changed the total."},
                "created_at": 1,
            }],
            "has_more": false,
        }),
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "I changed the total."), "{:?}", texts_on(&rt));
}

#[test]
fn bots_team_chat_a_running_attempt_loads_and_shows_its_permission() {
    let thread = team_thread("th1", "t1", "Fix the checkout", 100);
    let run = team_run("r1", protocol::team::TeamRunStatus::Running, "th1");
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        "Task started: Fix the checkout",
        protocol::team::TeamPostStatus::Done,
    );
    post.run_id = Some("r1".into());
    let mut rt = team_chat_scene(
        alpha_team(),
        team_detail(thread, vec![post], vec![run.clone()], Some("r1")),
    );
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamRunOpen {
            run_id,
            attempt_id: None,
            ..
        }) if run_id == "r1"
    ));
    let attempt = team_attempt(
        "a1",
        protocol::team::TeamStage::Dev,
        "b2",
        Some("c1"),
        protocol::bot::TurnStatus::Running,
    );
    feed_run_detail(&mut rt.state, team_run_detail(run, vec![attempt.clone()]));
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamRunOpen {
            run_id,
            attempt_id: Some(attempt_id),
            ..
        }) if run_id == "r1" && attempt_id == "a1"
    ));
    feed_run_permissions(
        &mut rt.state,
        attempt,
        vec![team_permission("perm1", "c1", "Run the tests")],
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Dev is waiting for your permission."),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Allow"), "{:?}", texts_on(&rt));
    assert!(bot_has(&rt, "Needs you"), "{:?}", texts_on(&rt));
}

#[test]
fn bots_team_chat_reselecting_a_thread_reasks_for_its_pending_permission() {
    let (mut rt, attempt) = running_dev_attempt_scene();
    feed_run_permissions(
        &mut rt.state,
        attempt.clone(),
        vec![team_permission("perm1", "c1", "Run the tests")],
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Dev is waiting for your permission."),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Allow"), "{:?}", texts_on(&rt));

    let thread = team_thread("th1", "t1", "Fix the checkout", 100);
    let run = team_run("r1", protocol::team::TeamRunStatus::Running, "th1");
    let mut post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::System,
        None,
        "",
        "Task started: Fix the checkout",
        protocol::team::TeamPostStatus::Done,
    );
    post.run_id = Some("r1".into());
    let detail = team_detail(thread, vec![post], vec![run], Some("r1"));

    let before = rt.state.bots.sent.len();
    click_label(&mut rt, "Fix the checkout");
    assert!(
        matches!(
            rt.state.bots.sent.last(),
            Some(protocol::message::Request::BotTeamThreadOpen { thread_id, .. })
                if thread_id == "th1"
        ),
        "clicking the open row selects the thread again"
    );
    feed_thread(&mut rt.state, detail);
    assert!(
        rt.state.bots.sent[before..].iter().any(|request| matches!(
            request,
            protocol::message::Request::BotTeamRunOpen {
                run_id,
                attempt_id: Some(attempt_id),
                ..
            } if run_id == "r1" && attempt_id == "a1"
        )),
        "the reopened thread asks for the running attempt again: {:?}",
        &rt.state.bots.sent[before..]
    );

    feed_run_permissions(
        &mut rt.state,
        attempt,
        vec![team_permission("perm1", "c1", "Run the tests")],
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Dev is waiting for your permission."),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Allow"), "{:?}", texts_on(&rt));
}

#[test]
fn bots_team_chat_answering_a_run_permission_uses_the_attempt_bot_and_chat() {
    let (mut rt, attempt) = running_dev_attempt_scene();
    feed_run_permissions(
        &mut rt.state,
        attempt,
        vec![team_permission("perm1", "c1", "Run the tests")],
    );
    rt.invalidate();
    settle(&mut rt);
    click_label(&mut rt, "Allow");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotPermissionAnswer {
            bot_id,
            chat_id,
            request_id,
            option_id,
            ..
        }) => {
            assert_eq!(bot_id, "b2");
            assert_eq!(chat_id, "c1");
            assert_eq!(request_id, "perm1");
            assert_eq!(option_id.as_deref(), Some("allow-once"));
        }
        other => panic!("expected bot.permission.answer, got {other:?}"),
    }
}

#[test]
fn bots_team_chat_permission_events_update_the_task_card() {
    let (mut rt, attempt) = running_dev_attempt_scene();
    feed_run_permissions(&mut rt.state, attempt, Vec::new());
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "Running"), "{:?}", texts_on(&rt));

    bots::state::apply_event(
        &mut rt.state,
        protocol::message::Event::BotPermissionRequest {
            chat_id: "c1".into(),
            request: team_permission("perm1", "c1", "Run the tests"),
        },
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Dev is waiting for your permission."),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "Allow"), "{:?}", texts_on(&rt));
    assert!(bot_has(&rt, "Needs you"), "{:?}", texts_on(&rt));

    bots::state::apply_event(
        &mut rt.state,
        protocol::message::Event::BotPermissionClosed {
            chat_id: "c1".into(),
            request_id: "perm1".into(),
        },
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(!bot_has(&rt, "Dev is waiting for your permission."));
    assert!(!bot_has(&rt, "Allow"));
    assert!(bot_has(&rt, "Running"), "{:?}", texts_on(&rt));
}

#[test]
fn bots_team_chat_a_permission_event_for_another_chat_does_not_reach_the_task() {
    let (mut rt, attempt) = running_dev_attempt_scene();
    feed_run_permissions(&mut rt.state, attempt, Vec::new());
    bots::state::apply_event(
        &mut rt.state,
        protocol::message::Event::BotPermissionRequest {
            chat_id: "c9".into(),
            request: team_permission("perm9", "c9", "Run something else"),
        },
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(!bot_has(&rt, "Dev is waiting for your permission."));
    assert!(!bot_has(&rt, "Allow"));
    assert!(
        !rt.state
            .bots
            .teams
            .thread
            .run_permissions
            .contains_key("c9")
    );
    assert!(bot_has(&rt, "Running"), "{:?}", texts_on(&rt));
}

#[test]
fn team_mention_parser_matches_the_daemon_rules() {
    let members = vec![
        protocol::team::TeamMember {
            bot_id: "b1".into(),
            name: "Dev".into(),
            role: String::new(),
            instructions: String::new(),
        },
        protocol::team::TeamMember {
            bot_id: "b2".into(),
            name: "Dev Two".into(),
            role: String::new(),
            instructions: String::new(),
        },
    ];
    assert_eq!(
        bots::team_chat::mentions("@Dev Two please", &members).resolved,
        vec![1],
        "the longest member name wins"
    );
    assert_eq!(
        bots::team_chat::mentions("@dev hi", &members).resolved,
        vec![0],
        "names match case-insensitively"
    );
    let boundary = bots::team_chat::mentions("@Developer hi", &members);
    assert!(boundary.resolved.is_empty());
    assert_eq!(boundary.unresolved, vec!["Developer".to_owned()]);
    assert!(bots::team_chat::mentions("@all hi", &members).all);
    for text in ["`@Dev`", "```\n@Dev\n```", "> @Dev", "\"@Dev\""] {
        let found = bots::team_chat::mentions(text, &members);
        assert!(!found.attempted, "{text}");
        assert!(found.resolved.is_empty(), "{text}");
    }
}

#[test]
fn team_command_line_parses_checks_and_quotes() {
    use bots::team_chat_start::parse_command_line;
    use protocol::team::TeamCheck;
    assert_eq!(
        parse_command_line("cargo test").unwrap(),
        vec![TeamCheck {
            program: "cargo".into(),
            args: vec!["test".into()],
        }]
    );
    assert_eq!(
        parse_command_line("python3 -m unittest -v").unwrap(),
        vec![TeamCheck {
            program: "python3".into(),
            args: vec!["-m".into(), "unittest".into(), "-v".into()],
        }]
    );
    assert_eq!(
        parse_command_line("npm run \"test:unit\"").unwrap(),
        vec![TeamCheck {
            program: "npm".into(),
            args: vec!["run".into(), "test:unit".into()],
        }]
    );
    assert!(parse_command_line("").unwrap().is_empty());
    assert!(
        parse_command_line("a\nb\nc\nd\ne\nf").is_err(),
        "six lines are more than five checks"
    );
}

fn bot_agent_options(agent: &str) -> protocol::bot::BotAgentOptions {
    use protocol::bot::{BotAgentOptions, BotChoice, PermissionMode};
    BotAgentOptions {
        agent_id: agent.into(),
        models: vec![
            BotChoice {
                value: "fast".into(),
                name: "Fast Model".into(),
                description: None,
            },
            BotChoice {
                value: "accurate".into(),
                name: "Accurate Model".into(),
                description: None,
            },
        ],
        current_model: Some("fast".into()),
        efforts: vec![BotChoice {
            value: "high".into(),
            name: "High Effort".into(),
            description: None,
        }],
        current_effort: Some("high".into()),
        permission_modes: vec![PermissionMode::AcceptEdits, PermissionMode::FullAccess],
        default_permission_mode: PermissionMode::AcceptEdits,
        error: None,
        hint: None,
    }
}

#[test]
fn bots_opening_the_dialog_requests_agent_options() {
    let mut s = bots_scene();
    bots::state::open_create(&mut s, Some("opencode".into()));
    assert!(matches!(
        s.bots.sent.last(),
        Some(protocol::message::Request::BotAgentOptions { agent, refresh: false, .. })
            if agent.id == "opencode" && agent.command.is_empty()
    ));
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Loading models…"));
    let mut s = bots_scene();
    bots::state::open_edit(&mut s, &bot_info("b1", "Scout"));
    assert!(matches!(
        s.bots.sent.last(),
        Some(protocol::message::Request::BotAgentOptions { .. })
    ));
}

#[test]
fn bots_switching_agent_resets_model_effort_and_mode() {
    use protocol::bot::PermissionMode;
    let mut s = bots_scene();
    let mut devin = s.editor.acp.agents[0].clone();
    devin.id = "devin".into();
    devin.label = "Devin".into();
    devin.command = app_core::acp::preset_command("devin").unwrap().into();
    s.editor.acp.agents.push(devin);
    let mut bot = bot_info("b1", "Scout");
    bot.model = Some("old".into());
    bot.effort = Some("old".into());
    bots::state::open_edit(&mut s, &bot);
    s.bots.options.insert(
        "devin".into(),
        bots::state::AgentOptionsState::Ready(bot_agent_options("devin")),
    );
    bots::state::switch_agent(&mut s, "devin");
    let form = s.bots.form_mut().unwrap();
    assert_eq!(form.model, None);
    assert_eq!(form.effort, None);
    assert_eq!(form.permission_mode, PermissionMode::AcceptEdits);
    bots::state::update_bot(&mut s);
    assert!(matches!(
        s.bots.sent.last(),
        Some(protocol::message::Request::BotUpdate { model: Some(model), effort: Some(effort), .. })
            if model.is_empty() && effort.is_empty()
    ));
}

#[test]
fn bots_a_settings_reset_sends_an_empty_command() {
    let mut s = bots_scene();
    s.editor.acp.agents[0].command = "opencode acp --custom".into();
    bots::state::follow_agent_changes(
        &mut s,
        &[app_core::acp::AcpOverride {
            id: "opencode".into(),
            enabled: true,
            command: "opencode acp".into(),
            prompt: String::new(),
        }],
    );
    assert!(matches!(
        s.bots.sent.last(),
        Some(protocol::message::Request::BotUpdate { agent: Some(agent), .. })
            if agent.command.is_empty()
    ));
}

fn bots_dialog(options: protocol::bot::BotAgentOptions) -> Runtime<State> {
    let mut s = bots_scene();
    let id = options.agent_id.clone();
    s.editor.acp.agents[0].id = id.clone();
    bots::state::open_create(&mut s, Some(id.clone()));
    let state = if options.error.is_some() {
        bots::state::AgentOptionsState::Failed(options)
    } else {
        bots::state::AgentOptionsState::Ready(options)
    };
    s.bots.options.insert(id.clone(), state);
    // Tall enough that the whole form, down to Permissions, is on screen.
    let mut rt = Runtime::new(s, view, (1100.0, 1200.0), Env::new(true, 2.0));
    rt.frame(0.0);
    rt
}

#[test]
fn bots_dialog_lists_models_and_efforts() {
    let rt = bots_dialog(bot_agent_options("opencode"));
    for text in [
        "Model",
        "Effort",
        "Agent default (Fast Model)",
        "Agent default (High Effort)",
    ] {
        assert!(bot_has(&rt, text), "missing {text}");
    }
}

#[test]
fn bots_dialog_shows_only_offered_modes() {
    let rt = bots_dialog(bot_agent_options("devin"));
    assert!(bot_has(&rt, "Accept edits"));
    assert!(bot_has(&rt, "Full access"));
    assert!(!bot_has(&rt, "Ask"));
    assert!(!bot_has(&rt, "Read only"));
}

#[test]
fn bots_full_access_shows_the_danger_line() {
    let mut rt = bots_dialog(bot_agent_options("opencode"));
    click_label(&mut rt, "Full access");
    rt.frame(0.1);
    assert!(bot_has(
        &rt,
        "Dangerous: everything is allowed without asking you."
    ));
}

#[test]
fn bots_options_error_shows_hint_and_retry() {
    let mut options = bot_agent_options("gemini");
    options.error = Some("Missing API key".into());
    options.hint = Some("Sign in and retry.".into());
    let mut rt = bots_dialog(options);
    for text in [
        "Missing API key",
        "Sign in and retry.",
        "Retry",
        "Create bot",
    ] {
        assert!(bot_has(&rt, text), "missing {text}");
    }
    bots::state::request_agent_options(&mut rt.state, true);
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotAgentOptions { refresh: true, .. })
    ));
}

#[test]
fn bots_no_models_shows_the_extra_arguments_note() {
    let mut options = bot_agent_options("opencode");
    options.models.clear();
    options.efforts.clear();
    let rt = bots_dialog(options);
    assert!(bot_has(
        &rt,
        "This agent does not report its models; use Extra arguments."
    ));
    assert!(!bot_has(&rt, "Model"));
}

#[test]
fn bots_header_shows_model_effort_and_usage() {
    use protocol::bot::{BotCost, BotUsage};
    let mut s = bots_scene();
    let bot = &mut s.bots.list[0].bot;
    bot.model = Some("accurate".into());
    bot.effort = Some("high".into());
    let chat_id = bot.chat_id.clone();
    s.bots.options.insert(
        "opencode".into(),
        bots::state::AgentOptionsState::Ready(bot_agent_options("opencode")),
    );
    let usage = BotUsage {
        used: 15022,
        size: 200000,
        cost: Some(BotCost {
            amount: 0.0264,
            currency: "USD".into(),
        }),
    };
    bots::state::apply_event(
        &mut s,
        protocol::message::Event::BotChatUsage {
            chat_id: chat_id.clone(),
            usage: usage.clone(),
        },
    );
    assert_eq!(s.bots.usage.get(&chat_id), Some(&usage));
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    for text in [
        "Accurate Model",
        "High Effort",
        "15k / 200k context · $0.03",
    ] {
        assert!(bot_has(&rt, text), "missing {text}");
    }
}

#[test]
fn bots_header_without_cost_shows_context_only() {
    let mut s = bots_scene();
    s.bots.usage.insert(
        "chat-b1".into(),
        protocol::bot::BotUsage {
            used: 499,
            size: 100000,
            cost: None,
        },
    );
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "499 / 100k context"));
}

#[test]
fn bots_selected_bot_persists_and_restores() {
    let mut s = bots_scene();
    s.bots.selected = None;
    s.bots.restore_selection("b2");
    s.bots.list = vec![
        bot_entry("b1", "Scout", None, 0),
        bot_entry("b2", "Other", None, 0),
    ];
    s.bots.ensure_selection();
    assert_eq!(s.bots.selected.as_deref(), Some("b2"));
    s.bots.list.retain(|entry| entry.bot.id != "b2");
    s.bots.selected = None;
    s.bots.ensure_selection();
    assert_eq!(s.bots.selected.as_deref(), Some("b1"));
}

#[test]
fn bots_home_groups_items_with_needs_you_first() {
    let mut s = bots_scene();
    s.bots.tab = bots::state::BotTab::Home;
    s.bots.items = vec![
        bot_item(1, "Planned one", protocol::bot::ItemStatus::Planned),
        bot_item(2, "Needs you one", protocol::bot::ItemStatus::NeedsYou),
        bot_item(3, "Done one", protocol::bot::ItemStatus::Done),
    ];
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let texts: Vec<String> = els(&rt).into_iter().filter_map(|e| e.text).collect();
    let position = |wanted: &str| texts.iter().position(|text| text == wanted).unwrap();
    assert!(position("NEEDS YOU") < position("PLANNED"));
    assert!(position("PLANNED") < position("CLOSED"));
    assert!(bot_has(&rt, "Needs you one"));
}

#[test]
fn bots_home_item_updated_event_moves_a_row_without_losing_the_selection() {
    let mut s = bots_scene();
    s.bots.items = vec![
        bot_item(1, "Needs you one", protocol::bot::ItemStatus::NeedsYou),
        bot_item(2, "Planned one", protocol::bot::ItemStatus::Planned),
    ];
    s.bots.selected_item = Some(1);
    let mut done = bot_item(1, "Needs you one", protocol::bot::ItemStatus::Done);
    done.closed_at = Some(5);
    bots::state::apply_event(
        &mut s,
        protocol::message::Event::BotItemUpdated { item: done },
    );
    assert_eq!(s.bots.selected_item, Some(1));
    assert_eq!(s.bots.items[0].number, 2, "the planned item moves first");
    assert_eq!(s.bots.items[1].status, protocol::bot::ItemStatus::Done);
}

#[test]
fn bots_home_selecting_an_item_loads_its_comments_with_bot_item_get() {
    let mut s = bots_scene();
    bots::state::open_item(&mut s, 3);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotItemGet { number, bot_id, .. }) => {
            assert_eq!(*number, 3);
            assert_eq!(bot_id, "b1");
        }
        other => panic!("expected bot.item.get, got {other:?}"),
    }
}

#[test]
fn bots_home_new_item_and_comment_send_the_right_requests() {
    let mut s = bots_scene();
    s.bots.item_form = Some(bots::state::ItemForm {
        title: rune::edit::TextEdit::new("Check CI"),
        done_means: rune::edit::TextEdit::new("green"),
        ..bots::state::ItemForm::default()
    });
    bots::state::add_item(&mut s);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotItemAdd {
            title, done_means, ..
        }) => {
            assert_eq!(title, "Check CI");
            assert_eq!(done_means.as_deref(), Some("green"));
        }
        other => panic!("expected bot.item.add, got {other:?}"),
    }
    s.bots.item_comment = rune::edit::TextEdit::new("owner note");
    bots::state::comment_item(&mut s, 1);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotItemComment { number, text, .. }) => {
            assert_eq!(*number, 1);
            assert_eq!(text, "owner note");
        }
        other => panic!("expected bot.item.comment, got {other:?}"),
    }
}

#[test]
fn bots_home_close_and_cancel_send_bot_item_set() {
    let mut s = bots_scene();
    bots::state::set_item_status(&mut s, 1, protocol::bot::ItemStatus::Done);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotItemSet { status, .. }) => {
            assert_eq!(*status, Some(protocol::bot::ItemStatus::Done));
        }
        other => panic!("expected bot.item.set, got {other:?}"),
    }
    bots::state::set_item_status(&mut s, 1, protocol::bot::ItemStatus::Cancelled);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotItemSet { status, .. }) => {
            assert_eq!(*status, Some(protocol::bot::ItemStatus::Cancelled));
        }
        other => panic!("expected bot.item.set, got {other:?}"),
    }
}

#[test]
fn bots_home_empty_bot_shows_the_empty_state() {
    let mut s = bots_scene();
    s.bots.tab = bots::state::BotTab::Home;
    s.bots.items.clear();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "No items yet."));
}

#[test]
fn bots_chat_delta_appends_to_the_streaming_message() {
    let mut s = bots_scene();
    s.bots.chat = Some(chat_state("chat-b1"));
    for (text, _) in [("he", 1), ("llo", 2)] {
        bots::state::apply_event(
            &mut s,
            protocol::message::Event::BotChatDelta {
                chat_id: "chat-b1".into(),
                message_id: "m1".into(),
                text: text.into(),
            },
        );
    }
    assert_eq!(
        s.bots
            .chat
            .as_ref()
            .unwrap()
            .streaming
            .as_ref()
            .map(|(_, text)| text.as_str()),
        Some("hello")
    );
}

#[test]
fn bots_chat_large_tool_card_collapses_to_show_more() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::ToolCall,
        serde_json::json!({"title": "Read a big file", "content": "line\n".repeat(40)}),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Read a big file"));
    assert!(
        !bot_has(&rt, "Show more"),
        "a closed tool row shows no output"
    );
    rt.state.bots.toggle_expanded("m1");
    rt.invalidate();
    assert!(rt.state.bots.chat.as_ref().unwrap().expanded.contains("m1"));
    rt.frame(1.0 / 60.0);
    assert!(bot_has(&rt, "Show more"));
    rt.state.bots.toggle_full("m1");
    rt.invalidate();
    rt.frame(2.0 / 60.0);
    assert!(bot_has(&rt, "Show less"));
}

#[test]
fn bots_chat_merges_a_tool_call_with_its_updates() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::ToolCall,
        serde_json::json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call-1",
            "title": "Read README.md",
            "kind": "read",
            "status": "pending",
        }),
    ));
    chat.messages.push(bot_message(
        "m2",
        2,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::ToolResult,
        serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call-1",
            "status": "in_progress",
        }),
    ));
    chat.messages.push(bot_message(
        "m3",
        3,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::ToolResult,
        serde_json::json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call-1",
            "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "# Goko readme"}}],
        }),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let rows: Vec<_> = els(&rt)
        .into_iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("tool:"))
        })
        .collect();
    assert_eq!(rows.len(), 1, "one row per toolCallId");
    assert!(bot_has(&rt, "Read README.md"));
    assert!(!bot_has(&rt, "# Goko readme"), "the row starts closed");
    rt.state.bots.toggle_expanded("m1");
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(bot_has(&rt, "# Goko readme"));
    assert!(
        !els(&rt).iter().any(|element| element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("sessionUpdate"))),
        "the text replaces the JSON body"
    );
}

#[test]
fn bots_chat_collapses_consecutive_thoughts_into_one_row() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    for (id, seq, text) in [("t1", 1, "Let me "), ("t2", 2, "check the tests.")] {
        chat.messages.push(bot_message(
            id,
            seq,
            protocol::bot::MessageRole::Assistant,
            protocol::bot::MessageKind::Thought,
            serde_json::json!({ "text": text }),
        ));
    }
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let thinking = els(&rt)
        .into_iter()
        .filter(|element| element.text.as_deref() == Some("Thinking"))
        .count();
    assert_eq!(thinking, 1);
    rt.state.bots.toggle_expanded("t1");
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(bot_has(&rt, "Let me check the tests."));
}

#[test]
fn bots_chat_empty_shows_the_greeting_with_the_purpose() {
    let mut s = bots_scene();
    s.bots.list[0].bot.purpose = "Watches CI".into();
    s.bots.chat = Some(chat_state("chat-b1"));
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Chat with Scout"));
    assert!(bot_has(&rt, "Watches CI"));
    assert!(bot_has(&rt, "Enter to send · Shift+Enter for a new line"));
}

#[test]
fn bots_settings_tab_edits_beside_the_list_and_tracks_changes() {
    let mut s = bots_scene();
    bots::state::set_tab(&mut s, bots::state::BotTab::Settings);
    assert!(matches!(
        &s.bots.dialog,
        Some(bots::state::Dialog::Edit { bot_id, .. }) if bot_id == "b1"
    ));
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        els(&rt)
            .iter()
            .any(|element| element.key.as_deref() == Some("bots-list")),
        "the bot list stays visible"
    );
    assert!(bot_has(&rt, "Pause this bot"));
    assert!(bot_has(&rt, "Save"));
    assert!(!rt.state.bots.form_mut().unwrap().changed());
    assert!(!bot_has(&rt, "Unsaved changes"));
    rt.state.bots.form_mut().unwrap().name = rune::edit::TextEdit::new("Scout 2");
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bots.form_mut().unwrap().changed());
    assert!(bot_has(&rt, "Unsaved changes"));
    bots::state::set_tab(&mut rt.state, bots::state::BotTab::Home);
    assert!(
        rt.state.bots.dialog.is_none(),
        "leaving Settings drops the form"
    );
}

#[test]
fn bots_skill_settings_are_gated_on_0_7_0() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    bots::state::set_tab(&mut s, bots::state::BotTab::Settings);
    assert!(!s.bots.sent.iter().any(|request| matches!(
        request,
        protocol::message::Request::BotSkillProjectsList { .. }
    )));
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        !els(&rt)
            .iter()
            .any(|element| element.key.as_deref() == Some("bot-skill-section"))
    );

    let mut s = bots_scene();
    s.daemon.set_version("0.7.0");
    s.editor.projects = vec![
        project("p1", "Checkout", "/work/checkout"),
        project("p2", "Payments", "/work/payments"),
    ];
    bots::state::set_tab(&mut s, bots::state::BotTab::Settings);
    assert!(matches!(
        s.bots.sent.last(),
        Some(protocol::message::Request::BotSkillProjectsList { bot_id, .. }) if bot_id == "b1"
    ));
    s.bots.skills.pending = false;
    s.bots.skills.loaded = Some(skill_view(
        vec![skill_project(
            "p1",
            "Checkout",
            &[("work-order", "Work on the fixture.")],
        )],
        None,
    ));
    let mut rt = Runtime::new(s, view, (1100.0, 720.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(
        els(&rt)
            .iter()
            .any(|element| element.key.as_deref() == Some("bot-skill-section"))
    );
    assert!(bot_has(&rt, "Link a project"));
    assert!(bot_has(&rt, "Checkout"));
    assert!(bot_has(&rt, "Unlink"));

    click_label(&mut rt, "Link a project");
    bots::state::open_skill_picker(&mut rt.state);
    rt.invalidate();
    rt.frame(0.1);
    assert!(rt.state.bots.skills.picking);
    assert!(bot_has(&rt, "Choose a project"));
    rt.state.bots.skills.pending = false;
    bots::state::preview_skill_project(&mut rt.state, "p2");
    rt.invalidate();
    rt.frame(0.2);
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotSkillProjectsList {
            project_id: Some(project_id),
            ..
        }) if project_id == "p2"
    ));
    rt.state.bots.skills.pending = false;
    rt.state.bots.skills.loaded = Some(skill_view(
        vec![skill_project(
            "p1",
            "Checkout",
            &[("work-order", "Work on the fixture.")],
        )],
        Some(skill_project(
            "p2",
            "Payments",
            &[("ledger", "Reconcile the ledger.")],
        )),
    ));
    rt.invalidate();
    rt.frame(0.3);
    bots::state::set_skill_project(&mut rt.state, "p2", true);
    rt.frame(0.4);
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotSkillProjectsSet {
            project_id,
            linked: true,
            ..
        }) if project_id == "p2"
    ));
}

#[test]
fn bots_team_thread_project_controls_are_gated_on_0_8_0() {
    let thread = team_thread("th1", "t1", "Plan the work", 100);
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.7.0");
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(
        &rt,
        "This daemon uses each bot's linked skills. Update Goko for project threads."
    ));
    assert!(!texts_on(&rt).iter().any(|text| text.contains("Project:")));

    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![project("p1", "Checkout", "/work/checkout")];
    if let Some(detail) = rt.state.bots.teams.thread.detail.as_mut() {
        detail.thread.project_id = Some("p1".into());
    }
    if let Some(thread) = rt.state.bots.teams.thread.threads.first_mut() {
        thread.project_id = Some("p1".into());
    }
    rt.invalidate();
    settle(&mut rt);
    // The thread's project is one chip in the top bar; the bottom card is gone.
    assert!(bot_has(&rt, "Checkout"), "{:?}", texts_on(&rt));
    assert!(!bot_has(&rt, "Project: Checkout"));
    assert!(
        !els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some("team-thread-context"))
    );
    click_label(&mut rt, "Thread options");
    settle(&mut rt);
    click_label(&mut rt, "Project skills");
    rt.frame(0.1);
    assert_ne!(
        bots::team_thread_project::preview_request(&rt.state),
        uuid::Uuid::nil()
    );
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamThreadPreviewSkillProject { project_id, .. })
            if project_id == "p1"
    ));
}

#[test]
fn bots_team_thread_draft_follows_the_editor_and_a_path_in_the_message() {
    let thread = team_thread("th1", "t1", "Plan the work", 100);
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![
        project("p1", "Checkout", "/work/checkout"),
        project("p2", "Payments", "/work/payments"),
    ];
    rt.state.editor.project_id = Some("p1".into());
    // Terminal shows another project; the editor's wins.
    rt.state.terminal_project = Some("p2".into());
    bots::team_chat::new_thread(&mut rt.state);
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "Project: Checkout"), "{:?}", texts_on(&rt));
    rt.state.editor.project_id = Some("p2".into());
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "Project: Payments"), "{:?}", texts_on(&rt));

    // A path in the message picks its project when the owner never chose one.
    rt.state.bots.teams.thread.draft =
        rune::edit::TextEdit::new("Look at `/work/checkout/src/cart.rs:12` please");
    bots::team_chat::send(&mut rt.state);
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadPost { project_id, .. }) => {
            assert_eq!(project_id.as_deref(), Some("p1"));
        }
        other => panic!("expected bot.team_thread.post, got {other:?}"),
    }
}

#[test]
fn bots_team_thread_a_picked_draft_project_stays_put() {
    let thread = team_thread("th1", "t1", "Plan the work", 100);
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![
        project("p1", "Checkout", "/work/checkout"),
        project("p2", "Payments", "/work/payments"),
    ];
    rt.state.editor.project_id = Some("p1".into());
    bots::team_chat::new_thread_for(&mut rt.state, Some("p2"));
    rt.state.editor.project_id = Some("p1".into());
    rt.state.bots.teams.thread.draft =
        rune::edit::TextEdit::new("Look at /work/checkout/src/cart.rs");
    bots::team_chat::send(&mut rt.state);
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamThreadPost { project_id, .. }) => {
            assert_eq!(project_id.as_deref(), Some("p2"));
        }
        other => panic!("expected bot.team_thread.post, got {other:?}"),
    }
}

#[test]
fn bots_team_thread_drafts_stay_with_their_own_project() {
    let thread = team_thread("th1", "t1", "Plan the work", 100);
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![
        project("p1", "Checkout", "/work/checkout"),
        project("p2", "Payments", "/work/payments"),
    ];
    rt.state.editor.project_id = Some("p1".into());
    bots::team_chat::new_thread(&mut rt.state);
    assert!(matches!(
        rt.state.bots.teams.thread.choice,
        bots::team_thread_project::Choice::Project(ref id) if id == "p1"
    ));
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("Only for Checkout");
    bots::team_chat::new_thread_for(&mut rt.state, Some("p2"));
    assert_eq!(rt.state.bots.teams.thread.draft.text, "");
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("Only for Payments");
    bots::team_chat::new_thread_for(&mut rt.state, Some("p1"));
    assert_eq!(rt.state.bots.teams.thread.draft.text, "Only for Checkout");
}

#[test]
fn bots_team_code_setup_uses_the_thread_project_and_resets_trust() {
    let mut thread = team_thread("th1", "t1", "Plan the work", 100);
    thread.project_id = Some("p1".into());
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![project("p1", "Checkout", "/work/checkout")];
    rt.invalidate();
    settle(&mut rt);
    click_key(&mut rt, "team-target-chip");
    rt.frame(0.1);
    let sheet = rt
        .state
        .bots
        .teams
        .thread
        .start
        .as_ref()
        .expect("the target sheet is open");
    assert_eq!(sheet.project.as_deref(), Some("p1"));
    assert!(!sheet.trust);
    assert!(!bot_has(
        &rt,
        "Workers already ran in this project, so this thread stays in it."
    ));
    rt.state.bots.teams.thread.start.as_mut().unwrap().trust = true;
    bots::team_chat_start::pick_branch_for_test(&mut rt.state, "refs/heads/main");
    assert!(!rt.state.bots.teams.thread.start.as_ref().unwrap().trust);
}

#[test]
fn bots_skill_and_thread_project_context_fit_a_narrow_window() {
    let mut s = bots_scene();
    s.daemon.set_version("0.7.0");
    s.editor.projects = vec![project("p1", "Checkout", "/work/checkout")];
    bots::state::set_tab(&mut s, bots::state::BotTab::Settings);
    s.bots.skills.pending = false;
    s.bots.skills.loaded = Some(skill_view(
        vec![skill_project(
            "p1",
            "Checkout",
            &[("work-order", "Work on the fixture.")],
        )],
        None,
    ));
    let mut rt = Runtime::new(s, view, (760.0, 480.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert_element_fits(&rt, "bot-skill-section", 760.0);

    let mut thread = team_thread("th1", "t1", "Plan the work", 100);
    thread.project_id = Some("p1".into());
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene_at(alpha_team(), detail, (1024.0, 720.0));
    rt.state.daemon.set_version("0.8.0");
    rt.state.editor.projects = vec![project("p1", "Checkout", "/work/checkout")];
    rt.invalidate();
    settle(&mut rt);
    assert_element_fits(&rt, "team-target-bar", 1024.0);
    assert!(bot_has(&rt, "Checkout"));
}

#[test]
fn bots_team_thread_post_omits_project_fields_on_an_old_daemon() {
    let thread = team_thread("th1", "t1", "Plan the work", 100);
    let detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.daemon.set_version("0.7.0");
    rt.state.bots.teams.thread.draft = rune::edit::TextEdit::new("hello");
    bots::team_chat::send(&mut rt.state);
    let request = rt.state.bots.sent.last().expect("the post request");
    let value = serde_json::to_value(request).unwrap();
    assert_eq!(value["type"], "bot.team_thread.post", "{value}");
    assert!(value.get("project_id").is_none(), "{value}");
    assert!(value.get("project_skills_disabled").is_none(), "{value}");
}

#[test]
fn bots_new_bot_form_has_no_pause_switch() {
    let rt = bots_dialog(bot_agent_options("opencode"));
    assert!(bot_has(&rt, "New bot"));
    assert!(!bot_has(&rt, "Pause this bot"));
    assert!(
        els(&rt)
            .iter()
            .any(|element| element.key.as_deref() == Some("bots-list")),
        "the bot list stays beside the form"
    );
}

#[test]
fn bots_chat_allow_and_deny_send_the_option_ids() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.permissions.push(protocol::bot::BotPermission {
        request_id: "r1".into(),
        chat_id: "chat-b1".into(),
        tool_call: serde_json::json!({"title": "Edit src/main.rs"}),
        options: vec![
            protocol::bot::BotPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            },
            protocol::bot::BotPermissionOption {
                option_id: "deny".into(),
                name: "Deny".into(),
                kind: "reject_once".into(),
            },
        ],
    });
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "Allow"));
    assert!(bot_has(&rt, "Deny"));
    bots::state::answer_permission(&mut rt.state, "r1", Some("allow"));
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotPermissionAnswer { option_id, .. }) => {
            assert_eq!(option_id.as_deref(), Some("allow"));
        }
        other => panic!("expected bot.permission.answer, got {other:?}"),
    }
    bots::state::answer_permission(&mut rt.state, "r1", Some("deny"));
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotPermissionAnswer { option_id, .. }) => {
            assert_eq!(option_id.as_deref(), Some("deny"));
        }
        other => panic!("expected bot.permission.answer, got {other:?}"),
    }
}

#[test]
fn bots_chat_stop_sends_cancel() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.turn = Some(bot_turn(protocol::bot::TurnStatus::Running));
    s.bots.chat = Some(chat);
    bots::state::cancel_turn(&mut s);
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotChatCancel { chat_id, .. }) => {
            assert_eq!(chat_id, "chat-b1");
        }
        other => panic!("expected bot.chat.cancel, got {other:?}"),
    }
}

#[test]
fn bots_chat_interrupted_turn_shows_the_banner() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.turn = Some(bot_turn(protocol::bot::TurnStatus::Interrupted));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(
        &rt,
        "This turn was interrupted when the daemon restarted. The partial answer was lost."
    ));
}

#[test]
fn bots_chat_loading_earlier_prepends_without_duplicates() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m5",
        5,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        serde_json::json!({"text": "five"}),
    ));
    s.bots.chat = Some(chat);
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(Ok(serde_json::json!({
        "messages": [
            bot_message("m3", 3, protocol::bot::MessageRole::User, protocol::bot::MessageKind::Text, serde_json::json!({"text": "three"})),
            bot_message("m5", 5, protocol::bot::MessageRole::User, protocol::bot::MessageKind::Text, serde_json::json!({"text": "five"})),
        ],
        "has_more": false,
    })))
    .unwrap();
    let chat_id = s.bots.chat.as_ref().unwrap().chat_id.clone();
    s.bots
        .pending
        .push((bots::state::PendingKind::History(chat_id), rx));
    bots::state::poll(&mut s);
    let messages = &s.bots.chat.as_ref().unwrap().messages;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].id, "m3");
    assert_eq!(messages[1].id, "m5");
}

#[test]
fn bots_chat_composer_keeps_a_draft_across_bot_switches() {
    let mut s = bots_scene();
    s.bots.list.push(bot_entry("b2", "Other", None, 0));
    s.bots.draft("b1").text = "hello".into();
    bots::state::select_bot(&mut s, "b2");
    bots::state::select_bot(&mut s, "b1");
    assert_eq!(s.bots.draft_ref("b1").text, "hello");
}

#[test]
fn bots_chat_enter_sends_and_shift_enter_inserts_a_newline() {
    let mut s = bots_scene();
    s.bots.chat = Some(chat_state("chat-b1"));
    s.bots.draft("b1").text = "hello".into();
    let enter = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    assert!(bots::state::composer_key(&mut s, "b1", &enter));
    assert_eq!(s.bots.draft_ref("b1").text, "");
    match s.bots.sent.last() {
        Some(protocol::message::Request::BotChatSend { text, .. }) => {
            assert_eq!(text, "hello");
        }
        other => panic!("expected bot.chat.send, got {other:?}"),
    }
    {
        let draft = s.bots.draft("b1");
        draft.text = "line".into();
        draft.anchor = 4;
        draft.focus = 4;
    }
    let shift_enter = KeyEvent {
        key: Key::Enter,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    };
    assert!(bots::state::composer_key(&mut s, "b1", &shift_enter));
    assert_eq!(s.bots.draft_ref("b1").text, "line\n");
    assert_eq!(
        s.bots
            .sent
            .iter()
            .filter(|request| matches!(request, protocol::message::Request::BotChatSend { .. }))
            .count(),
        1
    );
}

fn bot_request_body(text: &str, kind: &str, purpose: &str) -> serde_json::Value {
    serde_json::json!({
        "text": text,
        "bot_request": {
            "id": "r1",
            "kind": kind,
            "from": "PM",
            "to": "Coder 1",
            "purpose": purpose,
            "depth": 1,
        },
    })
}

#[test]
fn bots_avatar_matches_the_roster_in_the_header_and_chat() {
    use protocol::bot::{MessageKind, MessageRole};

    let mut s = bots_scene();
    s.bots.list.push(bot_entry("b2", "PM", None, 0));
    let mut chat = chat_state("chat-b1");
    chat.messages = vec![
        bot_message(
            "incoming",
            1,
            MessageRole::User,
            MessageKind::Text,
            bot_request_body("Check it", "request", "handoff"),
        ),
        bot_message(
            "reply",
            2,
            MessageRole::Assistant,
            MessageKind::Text,
            serde_json::json!({ "text": "Checked." }),
        ),
    ];
    chat.streaming = Some(("stream".into(), "One more thing".into()));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 900.0), Env::new(true, 2.0));
    rt.frame(0.0);

    let elements = els(&rt);
    let avatar_in = |key: &str, initial: &str| {
        let (index, avatar) = elements
            .iter()
            .enumerate()
            .filter(|(_, el)| el.key.as_deref() == Some("bot-avatar"))
            .find(|(_, el)| {
                std::iter::successors(el.parent, |&parent| elements[parent].parent)
                    .any(|parent| elements[parent].key.as_deref() == Some(key))
            })
            .unwrap_or_else(|| panic!("missing avatar in {key}"));
        assert!(
            elements
                .iter()
                .any(|el| { el.parent == Some(index) && el.text.as_deref() == Some(initial) })
        );
        avatar.fill
    };
    let scout = avatar_in("bot:b1", "S");
    let pm = avatar_in("bot:b2", "P");
    assert_ne!(
        scout, pm,
        "these two bots share a provider, not an identity"
    );
    assert_eq!(scout, avatar_in("bots-header", "S"));
    assert_eq!(scout, avatar_in("message:reply", "S"));
    assert_eq!(scout, avatar_in("message:stream", "S"));
    assert_eq!(pm, avatar_in("message:incoming", "P"));
}

#[test]
fn bots_chat_shows_a_request_line_and_the_sending_bot() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        bot_request_body("Fix it", "request", "handoff"),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "PM asked Coder 1 (handoff)"));
    assert!(bot_has(&rt, "PM (bot)"));
    assert!(bot_has(&rt, "Fix it"));
    assert!(!bot_has(&rt, "You"));
}

#[test]
fn bots_chat_shows_status_answer_and_error_lines() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        bot_request_body("CI is green", "status", "status"),
    ));
    chat.messages.push(bot_message(
        "m2",
        2,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        bot_request_body("Done", "answer", "question"),
    ));
    chat.messages.push(bot_message(
        "m3",
        3,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        bot_request_body("Handed over", "answer", "handoff"),
    ));
    chat.messages.push(bot_message(
        "m4",
        4,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        bot_request_body("It failed", "error", "question"),
    ));
    chat.messages.push(bot_message(
        "m5",
        5,
        protocol::bot::MessageRole::System,
        protocol::bot::MessageKind::Text,
        bot_request_body("Are you there?", "sent", "question"),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    for line in [
        "PM told Coder 1 (status)",
        "Coder 1 answered PM (question)",
        "Coder 1 reported back to PM (handoff)",
        "Coder 1 could not answer PM (question)",
        "PM asked Coder 1 (question)",
    ] {
        assert!(bot_has(&rt, line), "missing {line}");
    }
    assert!(bot_has(&rt, "PM (bot)"));
    assert!(bot_has(&rt, "Coder 1 (bot)"));
    let danger = rt.state.ink.danger;
    let error_line = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some("Coder 1 could not answer PM (question)"))
        .expect("the error line");
    assert_eq!(error_line.text_color, Some(danger));
}

#[test]
fn a_file_uri_can_target_a_registered_worktree_from_bot_chat() {
    let (web, feature) = chat_link_dirs("worktree-link");
    let uri = format!("file://{feature}/src/main.rs");
    let uri = uri.as_str();
    let mut s = bots_scene();
    s.editor.projects = vec![project("p1", "web", &web)];
    s.editor.sidebar_worktrees.insert(
        "p1".into(),
        crate::editor::state::SidebarWorktrees {
            list: Some(WorktreeList {
                repo: true,
                worktrees: vec![wt("feature", &feature, false)],
            }),
            ..Default::default()
        },
    );
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        serde_json::json!({"text": uri}),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let link = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some(uri))
        .expect("the worktree link is visible");
    let (x, y) = (link.rect[0] + 40.0, link.rect[1] + link.rect[3] / 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(rt.state.view, View::Preview);
    let tab = rt.state.preview.active_tab().expect("worktree file tab");
    let located = tab.located.as_ref().expect("a file inside a project");
    assert_eq!(located.checkout, PathBuf::from(&feature));
    assert_eq!(located.relative, "src/main.rs");
    assert!(rt.state.notice.is_none());
    let _ = std::fs::remove_dir_all(std::path::Path::new(&web).parent().unwrap());
}

#[test]
fn a_file_uri_in_the_owners_bot_chat_opens_the_registered_project() {
    let (web, _) = chat_link_dirs("owner-link");
    let uri = format!("file://{web}/src/main.rs");
    let uri = uri.as_str();
    let mut s = bots_scene();
    s.editor.projects = vec![project("p1", "web", &web)];
    let session = seed_session(&mut s, "shell", &web);
    s.focus_session_tab(&session);
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        serde_json::json!({"text": uri}),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let link = els(&rt)
        .into_iter()
        .find(|element| element.text.as_deref() == Some(uri))
        .expect("the owner's file URI is visible");
    let (x, y) = (link.rect[0] + 40.0, link.rect[1] + link.rect[3] / 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        rt.state.view,
        View::Preview,
        "clicking the link opens a read-only file tab"
    );
    assert_eq!(
        rt.state
            .preview
            .active_tab()
            .unwrap()
            .located
            .as_ref()
            .map(|l| l.relative.as_str()),
        Some("src/main.rs")
    );
    assert_eq!(rt.state.open_tabs.len(), 1);
    let terminal = rt.state.open_tabs[0].id.clone();
    click_key(&mut rt, &format!("tab:{terminal}"));
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(
        rt.state.focused_session_key().as_deref(),
        Some(session.as_str())
    );
    let _ = std::fs::remove_dir_all(std::path::Path::new(&web).parent().unwrap());
}

#[test]
fn a_bot_markdown_file_link_opens_a_preview_but_a_remote_host_does_not() {
    let (web, _) = chat_link_dirs("bot-link");
    let mut s = bots_scene();
    s.editor.projects = vec![project("p1", "web", &web)];
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::Text,
        serde_json::json!({
            "text": &format!("[source](file://{web}/docs/plan.md) [remote](file://host/private.txt)")
        }),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let click = |rt: &mut Runtime<State>, label: &str| {
        let link = els(rt)
            .into_iter()
            .find(|e| e.role == "link" && e.text.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("missing {label} link"));
        let (x, y) = (
            link.rect[0] + link.rect[2] / 2.0,
            link.rect[1] + link.rect[3] / 2.0,
        );
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    };
    click(&mut rt, "remote");
    assert_eq!(rt.state.view, View::Bots);
    assert_eq!(
        rt.state.notice.as_deref(),
        Some("This file link is not a local path.")
    );
    assert!(rt.state.preview.tabs.is_empty());
    click(&mut rt, "source");
    assert_eq!(rt.state.view, View::Preview);
    assert_eq!(
        rt.state
            .preview
            .active_tab()
            .unwrap()
            .located
            .as_ref()
            .map(|l| l.relative.as_str()),
        Some("docs/plan.md")
    );
    let _ = std::fs::remove_dir_all(std::path::Path::new(&web).parent().unwrap());
}

#[test]
fn bots_chat_an_owner_message_still_shows_you() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::User,
        protocol::bot::MessageKind::Text,
        serde_json::json!({"text": "Hello there"}),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(bot_has(&rt, "You"));
    assert!(bot_has(&rt, "Hello there"));
}

fn worker_entry(
    id: &str,
    label: &str,
    status: protocol::team::TeamWorkerStatus,
    ad_hoc: bool,
) -> protocol::team::TeamWorker {
    protocol::team::TeamWorker {
        id: id.into(),
        thread_id: "th1".into(),
        label: label.into(),
        task_id: "T1".into(),
        bot_id: if ad_hoc { "hidden".into() } else { "b2".into() },
        ad_hoc,
        agent_id: "devin".into(),
        agent_label: "Devin".into(),
        chat_id: Some(format!("chat-{id}")),
        branch: format!("goko/{id}"),
        path: format!("/tmp/{id}"),
        base_sha: "abc1234".into(),
        status,
        cleared: false,
        accepted_sha: None,
        created_at: 1,
        updated_at: 2,
        context: None,
    }
}

fn worker_dispatch(id: &str, worker: &str, head: &str) -> protocol::team::TeamDispatch {
    protocol::team::TeamDispatch {
        id: id.into(),
        thread_id: "th1".into(),
        worker_id: worker.into(),
        task_id: "T1".into(),
        attempt: 1,
        status: protocol::team::TeamDispatchStatus::Succeeded,
        outcome: Some("succeeded".into()),
        summary: Some("Ready.".into()),
        facts: Some(
            serde_json::json!({"branch": "goko/worker", "head": head, "clean": true, "changed": 1})
                .to_string(),
        ),
        created_at: 1,
        updated_at: 2,
    }
}

fn worker_scene(
    worker: protocol::team::TeamWorker,
    dispatch: Option<protocol::team::TeamDispatch>,
    checks: bool,
) -> Runtime<State> {
    let mut detail = team_detail(
        team_thread("th1", "t1", "Ship", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    if checks {
        detail.target = Some(protocol::team::TeamTarget {
            project_id: "p1".into(),
            base_ref: "refs/heads/main".into(),
            checks: vec![protocol::team::TeamCheck {
                program: "python3".into(),
                args: vec!["-c".into(), "print(1)".into()],
            }],
        });
    }
    detail.workers.push(worker);
    if let Some(dispatch) = dispatch {
        detail.dispatches.push(dispatch);
    }
    team_chat_scene(alpha_team(), detail)
}

#[test]
fn bots_team_chat_worker_actions_send_review_checks_accept_and_stop() {
    use protocol::team::{TeamWorkerAction, TeamWorkerStatus};
    let done = worker_entry("w1", "W1", TeamWorkerStatus::Done, false);
    let head = "0123456789abcdef0123456789abcdef01234567";
    let mut rt = worker_scene(done, Some(worker_dispatch("d1", "w1", head)), true);
    click_label(&mut rt, "Review diff");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerOpen { worker_id, diff, .. })
            if worker_id == "w1" && *diff
    ));
    bots::state::feed_chat(
        &mut rt.state,
        bots::team_chat::Pending::WorkerDiff {
            worker_id: "w1".into(),
        },
        serde_json::json!({
            "worker": worker_entry("w1", "W1", TeamWorkerStatus::Done, false),
            "dispatches": [worker_dispatch("d1", "w1", head)],
            "diff": "diff --git a/x b/x\n+hello",
            "checks": [],
        }),
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        texts_on(&rt)
            .iter()
            .any(|text| text.contains("diff --git a/x b/x")),
        "{:?}",
        texts_on(&rt)
    );
    assert!(bot_has(&rt, "W1 · 0123456 to HEAD"), "{:?}", texts_on(&rt));
    click_label(&mut rt, "Back to thread");
    rt.invalidate();
    settle(&mut rt);

    click_label(&mut rt, "Run checks");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerAct {
            action: TeamWorkerAction::Verify,
            ..
        })
    ));
    bots::state::feed_chat(
        &mut rt.state,
        bots::team_chat::Pending::WorkerAct {
            worker_id: "w1".into(),
        },
        serde_json::json!(worker_entry("w1", "W1", TeamWorkerStatus::Done, false)),
    );
    rt.invalidate();
    settle(&mut rt);
    click_label(&mut rt, "Accept");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerAct {
            action: TeamWorkerAction::Accept { sha },
            ..
        }) if sha == head
    ));

    let running = worker_entry("w2", "W2", TeamWorkerStatus::Running, true);
    let mut rt = worker_scene(running, None, true);
    click_label(&mut rt, "Stop");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerAct {
            action: TeamWorkerAction::Stop,
            ..
        })
    ));
    let interrupted = worker_entry("w3", "W3", TeamWorkerStatus::Interrupted, false);
    let mut rt = worker_scene(interrupted, None, false);
    click_label(&mut rt, "Abandon");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerAct {
            action: TeamWorkerAction::Abandon,
            ..
        })
    ));
}

#[test]
fn bots_team_chat_gate_options_resolve_and_the_tray_clears_failed() {
    use protocol::team::{TeamGate, TeamWorkerStatus};
    let mut detail = team_detail(
        team_thread("th1", "t1", "Ship", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    detail.gates.push(TeamGate {
        id: "g1".into(),
        thread_id: "th1".into(),
        task_id: "T1".into(),
        question: "Which currency?".into(),
        options: vec!["USD".into(), "EUR".into()],
        resolution: None,
        created_at: 1,
        resolved_at: None,
    });
    detail
        .workers
        .push(worker_entry("w1", "W1", TeamWorkerStatus::Failed, false));
    let mut rt = team_chat_scene(alpha_team(), detail);
    click_label(&mut rt, "EUR");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamGateResolve {
            gate_id,
            resolution,
            thread_id: Some(_),
            ..
        }) if gate_id == "g1" && resolution == "EUR"
    ));
    assert!(bot_has(&rt, "Clear failed"), "{:?}", texts_on(&rt));
    click_label(&mut rt, "Clear failed");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotTeamWorkerAct {
            action: protocol::team::TeamWorkerAction::Clear,
            ..
        })
    ));
}

#[test]
fn bots_team_chat_pinned_permission_allows_for_this_worker() {
    use protocol::team::TeamWorkerStatus;
    let mut detail = team_detail(
        team_thread("th1", "t1", "Ship", 100),
        Vec::new(),
        Vec::new(),
        None,
    );
    detail
        .workers
        .push(worker_entry("w1", "W1", TeamWorkerStatus::Running, false));
    let mut rt = team_chat_scene(alpha_team(), detail);
    rt.state.bots.teams.thread.worker_permissions.insert(
        "chat-w1".into(),
        vec![team_permission("p1", "chat-w1", "Edit src/main.rs")],
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "Edit src/main.rs"), "{:?}", texts_on(&rt));
    assert!(bot_has(&rt, "1 waiting on you"), "{:?}", texts_on(&rt));
    click_label(&mut rt, "Allow for this worker");
    assert!(matches!(
        rt.state.bots.sent.last(),
        Some(protocol::message::Request::BotPermissionAnswer {
            for_worker: true,
            ..
        })
    ));
}

#[test]
fn bots_team_chat_has_no_start_task_or_code_task_card() {
    let thread = team_thread("th1", "t1", "Ship", 100);
    let mut detail = team_detail(thread, Vec::new(), Vec::new(), None);
    let post = team_post(
        "p1",
        "th1",
        1,
        protocol::team::TeamPostKind::Member,
        Some("b1"),
        "Scout",
        "Do it.\n\n```goko-task\n{\"brief\": \"Fix checkout\"}\n```",
        protocol::team::TeamPostStatus::Done,
    );
    detail.posts.push(post);
    let rt = team_chat_scene(alpha_team(), detail);
    let lines = texts_on(&rt);
    assert!(!lines.iter().any(|line| line == "Start task"), "{lines:?}");
    assert!(!lines.iter().any(|line| line == "Code task"), "{lines:?}");
    assert!(
        !lines.iter().any(|line| line == "Review and start"),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("Fix checkout")),
        "the block is inert text, not a card: {lines:?}"
    );
}

/// A terminal showing `line` for a session in `cwd`, laid out and ready to click.
fn terminal_with_row(cwd: &str, line: &str) -> (Runtime<State>, String) {
    let mut s = State::new(test_handle());
    let key = seed_session(&mut s, "claude", cwd);
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: format!("{line}\r\n").into_bytes(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    (rt, key)
}

/// Click the `col`th cell of the row that starts with `prefix`.
fn click_row_cell(rt: &mut Runtime<State>, prefix: &str, col: f32) {
    let row = terminal_rows(rt, prefix)
        .first()
        .map(|(_, rect)| *rect)
        .expect("the row is laid out");
    let (cell_w, _) = term::cell_metrics();
    let (x, y) = (row[0] + cell_w * col, row[1] + row[3] / 2.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rune-preview-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
}

fn tab_pending_token(rt: &Runtime<State>, path: &std::path::Path) -> u64 {
    match rt
        .state
        .preview
        .tabs
        .iter()
        .find(|tab| tab.absolute == path)
        .map(|tab| &tab.content)
    {
        Some(crate::file_preview::Content::Loading(token)) => *token,
        _ => panic!("the preview of {} is loading", path.display()),
    }
}

fn preview_reply(path: &std::path::Path, token: u64, text: &str) -> backend::Reply {
    backend::Reply {
        req: backend::Req::PreviewPath {
            path: path.to_string_lossy().into_owned(),
            token,
            checkout: None,
        },
        generation: 0,
        checkout_key: None,
        result: Ok(backend::ReplyData::Preview(backend::PreviewRead {
            file: GitViewFile {
                path: "notes.txt".into(),
                kind: "text",
                text: Some(text.into()),
                truncated: false,
                size: text.len() as u64,
            },
            base: None,
        })),
    }
}

#[test]
fn clicking_a_terminal_path_opens_a_preview_tab_for_a_file_outside_any_project() {
    let dir = scratch_dir("path");
    let file = dir.join("notes.txt");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();
    let (mut rt, key) = terminal_with_row("/work/repo", &format!("wrote {}", file.display()));
    click_row_cell(&mut rt, "wrote ", 10.0);
    assert_eq!(
        rt.state.view,
        View::Preview,
        "the click leaves the terminal"
    );
    assert_eq!(rt.state.preview.tabs.len(), 1);
    assert_eq!(rt.state.preview.active.as_deref(), Some(file.as_path()));
    let token = tab_pending_token(&rt, &file);
    rt.update(|s, _| s.apply_reply(preview_reply(&file, token, "alpha\nbeta\n")));
    rt.frame(1.0 / 60.0);
    let lines: Vec<_> = els(&rt)
        .into_iter()
        .filter_map(|e| e.text)
        .filter(|t| t == "alpha" || t == "beta")
        .collect();
    assert_eq!(lines, ["alpha", "beta"], "the text is shown line by line");

    // The tab sits in the strip; the terminal tab brings its session back.
    let preview_key = format!("preview:{}", file.display());
    assert!(
        els(&rt)
            .iter()
            .any(|e| e.key.as_deref() == Some(&preview_key))
    );
    let tab_id = rt.state.open_tabs[0].id.clone();
    click_key(&mut rt, &format!("tab:{tab_id}"));
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(
        rt.state.focused_session_key().as_deref(),
        Some(key.as_str())
    );
    assert_eq!(rt.state.preview.tabs.len(), 1, "the tab stays for later");
    click_key(&mut rt, &preview_key);
    assert_eq!(rt.state.view, View::Preview);

    // Closing the only preview returns to the terminal.
    click_key(&mut rt, &format!("close-preview:{}", file.display()));
    assert!(rt.state.preview.tabs.is_empty());
    assert_eq!(rt.state.view, View::Terminal);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clicking_a_file_uri_decodes_it_and_a_missing_file_only_warns() {
    let dir = scratch_dir("uri");
    let file = dir.join("plan a.md");
    std::fs::write(&file, "# plan\n").unwrap();
    let uri = format!("file://{}", file.to_string_lossy().replace(' ', "%20"));
    let (mut rt, _) = terminal_with_row("/work/repo", &format!("see {uri} now"));
    click_row_cell(&mut rt, "see ", 8.0);
    assert_eq!(rt.state.view, View::Preview);
    assert_eq!(rt.state.preview.active.as_deref(), Some(file.as_path()));

    let gone = dir.join("gone.md");
    let (mut rt, _) =
        terminal_with_row("/work/repo", &format!("see file://{} now", gone.display()));
    click_row_cell(&mut rt, "see ", 8.0);
    assert_eq!(rt.state.view, View::Terminal, "nothing opened");
    assert!(rt.state.preview.tabs.is_empty());
    assert!(
        rt.state
            .notice
            .as_deref()
            .is_some_and(|n| n.ends_with("gone.md: no such file")),
        "{:?}",
        rt.state.notice
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn opening_a_preview_never_asks_about_or_drops_an_editor_draft() {
    let dir = scratch_dir("draft");
    let file = dir.join("notes.txt");
    std::fs::write(&file, "x\n").unwrap();
    let (mut rt, _) = terminal_with_row("/work/repo", &format!("wrote {}", file.display()));
    rt.update(|s, _| {
        s.editor.doc = Some(dirty_doc());
        s.editor.tabs.order.push("src/a.rs".into());
    });
    click_row_cell(&mut rt, "wrote ", 10.0);
    assert_eq!(rt.state.view, View::Preview);
    assert!(rt.state.editor.guard.is_none(), "no Save/Discard/Cancel");
    assert!(rt.state.editor.doc.as_ref().is_some_and(|d| d.dirty()));
    // Back to the terminal is as quiet; the Editor still asks when it is left.
    let tab_id = rt.state.open_tabs[0].id.clone();
    click_key(&mut rt, &format!("tab:{tab_id}"));
    assert_eq!(rt.state.view, View::Terminal);
    assert!(rt.state.editor.guard.is_none());
    assert!(rt.state.editor.doc.as_ref().is_some_and(|d| d.dirty()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_path_with_a_line_in_the_session_checkout_still_opens_the_editor_at_that_line() {
    let dir = scratch_dir("line");
    std::fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
    let root = dir.to_string_lossy().into_owned();
    let mut s = sidebar_scene();
    s.editor.projects = vec![project("p1", "web", &root)];
    s.editor.sidebar_worktrees.insert(
        "p1".into(),
        crate::editor::state::SidebarWorktrees {
            list: Some(WorktreeList {
                repo: true,
                worktrees: vec![wt("web", &root, true)],
            }),
            loading: false,
            error: None,
        },
    );
    let key = seed_session_in(&mut s, &root, Some("p1"));
    s.focus_session_tab(&key);
    let session = s.session_id(&key).unwrap();
    let (tx, rx) = mpsc::channel();
    let (_ready_tx, ready_rx) = mpsc::channel();
    let mut terminal = term::Terminal::new(session, rx, ready_rx);
    tx.send(daemon::Output {
        seq: 0,
        data: b"at main.rs:3 and ./main.rs\r\n".to_vec(),
    })
    .unwrap();
    terminal.feed();
    attach(&mut s, &key, terminal);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    // With a line: the Editor (its open request goes to the worker).
    click_row_cell(&mut rt, "at main.rs", 4.0);
    assert!(
        rt.state.preview.tabs.is_empty(),
        "a line jumps in the Editor"
    );
    assert_eq!(rt.state.view, View::Editor);
    // Without one: the same file is only previewed.
    rt.update(|s, tx| {
        crate::editor::navigation::navigate(s, PendingNav::SetView(View::Terminal), tx);
        s.last_link_open = None;
    });
    rt.frame(1.0 / 60.0);
    click_row_cell(&mut rt, "at main.rs", 20.0);
    assert_eq!(rt.state.view, View::Preview);
    assert_eq!(
        rt.state.preview.active.as_deref(),
        Some(dir.join("main.rs").as_path())
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn file_tabs_sit_on_their_own_row_and_follow_the_shown_project() {
    let dir = scratch_dir("rows");
    let (one, two) = (dir.join("one"), dir.join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    let (a, b) = (one.join("a.txt"), two.join("b.txt"));
    std::fs::write(&a, "a\n").unwrap();
    std::fs::write(&b, "b\n").unwrap();
    let mut s = State::new(test_handle());
    s.editor.projects = vec![
        project("p1", "one", &one.to_string_lossy()),
        project("p2", "two", &two.to_string_lossy()),
    ];
    let mut tx = rune::Tx::default();
    s.terminal_project = Some("p1".into());
    crate::file_preview::show(&mut s, a.clone(), &mut tx);
    s.terminal_project = Some("p2".into());
    crate::file_preview::show(&mut s, b.clone(), &mut tx);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.poll = Some(poll);
    rt.frame(1.0 / 60.0);
    let rect = |rt: &Runtime<State>, key: &str| {
        els(rt)
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| e.rect)
    };
    let (key_a, key_b) = (
        format!("preview:{}", a.display()),
        format!("preview:{}", b.display()),
    );
    // p2 is shown: its file sits in the row under the terminal tabs, alone.
    let bar = rect(&rt, "tabbar").expect("the terminal tab row");
    let files = rect(&rt, "file-tabs").expect("the file tab row");
    assert!(files[1] >= bar[1] + bar[3] - 1.0, "{files:?} under {bar:?}");
    assert!(rect(&rt, &key_b).is_some());
    assert!(rect(&rt, &key_a).is_none(), "p1's file is not shown in p2");
    assert_eq!(rt.state.view, View::Preview);

    // Back in p1: its own file and shown tab come back.
    rt.update(|s, _| s.terminal_project = Some("p1".into()));
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    assert!(rect(&rt, &key_a).is_some());
    assert!(rect(&rt, &key_b).is_none());
    assert_eq!(rt.state.preview.active.as_deref(), Some(a.as_path()));

    // Close all empties p1's row and leaves p2's file alone.
    click_key(&mut rt, "close-all-previews");
    rt.frame(1.0);
    assert!(rect(&rt, "file-tabs").is_none());
    assert_eq!(rt.state.view, View::Terminal);
    assert_eq!(rt.state.preview.tabs.len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_preview_menu_offers_the_editor_only_for_a_file_inside_a_project() {
    let dir = scratch_dir("menu");
    let inside = dir.join("inside.txt");
    std::fs::write(&inside, "in\n").unwrap();
    let elsewhere_dir = scratch_dir("menu-elsewhere");
    let elsewhere = elsewhere_dir.join("out.txt");
    std::fs::write(&elsewhere, "out\n").unwrap();
    let root = dir.to_string_lossy().into_owned();
    let mut s = State::new(test_handle());
    s.editor.projects = vec![project("p1", "web", &root)];
    let mut tx = rune::Tx::default();
    crate::file_preview::show(&mut s, inside.clone(), &mut tx);
    crate::file_preview::show(&mut s, elsewhere.clone(), &mut tx);
    let located = |path: &std::path::Path| {
        s.preview
            .tabs
            .iter()
            .find(|tab| tab.absolute == path)
            .map(|tab| tab.located.as_ref().map(|l| l.relative.clone()))
    };
    assert_eq!(located(&inside), Some(Some("inside.txt".to_string())));
    assert_eq!(located(&elsewhere), Some(None));

    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    let menu_labels = |rt: &mut Runtime<State>, path: &std::path::Path| {
        let path = path.to_path_buf();
        rt.update(move |s, _| {
            s.preview.menu = Some(crate::file_preview::MenuTarget {
                absolute: path,
                at: None,
            })
        });
        rt.frame(1.0 / 60.0);
        let labels: Vec<_> = els(rt)
            .into_iter()
            .filter(|e| e.role == "menuitem")
            .filter_map(|e| e.label)
            .collect();
        rt.update(|s, _| s.preview.menu = None);
        labels
    };
    let inside_menu = menu_labels(&mut rt, &inside);
    assert!(
        inside_menu.contains(&"Open in Editor".to_string()),
        "{inside_menu:?}"
    );
    assert!(inside_menu.contains(&"Copy Relative Path".to_string()));
    let elsewhere_menu = menu_labels(&mut rt, &elsewhere);
    assert!(
        !elsewhere_menu.contains(&"Open in Editor".to_string()),
        "{elsewhere_menu:?}"
    );
    assert!(!elsewhere_menu.contains(&"Copy Relative Path".to_string()));
    assert!(
        elsewhere_menu.contains(&"Copy Path".to_string()),
        "{elsewhere_menu:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(elsewhere_dir);
}

#[test]
fn the_edit_button_opens_a_project_file_from_its_preview_in_the_editor() {
    let dir = scratch_dir("edit");
    let inside = dir.join("inside.txt");
    std::fs::write(&inside, "in\n").unwrap();
    let root = dir.to_string_lossy().into_owned();
    let mut s = State::new(test_handle());
    s.editor.projects = vec![project("p1", "web", &root)];
    let mut tx = rune::Tx::default();
    crate::file_preview::show(&mut s, inside.clone(), &mut tx);
    let mut rt = Runtime::new(s, view, (1200.0, 800.0), Env::new(true, 2.0));
    rt.frame(1.0 / 60.0);
    let has_edit = |rt: &Runtime<State>| {
        els(rt)
            .into_iter()
            .any(|e| e.key.as_deref() == Some("file-preview-edit"))
    };
    assert!(!has_edit(&rt), "no Edit until the text is shown");
    let token = tab_pending_token(&rt, &inside);
    rt.update(|s, _| s.apply_reply(preview_reply(&inside, token, "in\n")));
    rt.frame(1.0 / 60.0);
    assert!(has_edit(&rt));
    click_key(&mut rt, "file-preview-edit");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.view, View::Editor);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_png_previews_as_an_image_without_a_text_read() {
    // A 1x1 PNG.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 96, 248, 95, 15,
        0, 2, 135, 1, 128, 235, 71, 186, 146, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let dir = scratch_dir("png");
    let file = dir.join("sheet_01.png");
    std::fs::write(&file, PNG).unwrap();
    let mut s = State::new(test_handle());
    let waker: rune::Waker = std::sync::Arc::new(|| {});
    s.editor.media_host = Some((rune::ImageCache::new(waker.clone()), waker));
    let mut tx = rune::Tx::default();
    crate::file_preview::show(&mut s, file.clone(), &mut tx);
    let tab = s.preview.tabs.first().expect("the image tab opened");
    let crate::file_preview::Content::Media(crate::editor::media::Media::Image(image)) =
        &tab.content
    else {
        panic!("a PNG is shown as an image, not read as text");
    };
    assert_eq!(image.wait().unwrap(), [1, 1], "the preview decodes");
    assert_eq!(s.view, View::Preview);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bots_starter_team_is_reviewed_then_created_with_full_access() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(&mut s, Vec::new());
    let mut rt = Runtime::new(s, view, (1400.0, 2600.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "New team");
    settle(&mut rt);
    click_label(&mut rt, "Use starter team");
    let team = match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamPresetAct { action, .. }) => {
            match action.as_ref() {
                protocol::team::TeamPresetAction::PreviewImport { text, starter } => {
                    assert!(starter, "the starter team asks for agent defaults");
                    serde_json::from_str::<protocol::team::PortableTeam>(text).unwrap()
                }
                other => panic!("expected a starter preview, got {other:?}"),
            }
        }
        other => panic!("expected a team preset action, got {other:?}"),
    };
    assert_eq!(
        team,
        protocol::team::starter_team("opencode"),
        "every starter bot uses the installed agent a new bot would get"
    );
    bots::state::feed_teams(
        &mut rt.state,
        bots::team_runs::Pending::Preset(bots::team_presets::Pending::Starter),
        serde_json::json!({
            "team": team,
            "modes": {"pm":"full-access","dev":"full-access","qa":"full-access"}
        }),
    );
    assert!(
        matches!(
            rt.state.bots.sent.last(),
            Some(protocol::message::Request::BotAgentOptions { agent, .. }) if agent.id == "opencode"
        ),
        "the review loads the agent's models and efforts"
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(&rt, "Review starter team"));
    assert!(bot_has(&rt, "Loading models…"));
    for title in ["Lead and PM", "Developer", "QA"] {
        assert!(bot_has(&rt, title), "{title}");
    }
    let badges = els(&rt)
        .into_iter()
        .filter(|element| element.text.as_deref() == Some("Full access"))
        .count();
    assert_eq!(badges, 3, "each member shows its mode");
    assert!(
        !bot_has(&rt, "Purpose"),
        "purpose and guidance start folded"
    );
    let folded = els(&rt)
        .into_iter()
        .filter(|element| element.text.as_deref() == Some("Instructions (default)"))
        .count();
    assert_eq!(
        folded, 3,
        "each member's instructions start folded, on the default"
    );
    click_label(&mut rt, "Instructions (default)");
    settle(&mut rt);
    assert!(bot_has(&rt, "Hide instructions"));
    assert!(!button_enabled(&rt, "Reset to default"));

    rt.state.bots.options.insert(
        "opencode".into(),
        bots::state::AgentOptionsState::Ready(bot_agent_options("opencode")),
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(
        bot_has(&rt, "Agent default (Fast Model)"),
        "the model picker names the agent's default"
    );
    assert!(bot_has(&rt, "Agent default (High Effort)"));
    click_label(&mut rt, "Show purpose and guidance");
    settle(&mut rt);
    assert!(bot_has(&rt, "Purpose"));
    assert!(bot_has(&rt, &team.roles.pm.purpose));
    bots::team_presets::choose_import_model(&mut rt.state, 1, "accurate");
    bots::team_presets::set_import_instructions(&mut rt.state, 1, "Only touch tests.");
    rt.invalidate();
    settle(&mut rt);
    click_label(&mut rt, "Create team");
    match rt.state.bots.sent.last() {
        Some(protocol::message::Request::BotTeamPresetAct { action, .. }) => {
            match action.as_ref() {
                protocol::team::TeamPresetAction::ConfirmImport { team, starter, .. } => {
                    assert!(starter);
                    assert_eq!(team.name, "Starter team");
                    assert_eq!(team.roles.pm.name, "Lead");
                    assert_eq!(team.roles.pm.model, None, "agent default stays unset");
                    assert_eq!(team.roles.dev.model.as_deref(), Some("accurate"));
                    assert_eq!(team.roles.pm.instructions, "", "the default is sent empty");
                    assert_eq!(team.roles.dev.instructions, "Only touch tests.");
                    assert_eq!(team.roles.qa.instructions, "");
                }
                other => panic!("expected a starter confirm, got {other:?}"),
            }
        }
        other => panic!("expected a team preset action, got {other:?}"),
    }
    let mut created = team_preset(
        "starter",
        "Starter team",
        &[("lead", "Lead"), ("dev", "Dev"), ("qa", "QA")],
    );
    created.lead_runs_workers = true;
    bots::state::feed_teams(
        &mut rt.state,
        bots::team_runs::Pending::Preset(bots::team_presets::Pending::Imported),
        serde_json::to_value(&created).unwrap(),
    );
    assert_eq!(
        rt.state.bots.teams.selected_team.as_deref(),
        Some("starter"),
        "the new team opens"
    );
    rt.invalidate();
    settle(&mut rt);
    assert!(!bot_has(&rt, "Review starter team"));
    assert!(bot_has(&rt, "Team created."));
}

#[test]
fn bots_starter_team_waits_for_an_enabled_agent() {
    let mut s = bots_scene();
    s.daemon.set_version("0.6.0");
    feed_team_list(&mut s, Vec::new());
    for agent in &mut s.editor.acp.agents {
        agent.enabled = false;
    }
    let mut rt = Runtime::new(s, view, (1400.0, 1200.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "New team");
    settle(&mut rt);
    let sent = rt.state.bots.sent.len();
    click_label(&mut rt, "Use starter team");
    assert_eq!(
        rt.state.bots.sent.len(),
        sent,
        "no starter team is made on an agent the owner turned off"
    );
    bots::team_presets::use_starter_for_test(&mut rt.state);
    assert_eq!(rt.state.bots.sent.len(), sent);
    rt.invalidate();
    settle(&mut rt);
    assert!(bot_has(
        &rt,
        "Enable an agent in Settings → ACP agents first."
    ));
}

#[test]
fn a_bot_reply_and_its_code_block_copy_their_raw_text() {
    let mut s = bots_scene();
    let mut chat = chat_state("chat-b1");
    let source = "Run **this**:\n\n```sh\necho hi\n```\n";
    chat.messages.push(bot_message(
        "m1",
        1,
        protocol::bot::MessageRole::Assistant,
        protocol::bot::MessageKind::Text,
        serde_json::json!({ "text": source }),
    ));
    s.bots.chat = Some(chat);
    s.bots.tab = bots::state::BotTab::Chat;
    let clipboard = rune::clipboard::memory();
    let mut rt = Runtime::new(s, view, (1100.0, 700.0), Env::new(true, 2.0));
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);
    let copied = || clipboard.text().map(|text| text.to_string());
    click_label(&mut rt, "Copy message");
    assert_eq!(
        copied().as_deref(),
        Some(source),
        "the Markdown, not the drawn text"
    );
    click_label(&mut rt, "Copy code");
    assert_eq!(
        copied().map(|text| text.trim_end().to_owned()).as_deref(),
        Some("echo hi"),
        "a code block copies its code without the fence"
    );
    assert_eq!(rt.state.notice.as_deref(), Some("Copied to clipboard"));
}

/// The update banner under the header: a found release with its first change,
/// What's new, Later and Update; "Later" hides it.
#[test]
fn the_update_banner_shows_a_found_release_and_later_hides_it() {
    let mut s = State::new(test_handle());
    s.update_dir = Some(std::env::temp_dir());
    s.update = update::Status::Available(update::Release {
        version: "9.9.9".into(),
        notes: "### Fixed\n\n- Find in the `terminal` works.".into(),
    });
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    let has = |rt: &Runtime<State>, wanted: &str| {
        els(rt)
            .iter()
            .any(|e| e.label.as_deref() == Some(wanted) || e.text.as_deref() == Some(wanted))
    };
    assert!(has(&rt, "Goko 9.9.9 is available"));
    assert!(has(&rt, "Find in the terminal works."), "its first change");
    assert!(has(&rt, "What's new") && has(&rt, "Later") && has(&rt, "Update"));
    assert!(
        !has(&rt, "Copy install command"),
        "this copy updates itself"
    );
    click_label(&mut rt, "Later");
    // Its fade-out ends well within a second.
    rt.frame(1.0);
    rt.frame(2.0);
    assert!(!has(&rt, "Goko 9.9.9 is available"), "put off");
    assert_eq!(rt.state.update_skipped.as_deref(), Some("9.9.9"));
}

/// A copy that cannot replace itself gets the install command as the
/// banner's one main button; nothing found, no banner.
#[test]
fn the_update_banner_offers_the_command_where_this_copy_cannot_update() {
    let mut s = State::new(test_handle());
    s.update_dir = None;
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    let has = |rt: &Runtime<State>, wanted: &str| {
        els(rt)
            .iter()
            .any(|e| e.label.as_deref() == Some(wanted) || e.text.as_deref() == Some(wanted))
    };
    assert!(!has(&rt, "Later"), "nothing found, no banner");
    rt.update(|s, _| s.update = update::Status::Available("9.9.9".into()));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "Copy install command"));
    assert!(!has(&rt, "Update"));
    assert!(!has(&rt, "What's new"), "no notes, nothing to open");
}

/// "What's new" opens Settings on its Updates section, where the notes are.
#[test]
fn the_update_banner_whats_new_opens_settings_updates() {
    let mut s = State::new(test_handle());
    s.update = update::Status::Available(update::Release {
        version: "9.9.9".into(),
        notes: "- One change".into(),
    });
    let mut rt = Runtime::new(s, view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    click_label(&mut rt, "What's new");
    assert_eq!(rt.state.view, View::Settings);
    assert_eq!(rt.state.settings.section, crate::settings::Section::Updates);
}

/// Settings → Updates has the switch for the automatic check.
#[test]
fn settings_updates_turns_the_automatic_check_off() {
    let mut s = State::new(test_handle());
    s.settings.section = crate::settings::Section::Updates;
    let mut rt = Runtime::new(s, settings_view, (1512.0, 814.0), Env::new(true, 2.0));
    rt.frame(0.0);
    assert!(rt.state.update_auto);
    click_label(&mut rt, "Check for updates automatically");
    assert!(!rt.state.update_auto);
    assert!(
        texts_on(&rt)
            .iter()
            .any(|t| t == "Goko does not look for updates by itself."),
        "the page says so"
    );
}
