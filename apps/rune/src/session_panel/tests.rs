use super::*;
use std::collections::HashMap;

use app_core::store::SessionMeta;
use protocol::session::{SessionId, SessionInfo as DaemonSession, SessionState as DaemonState};
use rune::{Cx, Env, Mods, Runtime};

use crate::panes::Placement;
use crate::sessions::Pending;

const NOW: i64 = 1_700_000_100_000;

fn add(s: &mut State, title: &str, agent: &str, pid: u32) -> String {
    let info = DaemonSession {
        id: SessionId::new(),
        title: title.into(),
        argv: vec![if agent == "shell" { "/bin/zsh" } else { agent }.into()],
        cwd: "/work/repo".into(),
        state: DaemonState::Running,
        pid: Some(pid),
        exit_code: None,
        error: None,
        started_at: NOW - 3_600_000,
        ended_at: None,
    };
    let key = data::SessionInfo::key(info.id);
    s.session_metas.insert(
        key.clone(),
        SessionMeta {
            session_id: key.clone(),
            project_id: None,
            agent: agent.into(),
            argv: info.argv.clone(),
            cwd: info.cwd.clone(),
            title: title.into(),
            created_at: 0,
            workspace_id: None,
        },
    );
    s.upsert_session(info);
    s.place_session(&key, title, Placement::Tab);
    key
}

/// The session last wrote output `ago` ms before NOW.
fn output(s: &mut State, key: &str, ago: i64) {
    s.session_output
        .insert(key.to_string(), (1, Some(NOW - ago), NOW - ago));
}

/// A working Claude, an idle Claude and an idle shell.
fn scene() -> (State, String, String, String) {
    let mut s = State::new(crate::test_handle());
    s.now_ms = NOW;
    let busy = add(&mut s, "fix-login", "claude", 10);
    let idle = add(&mut s, "bold-harbor", "claude", 20);
    let shell = add(&mut s, "zsh", "shell", 30);
    s.activity.insert(busy.clone(), Activity::Working);
    s.activity.insert(idle.clone(), Activity::Done);
    output(&mut s, &busy, 0);
    output(&mut s, &idle, 47 * 60_000);
    output(&mut s, &shell, 2 * 3_600_000);
    s.debug_at = Some(s.clock);
    s.debug.trees = HashMap::from([
        (busy.clone(), vec![10, 11]),
        (idle.clone(), vec![20]),
        (shell.clone(), vec![30, 11]),
    ]);
    s.debug.rss_kib = HashMap::from([(10, 800_000), (11, 12_000), (20, 1_100_000), (30, 18_000)]);
    s.session_cpu = HashMap::from([(busy.clone(), 34.0), (idle.clone(), 0.0)]);
    (s, busy, idle, shell)
}

fn stop_pending(s: &State, key: &str) -> bool {
    s.pending
        .iter()
        .any(|p| matches!(p, Pending::Stop { key: at, .. } if at == key))
}

fn rows(s: &State) -> Vec<Row> {
    groups(s).into_iter().flat_map(|g| g.rows).collect()
}

#[test]
fn rows_tell_status_memory_cpu_and_quiet_time() {
    let (s, busy, idle, shell) = scene();
    let groups = groups(&s);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].title, "No project");
    let rows = rows(&s);
    let by = |key: &str| rows.iter().find(|r| r.key == key).unwrap();
    assert_eq!(by(&busy).status, Status::Working);
    assert_eq!(by(&idle).status, Status::Idle);
    assert_eq!(by(&shell).status, Status::Idle);
    assert_eq!(by(&busy).ram_kib, Some(812_000));
    assert_eq!(by(&busy).cpu, Some(34.0));
    assert_eq!(by(&shell).cpu, None);
    assert_eq!(format_quiet(by(&idle).quiet_ms), "47m");
    assert_eq!(format_quiet(by(&busy).quiet_ms), "now");
    assert!(
        by(&busy).detail.starts_with("Claude"),
        "{}",
        by(&busy).detail
    );
    assert!(by(&busy).is_agent && !by(&shell).is_agent);
    // A process shared by two trees counts once in the total.
    assert_eq!(total_kib(&s), Some(800_000 + 12_000 + 1_100_000 + 18_000));
}

#[test]
fn a_stale_sample_shows_no_numbers() {
    let (mut s, busy, ..) = scene();
    s.clock += SAMPLE_FRESH + 1.0;
    let rows = rows(&s);
    let row = rows.iter().find(|r| r.key == busy).unwrap();
    assert_eq!(row.ram_kib, None);
    assert_eq!(row.cpu, None);
    assert_eq!(total_kib(&s), None);
}

#[test]
fn ended_sessions_are_not_listed() {
    let (mut s, busy, ..) = scene();
    s.data
        .sessions
        .iter_mut()
        .find(|v| v.info.id == busy)
        .unwrap()
        .info
        .state = SessionState::Exited;
    assert!(rows(&s).iter().all(|r| r.key != busy));
}

#[test]
fn an_idle_session_stops_at_once_and_a_busy_one_asks_first() {
    let (mut s, busy, idle, _) = scene();
    press_stop(&mut s, &idle);
    assert!(stop_pending(&s, &idle));

    press_stop(&mut s, &busy);
    assert!(!stop_pending(&s, &busy), "a working session asks first");
    assert_eq!(s.session_panel.confirm, Some(Confirm::One(busy.clone())));
    cancel(&mut s);
    assert!(!stop_pending(&s, &busy));

    press_stop(&mut s, &busy);
    press_stop(&mut s, &busy);
    assert!(stop_pending(&s, &busy), "the second press confirms");
    assert_eq!(s.session_panel.confirm, None);
}

#[test]
fn stop_idle_takes_only_agents_still_idle_and_leaves_shells() {
    let (mut s, busy, idle, shell) = scene();
    ask_stop_idle(&mut s);
    assert_eq!(
        s.session_panel.confirm,
        Some(Confirm::Idle(vec![idle.clone()]))
    );
    confirm(&mut s);
    assert!(stop_pending(&s, &idle));
    assert!(!stop_pending(&s, &busy));
    assert!(!stop_pending(&s, &shell), "a quiet shell may be a server");

    // An agent that picked up work after the question is left running.
    let (mut s, _, idle, _) = scene();
    ask_stop_idle(&mut s);
    s.activity.insert(idle.clone(), Activity::Working);
    confirm(&mut s);
    assert!(!stop_pending(&s, &idle));
}

#[test]
fn filters_and_query_narrow_the_list() {
    let (mut s, busy, idle, shell) = scene();
    s.session_panel.filter = Filter::Idle;
    assert_eq!(visible_keys(&s), vec![idle.clone(), shell.clone()]);
    s.session_panel.filter = Filter::All;
    s.session_panel.query = TextEdit::new("FIX");
    assert_eq!(visible_keys(&s), vec![busy.clone()]);
    s.session_panel.query = TextEdit::new("zzz");
    assert!(visible_keys(&s).is_empty());
}

#[test]
fn the_chord_is_cmd_shift_m_on_mac_and_ctrl_shift_m_elsewhere() {
    let ev = |shift: bool, cmd: bool, ctrl: bool| KeyEvent {
        key: Key::Command('m'),
        mods: Mods {
            shift,
            cmd,
            ctrl,
            ..Mods::default()
        },
    };
    assert!(is_chord(&ev(true, true, false), Some('m'), true));
    assert!(
        !is_chord(&ev(false, true, false), Some('m'), true),
        "⌘M minimizes"
    );
    // Rune sets cmd with every Ctrl off macOS.
    assert!(is_chord(&ev(true, true, true), Some('m'), false));
    assert!(!is_chord(&ev(false, true, true), Some('m'), false));
}

#[test]
fn units_read_like_activity_monitor() {
    assert_eq!(format_kib(812_000), "831 MB");
    assert_eq!(format_kib(1_100_000), "1.1 GB");
    assert_eq!(format_kib(500), "512 KB");
    assert_eq!(format_quiet(9_000), "now");
    assert_eq!(format_quiet(45_000), "45s");
    assert_eq!(format_quiet(3 * 3_600_000), "3h");
    assert_eq!(format_quiet(2 * 86_400_000), "2d");
}

fn panel_view(s: &State, _cx: &mut Cx<State>) -> El {
    let mut root = col().w_full().h_full();
    for l in layers(s) {
        root = root.child(l);
    }
    root
}

fn runtime(mut s: State) -> Runtime<State> {
    s.session_panel.open = true;
    let mut rt = Runtime::new(s, panel_view, (1100.0, 760.0), Env::new(true, 2.0));
    rt.on_key = Some(key);
    rt.frame(0.0);
    rt
}

fn press(rt: &mut Runtime<State>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.0);
}

#[test]
fn keys_walk_the_rows_and_stop_the_one_under_the_cursor() {
    let (mut s, busy, idle, _) = scene();
    s.session_panel.cursor = Some(busy.clone());
    let mut rt = runtime(s);
    press(&mut rt, Key::Down, Mods::default());
    assert_eq!(
        rt.state.session_panel.cursor.as_deref(),
        Some(idle.as_str())
    );
    let cmd = Mods {
        cmd: true,
        ..Mods::default()
    };
    press(&mut rt, Key::Backspace, cmd);
    assert!(stop_pending(&rt.state, &idle));
    press(&mut rt, Key::Up, Mods::default());
    press(&mut rt, Key::Backspace, cmd);
    assert!(rt.state.session_panel.confirm.is_some(), "busy: asks first");
    press(&mut rt, Key::Escape, Mods::default());
    assert!(
        rt.state.session_panel.open,
        "Escape cancels the question first"
    );
    assert!(rt.state.session_panel.confirm.is_none());
    press(&mut rt, Key::Escape, Mods::default());
    assert!(!rt.state.session_panel.open);
    assert!(!stop_pending(&rt.state, &busy));
}

#[test]
fn every_row_mounts_with_its_stop_button_named() {
    let (s, busy, idle, shell) = scene();
    let rt = runtime(s);
    let elements = rt.elements();
    let has = |key: String| {
        elements
            .iter()
            .any(|e| e.key.as_deref() == Some(key.as_str()))
    };
    for key in [&busy, &idle, &shell] {
        assert!(has(format!("session-panel-row:{key}")), "row {key}");
        assert!(has(format!("session-panel-stop:{key}")), "stop {key}");
    }
    assert!(has("session-panel-filter:Idle".into()));
}
