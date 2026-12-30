//! Layout checks for the two faults that show up across the app: text that
//! paints outside the box it sits in, and items in a row drawn over each other.
//! Each scene feeds the app long strings at a narrow window and checks every
//! element on screen, so a new view with the same fault fails here too.

use super::*;
use rune::{ElementInfo, Env, Runtime};

/// Where `e` paints its text: its own box, or wider when the text doesn't fit
/// and nothing cuts or wraps it.
fn painted_x(e: &ElementInfo) -> Option<(f32, f32)> {
    let size = e.text_size?;
    let [x, _, w, _] = e.rect;
    if e.text.as_deref().is_none_or(str::is_empty) || w <= 0.0 && size[0] <= 0.0 {
        return None;
    }
    if e.exiting || e.opacity <= 0.01 || e.visible[2] <= 0.0 || e.visible[3] <= 0.0 {
        return None;
    }
    Some((x, x + w.max(size[0])))
}

fn name(els: &[ElementInfo], i: usize) -> String {
    let e = &els[i];
    e.key
        .clone()
        .or_else(|| e.label.clone())
        .unwrap_or_else(|| format!("{} {}", e.role, e.path))
}

/// Every text that paints past an edge of a box around it, up to the
/// nearest box that clips (a scroll viewport: what it hides is meant to be).
pub(crate) fn overflowing_text(els: &[ElementInfo]) -> Vec<String> {
    let mut out = Vec::new();
    for e in els {
        let Some((left, right)) = painted_x(e) else {
            continue;
        };
        let mut p = e.parent;
        while let Some(pi) = p {
            let b = &els[pi];
            if b.clips || b.rect[2] <= 0.0 {
                break;
            }
            let (bl, br) = (b.rect[0], b.rect[0] + b.rect[2]);
            if left < bl - 1.0 || right > br + 1.0 {
                out.push(format!(
                    "{:?} paints {:.0}..{:.0}, outside {} {:.0}..{:.0}",
                    e.text.as_deref().unwrap_or_default(),
                    left,
                    right,
                    name(els, pi),
                    bl,
                    br
                ));
                break;
            }
            p = b.parent;
        }
    }
    out
}

/// Children of a row laid over one another: each starts before the one on
/// its left ends. Only what a reader or a click meets counts (text and
/// controls): badges and thumbs stacked on purpose are left alone.
pub(crate) fn overlapping_in_rows(els: &[ElementInfo]) -> Vec<String> {
    let mut out = Vec::new();
    for (pi, parent) in els.iter().enumerate() {
        let Some(layout) = &parent.layout else {
            continue;
        };
        if !matches!(layout.direction, rune::FlexDirection::Row) || parent.exiting {
            continue;
        }
        let mut kids: Vec<usize> = els
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.parent == Some(pi)
                    && !c.exiting
                    && !c.raised
                    && c.opacity > 0.01
                    && c.rect[2] > 0.5
                    && c.layout.is_some()
                    && (c.focusable || c.text.as_deref().is_some_and(|t| !t.is_empty()))
            })
            .map(|(i, _)| i)
            .collect();
        kids.sort_by(|a, b| els[*a].rect[0].total_cmp(&els[*b].rect[0]));
        for w in kids.windows(2) {
            let (a, b) = (&els[w[0]], &els[w[1]]);
            let a_end = a.rect[0] + a.rect[2];
            let apart_y = b.rect[1] >= a.rect[1] + a.rect[3] - 1.0
                || a.rect[1] >= b.rect[1] + b.rect[3] - 1.0;
            if b.rect[0] < a_end - 1.0 && !apart_y {
                out.push(format!(
                    "{} ({:.0}..{:.0}) under {} ({:.0}..) in {}",
                    name(els, w[0]),
                    a.rect[0],
                    a_end,
                    name(els, w[1]),
                    b.rect[0],
                    name(els, pi)
                ));
            }
        }
    }
    out
}

const LONG: &str = "the checkout path is unavailable: No such file or directory (os error 2) \
     /Users/someone/Projects/a-very-long-workspace-name/worktrees/feature-branch-with-a-long-name";

fn render(s: State, size: (f32, f32)) -> Runtime<State> {
    let mut rt = Runtime::new(s, view, size, Env::new(true, 2.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    rt
}

fn report(label: &str, rt: &Runtime<State>) -> Vec<String> {
    let els = rt.elements();
    let mut v: Vec<String> = overflowing_text(&els)
        .into_iter()
        .chain(overlapping_in_rows(&els))
        .map(|m| format!("[{label}] {m}"))
        .collect();
    v.dedup();
    v
}

fn session(s: &mut State, title: &str) -> String {
    let info = protocol::session::SessionInfo {
        id: protocol::session::SessionId::new(),
        title: title.into(),
        argv: vec!["/bin/zsh".into()],
        cwd: "/tmp".into(),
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

fn many_tabs(n: usize, title: &str) -> State {
    let mut s = State::new(test_handle());
    s.view = View::Terminal;
    for i in 0..n {
        let key = session(&mut s, &format!("{title} {i}"));
        s.focus_session_tab(&key);
    }
    s
}

/// The full Editor at `section` with a checkout, an empty tree and nothing
/// loaded yet: every pane shows its empty, loading or error state.
fn editor(section: crate::editor::state::Section) -> State {
    let mut s = many_tabs(2, "zsh");
    s.view = View::Editor;
    s.editor.project_id = Some("p1".into());
    s.editor.projects = vec![app_core::projects::ProjectView {
        project: app_core::store::Project {
            id: "p1".into(),
            name: "a-project-with-a-rather-long-name-for-the-sidebar".into(),
            root: "/Users/someone/Projects/a-project-with-a-rather-long-name-for-the-sidebar"
                .into(),
            workspace_id: app_core::store::DEFAULT_WORKSPACE_ID.into(),
            created_at: 0,
        },
        missing: false,
        parent_project_id: None,
    }];
    let co = std::path::PathBuf::from(
        "/Users/someone/Projects/a-project-with-a-rather-long-name-for-the-sidebar",
    );
    s.editor.checkout = Some(co.clone());
    s.editor.checkout_key = Some(crate::editor::state::checkout_key("p1", &co));
    s.editor.section = section;
    s
}

fn scenes() -> Vec<(String, State)> {
    use crate::editor::state::{Notice, Section};
    let mut out = Vec::new();
    for n in [4, 12, 20] {
        out.push((format!("{n} tabs"), many_tabs(n, "zsh")));
        out.push((
            format!("{n} long tabs"),
            many_tabs(n, "claude --resume a-long-session-name"),
        ));
    }
    for section in Section::ALL {
        let label = section.label();
        let mut s = editor(section);
        s.editor.files.error = Some(LONG.into());
        s.editor.changes.error = Some(LONG.into());
        s.editor.history.error = Some(LONG.into());
        s.editor.stashes.error = Some(LONG.into());
        s.editor.commit.error = Some(LONG.into());
        out.push((format!("{label} errors"), s));
        let mut s = editor(section);
        s.editor.notice = Some(Notice {
            text: LONG.into(),
            stale: false,
        });
        s.editor.worktrees_error = Some(LONG.into());
        s.editor.projects_error = Some(LONG.into());
        out.push((format!("{label} notice"), s));
    }
    for section in crate::settings::Section::ALL {
        let mut s = many_tabs(2, "zsh");
        s.view = View::Settings;
        s.settings.section = section;
        out.push((format!("settings {section:?}"), s));
    }
    for tab in [
        crate::bots::state::BotTab::Home,
        crate::bots::state::BotTab::Chat,
        crate::bots::state::BotTab::ProjectRuns,
        crate::bots::state::BotTab::Settings,
    ] {
        let mut s = State::new(test_handle());
        s.daemon.set_version("0.8.0");
        s.view = View::Bots;
        s.bots.loaded = true;
        s.bots.list = vec![crate::view_tests::bot_entry(
            "b1",
            "A bot with a name long enough to run out of its row in the list",
            None,
            3,
        )];
        s.bots.selected = Some("b1".into());
        s.bots.tab = tab;
        s.bots.error = Some(LONG.into());
        s.bots.items = vec![crate::view_tests::bot_item(
            7,
            LONG,
            protocol::bot::ItemStatus::NeedsYou,
        )];
        out.push((format!("bots {tab:?}"), s));
    }
    let mut s = many_tabs(1, "zsh");
    s.usage_menu = Some("agents".into());
    out.push(("usage popover".into(), s));

    // The sidebar with a long project, its worktrees and sessions.
    for view in [View::Terminal, View::Editor] {
        let mut s = editor(crate::editor::state::Section::Files);
        s.view = view;
        let root = "/Users/someone/Projects/a-project-with-a-rather-long-name-for-the-sidebar";
        let long_wt = format!("{root}-worktrees/feature-branch-with-a-really-long-name-indeed");
        let wt = |name: &str, path: &str, is_root: bool| app_core::worktrees::WorktreeInfo {
            name: name.into(),
            path: path.into(),
            branch: Some(format!("{name}-branch-that-goes-on-and-on")),
            head: String::new(),
            is_root,
            missing: false,
            dirty: Some(true),
            changed: Some(12),
        };
        let list = app_core::worktrees::WorktreeList {
            repo: true,
            worktrees: vec![
                wt(
                    "a-project-with-a-rather-long-name-for-the-sidebar",
                    root,
                    true,
                ),
                wt(
                    "feature-branch-with-a-really-long-name-indeed",
                    &long_wt,
                    false,
                ),
            ],
        };
        s.editor.worktrees = app_core::worktrees::WorktreeList {
            repo: true,
            worktrees: list.worktrees.clone(),
        };
        s.editor.sidebar_worktrees.insert(
            "p1".into(),
            crate::editor::state::SidebarWorktrees {
                list: Some(list),
                loading: false,
                error: Some(LONG.into()),
            },
        );
        for title in [
            "claude --resume a-session-with-a-long-generated-name",
            "npm run dev -- --port 5173 --host 0.0.0.0",
        ] {
            let info = protocol::session::SessionInfo {
                id: protocol::session::SessionId::new(),
                title: title.into(),
                argv: vec!["/bin/zsh".into()],
                cwd: long_wt.clone(),
                state: protocol::session::SessionState::Exited,
                pid: None,
                exit_code: Some(1),
                error: Some(LONG.into()),
                started_at: 0,
                ended_at: Some(1),
            };
            let key = crate::data::SessionInfo::key(info.id);
            s.upsert_session(info);
            s.focus_session_tab(&key);
        }
        out.push((format!("sidebar {view:?}"), s));
    }
    out
}

/// The two faults across the app, at the narrowest window Goko allows and
/// two wider ones: no text paints past a box around it, and nothing in a
/// row is drawn over its neighbour.
#[test]
fn no_text_runs_out_of_its_box_or_under_a_neighbour() {
    let mut found = Vec::new();
    for w in [760.0, 1100.0, 1500.0] {
        for (label, s) in scenes() {
            found.extend(report(&format!("{label} @{w}"), &render(s, (w, 640.0))));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

fn rect_of(els: &[ElementInfo], key: &str) -> [f32; 4] {
    els.iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no element keyed {key}"))
        .rect
}

fn visible_tabs(els: &[ElementInfo]) -> Vec<&ElementInfo> {
    els.iter()
        .filter(|e| e.role == "tab" && e.key.as_deref().is_some_and(|k| k.starts_with("tab:")))
        .collect()
}

#[test]
fn tab_titles_share_the_strip_then_stop_at_a_few_letters() {
    use crate::chrome::tab_title_max;
    // Room to spare: every title keeps its full 160 pt.
    assert_eq!(tab_title_max(2000.0, 3), 160.0);
    // Four tabs in 600 pt: each pill gets (600 + 4) / 4 - 4 = 147, less its
    // 62 pt of glyph, padding and close box.
    assert_eq!(tab_title_max(600.0, 4), 85.0);
    // Too many to fit: the titles stop at 44 pt and the strip scrolls.
    assert_eq!(tab_title_max(600.0, 40), 44.0);
    // Before the first layout there is no width yet.
    assert_eq!(tab_title_max(f32::INFINITY, 5), 160.0);
    assert_eq!(tab_title_max(600.0, 0), 160.0);
}

#[test]
fn a_few_tabs_shrink_to_fit_beside_new_tab() {
    let rt = render(
        many_tabs(6, "claude --resume a-long-session-name"),
        (1500.0, 640.0),
    );
    let els = rt.elements();
    let strip = rect_of(&els, "tab-strip");
    let tabs = visible_tabs(&els);
    assert_eq!(tabs.len(), 6);
    for tab in &tabs {
        // Each pill sits whole inside the strip: nothing hides under the
        // strip's edge or under New tab beyond it.
        assert!(
            tab.rect[0] >= strip[0] - 0.5 && tab.rect[0] + tab.rect[2] <= strip[0] + strip[2] + 0.5,
            "{:?} outside the strip {strip:?}",
            tab.rect
        );
    }
}

#[test]
fn many_tabs_scroll_under_the_strip_and_never_under_new_tab() {
    let rt = render(many_tabs(20, "zsh"), (1000.0, 640.0));
    let els = rt.elements();
    let strip = rect_of(&els, "tab-strip");
    let strip_info = els
        .iter()
        .find(|e| e.key.as_deref() == Some("tab-strip"))
        .unwrap();
    assert!(strip_info.scroll_axes[0], "the tab strip scrolls sideways");
    let new_tab = els
        .iter()
        .find(|e| e.label.as_deref() == Some("New tab"))
        .expect("New tab button")
        .rect;
    // New tab starts at or past the strip's right edge…
    assert!(
        new_tab[0] >= strip[0] + strip[2] - 0.5,
        "New tab {new_tab:?} over the strip {strip:?}"
    );
    for tab in visible_tabs(&els) {
        // …and what a tab shows stays inside the strip, clear of it.
        let v = tab.visible;
        if v[2] > 0.0 {
            assert!(
                v[0] + v[2] <= strip[0] + strip[2] + 0.5,
                "{v:?} past the strip"
            );
        }
    }
    // The last tab opened is the active one, and it was scrolled into sight.
    let active = rt.state.open_tabs[rt.state.active_tab].id.clone();
    let shown = els
        .iter()
        .find(|e| e.key.as_deref() == Some(format!("tab:{active}").as_str()))
        .unwrap();
    assert!(shown.visible[2] > 0.0, "the active tab is out of sight");
}
