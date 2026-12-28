//! The Sessions panel: every live session in one modal, across workspaces,
//! with what it is doing, its memory and CPU, how long it has been quiet,
//! and one Stop per row. Opened from the header's memory chip or ⌘⇧M
//! (Ctrl+Shift+M off macOS).
//!
//! Stop goes through the same `stop_session` path as the sidebar, so a
//! polite stop still escalates to a force kill by itself. A session that
//! is working or waiting for the user asks once before it is stopped;
//! anything else stops on the first press.

use std::collections::HashSet;

use app_core::activity::Activity;
use rune::edit::TextEdit;
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row};
use rune_kit::ButtonVariant;

use crate::State;
use crate::data::{self, SessionState, SessionView};
use crate::editor::navigation::{self, PendingNav};
use crate::theme::{self, Ink};

/// How long a memory sample stays current; the reader polls every 2 s.
const SAMPLE_FRESH: f64 = 6.0;

/// The filter chips over the list.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Idle,
    NeedsYou,
}

/// A stop that waits for its confirmation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Confirm {
    /// One busy session.
    One(String),
    /// Every idle agent the list shows, as they were when asked.
    Idle(Vec<String>),
}

#[derive(Default)]
pub struct PanelState {
    pub open: bool,
    pub query: TextEdit,
    pub filter: Filter,
    /// The session the keyboard is on.
    pub cursor: Option<String>,
    pub confirm: Option<Confirm>,
    pub return_focus: Option<String>,
}

/// What a row says the session is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Starting,
    Working,
    NeedsYou,
    Running,
    Idle,
    Stopping,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Starting => "Starting",
            Status::Working => "Working",
            Status::NeedsYou => "Needs you",
            Status::Running => "Running",
            Status::Idle => "Idle",
            Status::Stopping => "Stopping…",
        }
    }

    /// Stopping a session in these states loses work in progress or an
    /// answer the agent waits for, so the stop asks first.
    pub fn busy(self) -> bool {
        matches!(self, Status::Working | Status::NeedsYou)
    }
}

/// One session as the panel shows it.
pub struct Row {
    pub key: String,
    pub title: String,
    /// `Claude Code · work · ↳ devin`.
    pub detail: String,
    pub agent: Option<String>,
    pub status: Status,
    pub ram_kib: Option<u64>,
    pub cpu: Option<f64>,
    /// Milliseconds since the session last wrote output.
    pub quiet_ms: i64,
    /// A preset agent (not a shell or a custom command).
    pub is_agent: bool,
}

/// One heading of the list: a project, or the sessions in no project.
pub struct Group {
    pub title: String,
    pub detail: String,
    pub rows: Vec<Row>,
}

// ---------------------------------------------------------------------------
// Opening and closing
// ---------------------------------------------------------------------------

pub fn open(s: &mut State, tx: &mut Tx) {
    if s.session_panel.open {
        return;
    }
    crate::editor::keyboard::clear_edit_focuses(s);
    s.tab_menu = None;
    s.usage_menu = None;
    s.session_panel = PanelState {
        open: true,
        query: TextEdit::new(""),
        return_focus: tx.focused().map(str::to_string),
        ..Default::default()
    };
    s.session_panel.query.focused = true;
    s.session_panel.cursor = visible_keys(s).first().cloned();
    // Open on fresh numbers rather than the last poll's.
    s.subagents_at = None;
}

pub fn close(s: &mut State) {
    s.session_panel = PanelState::default();
}

pub fn toggle(s: &mut State, tx: &mut Tx) {
    if s.session_panel.open {
        close(s);
    } else {
        open(s, tx);
    }
}

/// ⌘⇧M on macOS (⌘M minimizes the window there), Ctrl+Shift+M elsewhere.
pub fn is_chord(ev: &KeyEvent, base: Option<char>, mac: bool) -> bool {
    let Key::Command(c) = ev.key else {
        return false;
    };
    let m = ev.mods;
    if m.alt || !m.shift {
        return false;
    }
    let c = base
        .filter(char::is_ascii_graphic)
        .unwrap_or(c)
        .to_ascii_lowercase();
    c == 'm'
        && if mac {
            m.cmd && !m.ctrl
        } else {
            m.ctrl && !m.logo
        }
}

// ---------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------

fn sample_fresh(s: &State) -> bool {
    s.debug_at.is_some_and(|at| s.clock - at <= SAMPLE_FRESH)
}

fn status_of(s: &State, view: &SessionView) -> Status {
    let key = view.info.id.as_str();
    if view.info.state == SessionState::Stopping || s.stopping_since.contains_key(key) {
        return Status::Stopping;
    }
    if matches!(
        view.info.state,
        SessionState::Created | SessionState::Starting
    ) {
        return Status::Starting;
    }
    let activity = s.session_shown_activity(key);
    if theme::is_working(view.info.state, activity) {
        Status::Working
    } else if s.is_waiting_session(view) {
        Status::NeedsYou
    } else if activity == Some(Activity::Done) || s.is_output_quiet(key) {
        Status::Idle
    } else {
        Status::Running
    }
}

fn quiet_ms(s: &State, view: &SessionView) -> i64 {
    let last = s
        .session_output
        .get(&view.info.id)
        .and_then(|(_, last, _)| *last)
        .unwrap_or(view.info.started_at);
    s.now_ms.saturating_sub(last).max(0)
}

fn row_of(s: &State, view: &SessionView) -> Row {
    let key = view.info.id.clone();
    let agent = view.agent_id().map(str::to_string);
    let mut parts = Vec::new();
    // The discovered agents name a preset; before they load, the registry does.
    let label = view
        .agent_label(&s.data.agents)
        .filter(|label| Some(*label) != view.agent_id())
        .or_else(|| view.agent_id().and_then(app_core::agents::label));
    if let Some(label) = label {
        parts.push(label.to_string());
    }
    if let Some(account) = agent
        .as_deref()
        .and_then(|a| data::account_name_of(a, &view.info.argv, s.data.accounts.as_ref()))
    {
        parts.push(account);
    }
    let subagents = s.session_subagents(&key);
    if !subagents.is_empty() {
        parts.push(format!(
            "↳ {}",
            app_core::subagents::subagent_label(&subagents)
        ));
    }
    let fresh = sample_fresh(s);
    let one = std::slice::from_ref(&key);
    Row {
        title: view.title(),
        detail: parts.join(" · "),
        is_agent: agent
            .as_deref()
            .is_some_and(|a| a != "shell" && app_core::agents::label(a).is_some()),
        agent,
        status: status_of(s, view),
        ram_kib: fresh
            .then(|| app_core::session_debug::memory_kib(&s.debug, one))
            .flatten(),
        cpu: fresh.then(|| s.session_cpu.get(&key).copied()).flatten(),
        quiet_ms: quiet_ms(s, view),
        key,
    }
}

/// The live sessions, grouped by project in sidebar order, then the
/// sessions in no project. Every workspace is listed: the panel is the one
/// place that shows them all.
pub fn groups(s: &State) -> Vec<Group> {
    let live: Vec<&SessionView> = s.data.sessions.iter().filter(|v| !v.ended()).collect();
    let mut placed = HashSet::new();
    let mut groups = Vec::new();
    let mut projects: Vec<&app_core::projects::ProjectView> = s.editor.projects.iter().collect();
    // The selected workspace's projects come first.
    let selected = s.workspace_id().to_string();
    projects.sort_by_key(|p| p.project.workspace_id != selected);
    for project in projects {
        let rows: Vec<Row> = live
            .iter()
            .filter(|v| {
                s.session_project(v)
                    .is_some_and(|p| p.project.id == project.project.id)
            })
            .map(|v| {
                placed.insert(v.info.id.clone());
                row_of(s, v)
            })
            .collect();
        if !rows.is_empty() {
            groups.push(Group {
                title: project.project.name.clone(),
                detail: s.workspace_label_of(&project.project.workspace_id, "Default"),
                rows,
            });
        }
    }
    let loose: Vec<Row> = live
        .iter()
        .filter(|v| !placed.contains(&v.info.id))
        .map(|v| row_of(s, v))
        .collect();
    if !loose.is_empty() {
        groups.push(Group {
            title: "No project".into(),
            detail: String::new(),
            rows: loose,
        });
    }
    groups
}

fn matches_query(row: &Row, group: &Group, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let text = [&row.title, &row.detail, &group.title, &group.detail]
        .map(String::as_str)
        .join("\n");
    app_core::text_search::filter_matches(&text, query)
}

fn passes(filter: Filter, row: &Row) -> bool {
    match filter {
        Filter::All => true,
        Filter::Idle => row.status == Status::Idle,
        Filter::NeedsYou => row.status == Status::NeedsYou,
    }
}

/// The groups as filtered by the query and the chip; empty groups drop out.
pub fn visible_groups(s: &State) -> Vec<Group> {
    let query = s.session_panel.query.text.trim().to_lowercase();
    let filter = s.session_panel.filter;
    groups(s)
        .into_iter()
        .filter_map(|mut group| {
            let rows = std::mem::take(&mut group.rows);
            group.rows = rows
                .into_iter()
                .filter(|row| passes(filter, row) && matches_query(row, &group, &query))
                .collect();
            (!group.rows.is_empty()).then_some(group)
        })
        .collect()
}

fn visible_keys(s: &State) -> Vec<String> {
    visible_groups(s)
        .into_iter()
        .flat_map(|g| g.rows.into_iter().map(|r| r.key))
        .collect()
}

/// The idle agents a bulk stop takes: shells and custom commands are left
/// alone, since a quiet one can still be a server someone relies on.
fn idle_agents(groups: &[Group]) -> Vec<String> {
    groups
        .iter()
        .flat_map(|g| &g.rows)
        .filter(|r| r.is_agent && r.status == Status::Idle)
        .map(|r| r.key.clone())
        .collect()
}

/// The memory of every live session with a current sample, each process
/// counted once.
pub fn total_kib(s: &State) -> Option<u64> {
    if !sample_fresh(s) {
        return None;
    }
    let keys: Vec<String> = s
        .data
        .sessions
        .iter()
        .filter(|v| !v.ended() && s.debug.trees.contains_key(&v.info.id))
        .map(|v| v.info.id.clone())
        .collect();
    if keys.is_empty() {
        return None;
    }
    app_core::session_debug::memory_kib(&s.debug, &keys)
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

/// The row's Stop: busy sessions ask first, others stop now.
pub fn press_stop(s: &mut State, key: &str) {
    let Some(view) = s.session_by_key(key) else {
        return;
    };
    let status = status_of(s, view);
    if status == Status::Stopping {
        if s.force_kill_ready(key) {
            s.stop_session(key, true);
        }
        return;
    }
    if status.busy() && s.session_panel.confirm.as_ref() != Some(&Confirm::One(key.to_string())) {
        s.session_panel.confirm = Some(Confirm::One(key.to_string()));
        return;
    }
    s.session_panel.confirm = None;
    s.stop_session(key, false);
}

fn ask_stop_idle(s: &mut State) {
    let idle = idle_agents(&visible_groups(s));
    if !idle.is_empty() {
        s.session_panel.confirm = Some(Confirm::Idle(idle));
    }
}

fn confirm(s: &mut State) {
    match s.session_panel.confirm.take() {
        Some(Confirm::One(key)) => {
            s.stop_session(&key, false);
        }
        Some(Confirm::Idle(keys)) => {
            // Only those still idle: one may have picked up work meanwhile.
            for key in keys {
                let still_idle = s
                    .session_by_key(&key)
                    .is_some_and(|v| !v.ended() && status_of(s, v) == Status::Idle);
                if still_idle {
                    s.stop_session(&key, false);
                }
            }
        }
        None => {}
    }
}

fn cancel(s: &mut State) {
    s.session_panel.confirm = None;
}

fn open_row(s: &mut State, key: &str, tx: &mut Tx) {
    close(s);
    navigation::navigate(
        s,
        PendingNav::OpenSession {
            session_id: key.to_string(),
        },
        tx,
    );
}

fn move_cursor(s: &mut State, delta: isize) {
    let keys = visible_keys(s);
    if keys.is_empty() {
        s.session_panel.cursor = None;
        return;
    }
    let at = s
        .session_panel
        .cursor
        .as_ref()
        .and_then(|c| keys.iter().position(|k| k == c));
    let next = match at {
        Some(i) => (i as isize + delta).clamp(0, keys.len() as isize - 1) as usize,
        None if delta < 0 => keys.len() - 1,
        None => 0,
    };
    s.session_panel.cursor = Some(keys[next].clone());
}

/// Keep the cursor on a listed row after the list changed.
fn settle_cursor(s: &mut State) {
    let keys = visible_keys(s);
    let keep = s
        .session_panel
        .cursor
        .as_ref()
        .is_some_and(|c| keys.contains(c));
    if !keep {
        s.session_panel.cursor = keys.first().cloned();
    }
}

fn set_filter(s: &mut State, filter: Filter) {
    s.session_panel.filter = filter;
    s.session_panel.confirm = None;
    settle_cursor(s);
}

/// Keys while the panel is open. The search field sees them first through
/// [`input_key`]; everything is consumed — the panel is modal.
pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !s.session_panel.open {
        return false;
    }
    if ev.mods.cmd && matches!(ev.key, Key::Command('w' | 'q')) {
        return false;
    }
    if is_chord(ev, tx.key_base(), cfg!(target_os = "macos")) {
        close(s);
        return true;
    }
    match &ev.key {
        Key::Escape => {
            if s.session_panel.confirm.is_some() {
                cancel(s);
            } else {
                close(s);
            }
        }
        Key::Up => move_cursor(s, -1),
        Key::Down => move_cursor(s, 1),
        Key::Enter => {
            if s.session_panel.confirm.is_some() {
                confirm(s);
            } else if let Some(key) = s.session_panel.cursor.clone() {
                open_row(s, &key, tx);
            }
        }
        Key::Backspace if ev.mods.cmd => {
            if let Some(key) = s.session_panel.cursor.clone() {
                press_stop(s, &key);
            }
        }
        _ => {}
    }
    true
}

/// The search field's own keys: navigation and the stop chord are the
/// panel's; text editing stays the field's.
pub fn input_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Escape | Key::Up | Key::Down | Key::Enter => key(s, ev, tx),
        Key::Backspace if ev.mods.cmd => key(s, ev, tx),
        Key::Command(_) if is_chord(ev, tx.key_base(), cfg!(target_os = "macos")) => key(s, ev, tx),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

/// `812 MB`, `1.1 GB` — decimal units, as Activity Monitor writes them.
pub fn format_kib(kib: u64) -> String {
    let bytes = kib as f64 * 1024.0;
    if bytes >= 1e9 {
        format!("{:.1} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.0} MB", bytes / 1e6)
    } else {
        format!("{:.0} KB", bytes / 1e3)
    }
}

/// `now`, `45s`, `12m`, `3h`, `2d`.
pub fn format_quiet(ms: i64) -> String {
    let s = ms / 1000;
    if s < 10 {
        "now".into()
    } else if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        format!("{}h", s / 3600)
    } else {
        format!("{}d", s / 86_400)
    }
}

fn format_cpu(pct: f64) -> String {
    if pct < 0.5 {
        "0%".into()
    } else {
        format!("{pct:.0}%")
    }
}

fn stop_chord_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘⌫ stop"
    } else {
        "Ctrl+⌫ stop"
    }
}

fn open_chord_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘⇧M"
    } else {
        "Ctrl+Shift+M"
    }
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

const NAME_W: f32 = 0.0; // grows
const STATUS_W: f32 = 108.0;
const RAM_W: f32 = 150.0;
const CPU_W: f32 = 56.0;
const QUIET_W: f32 = 52.0;
const ACTION_W: f32 = 88.0;
const ROW_H: f32 = 40.0;
const HEADING_H: f32 = 34.0;
const LIST_MAX_H: f32 = 520.0;

fn status_cell(data: &Row, ink: &Ink, k: &rune_kit::Kit) -> El {
    let (mark, color) = match data.status {
        Status::Working => (theme::working_spinner(10.0, ink, k), ink.text),
        Status::NeedsYou => (
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(ink.warning)
                .looping(rune::LoopSpec::opacity(2.1, 0.0, 0.35, 1.0)),
            ink.text,
        ),
        Status::Running => (el().size(6.0, 6.0).radius(3.0).fill(ink.success), ink.text),
        Status::Starting | Status::Stopping => {
            (el().size(6.0, 6.0).radius(3.0).fill(ink.muted), ink.muted)
        }
        Status::Idle => (
            el().size(6.0, 6.0).radius(3.0).fill(ink.muted.alpha(0.6)),
            ink.muted,
        ),
    };
    row()
        .w(STATUS_W)
        .gap(8.0)
        .items_center()
        .child(el().size(10.0, 10.0).center().child(mark))
        .child(theme::txt(data.status.label(), theme::T12, color))
}

fn ram_cell(data: &Row, max_kib: u64, ink: &Ink) -> El {
    let Some(kib) = data.ram_kib else {
        return row_cell(RAM_W).child(theme::txt("—", theme::T12TN, ink.muted));
    };
    let share = if max_kib == 0 {
        0.0
    } else {
        (kib as f32 / max_kib as f32).clamp(0.04, 1.0)
    };
    // A gigabyte or more is worth a second look.
    let heavy = kib >= 1_000_000;
    row_cell(RAM_W)
        .gap(8.0)
        .child(row().w(64.0).justify_end().child(theme::txt(
            &format_kib(kib),
            theme::T12TN,
            ink.text,
        )))
        .child(
            el().w(64.0)
                .h(4.0)
                .radius(2.0)
                .fill(ink.text.alpha(0.10))
                .child(
                    el().absolute(0.0, 0.0)
                        .w(64.0 * share)
                        .h(4.0)
                        .radius(2.0)
                        .fill(if heavy { ink.warning } else { ink.accent }),
                ),
        )
}

fn row_cell(w: f32) -> El {
    row().w(w).items_center()
}

fn action_cell(s: &State, row_data: &Row, title: &str, cursor: bool) -> El {
    let ink = &s.ink;
    let kit = &s.editor.kit;
    let key = row_data.key.clone();
    if s.session_panel.confirm.as_ref() == Some(&Confirm::One(key.clone())) {
        return row()
            .w(ACTION_W + 64.0)
            .gap(4.0)
            .items_center()
            .justify_end()
            .child(
                rune_kit::Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(cancel)
                    .build(kit),
            )
            .child(
                rune_kit::Button::new("Stop")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut State| {
                        s.session_panel.confirm = Some(Confirm::One(key.clone()));
                        confirm(s);
                    })
                    .build(kit),
            );
    }
    if row_data.status == Status::Stopping {
        if s.force_kill_ready(&row_data.key) {
            return row().w(ACTION_W).justify_end().child(
                rune_kit::Button::new("Force kill")
                    .variant(ButtonVariant::Danger)
                    .on_press(move |s: &mut State| {
                        s.stop_session(&key, true);
                    })
                    .build(kit),
            );
        }
        return row().w(ACTION_W);
    }
    let label = format!("Stop {title}");
    row().w(ACTION_W).justify_end().child(
        el().key(format!("session-panel-stop:{}", row_data.key))
            .size(26.0, 26.0)
            .center()
            .radius(6.0)
            .border(1.0, ink.danger.alpha(0.35))
            .hover(ink.danger.alpha(0.12))
            .press(ink.danger.alpha(0.20))
            .press_scale(0.92)
            // Shown on the hovered row and the keyboard's row only, so the
            // list reads as data and not as a column of red buttons.
            .group_opacity(if cursor { 1.0 } else { 0.0 }, 1.0)
            .role("button")
            .label(label.clone())
            .help(if row_data.status.busy() {
                format!(
                    "{label} (asks first: it is {})",
                    row_data.status.label().to_lowercase()
                )
            } else {
                label
            })
            .focusable(true)
            .tab_index(-1)
            .child(theme::ic(&theme::SQUARE, 12.0, ink.danger))
            .on_press(move |s: &mut State, _tx: &mut Tx| press_stop(s, &key)),
    )
}

fn session_row(s: &State, row_data: &Row, max_kib: u64) -> El {
    let ink = &s.ink;
    let kit = &s.editor.kit;
    let cursor = s.session_panel.cursor.as_deref() == Some(row_data.key.as_str());
    let confirming = s.session_panel.confirm.as_ref() == Some(&Confirm::One(row_data.key.clone()));
    let (glyph, tint) = theme::agent_glyph(row_data.agent.as_deref(), ink);
    let key = row_data.key.clone();
    let mut names = col().grow(1.0).min_w(0.0).gap(1.0).child(
        theme::txt(&row_data.title, theme::T12M, ink.text)
            .min_w(0.0)
            .truncate_middle()
            .help_when_truncated(row_data.title.clone()),
    );
    if !row_data.detail.is_empty() {
        names = names.child(
            theme::txt(&row_data.detail, theme::T11, ink.muted)
                .min_w(0.0)
                .truncate_middle()
                .help_when_truncated(row_data.detail.clone()),
        );
    }
    let mut r = row()
        .key(format!("session-panel-row:{}", row_data.key))
        .role("option")
        .label(format!("{} — {}", row_data.title, row_data.status.label()))
        .w_full()
        .h(ROW_H)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(6.0)
        .hover_group()
        .hover(ink.text.alpha(0.05))
        .on_press(move |s: &mut State, tx: &mut Tx| open_row(s, &key, tx))
        .child(
            el().size(24.0, 24.0)
                .center()
                .radius(6.0)
                .fill(ink.text.alpha(0.06))
                .child(theme::ic(glyph, 14.0, tint)),
        )
        .child(names);
    if confirming {
        let what = match row_data.status {
            Status::NeedsYou => "It is waiting for your answer. Stop it?",
            _ => "It is working right now. Stop it?",
        };
        r = r.child(theme::txt(what, theme::T12, ink.warning));
    } else {
        r = r
            .child(status_cell(row_data, ink, kit))
            .child(ram_cell(row_data, max_kib, ink))
            .child(row_cell(CPU_W).justify_end().child(theme::txt(
                &row_data.cpu.map_or_else(|| "—".into(), format_cpu),
                theme::T12TN,
                if row_data.cpu.is_some_and(|c| c >= 0.5) {
                    ink.text
                } else {
                    ink.muted
                },
            )))
            .child(row_cell(QUIET_W).justify_end().child(theme::txt(
                &format_quiet(row_data.quiet_ms),
                theme::T12TN,
                if row_data.quiet_ms < 10_000 {
                    ink.muted
                } else {
                    ink.text
                },
            )));
    }
    r = r.child(action_cell(s, row_data, &row_data.title, cursor));
    if cursor {
        r = r.fill(ink.text.alpha(0.08));
    }
    r
}

fn chip(s: &State, label: String, filter: Filter) -> El {
    let ink = &s.ink;
    let on = s.session_panel.filter == filter;
    row()
        .key(format!("session-panel-filter:{filter:?}"))
        .h(26.0)
        .px(10.0)
        .items_center()
        .radius(13.0)
        .border(1.0, if on { ink.accent } else { ink.border })
        .fill(ink.accent.alpha(if on { 0.14 } else { 0.0 }))
        .hover(ink.text.alpha(0.06))
        .role("radio")
        .checked(on)
        .label(label.clone())
        .focusable(true)
        .child(theme::txt(
            &label,
            theme::T12,
            if on { ink.text } else { ink.muted },
        ))
        .on_press(move |s: &mut State, _tx: &mut Tx| set_filter(s, filter))
}

fn header_cells(ink: &Ink) -> El {
    let cap = |text: &str, w: f32, end: bool| {
        let cell = row().w(w).items_center();
        let cell = if end { cell.justify_end() } else { cell };
        cell.child(theme::txt(text, theme::T11ST, ink.muted))
    };
    row()
        .w_full()
        .px(10.0)
        .gap(10.0)
        .items_center()
        .child(el().w(24.0))
        .child(
            row()
                .grow(1.0)
                .min_w(NAME_W)
                .child(theme::txt("SESSION", theme::T11ST, ink.muted)),
        )
        .child(cap("STATUS", STATUS_W, false))
        .child(cap("RAM", RAM_W, false))
        .child(cap("CPU", CPU_W, true))
        .child(cap("QUIET", QUIET_W, true))
        .child(el().w(ACTION_W))
}

fn summary(s: &State, groups: &[Group]) -> String {
    let all: Vec<&Row> = groups.iter().flat_map(|g| &g.rows).collect();
    let mut parts = vec![format!(
        "{} session{}",
        all.len(),
        if all.len() == 1 { "" } else { "s" }
    )];
    if let Some(kib) = total_kib(s) {
        parts.push(format!("{} RAM", format_kib(kib)));
    }
    let cpu: f64 = all.iter().filter_map(|r| r.cpu).sum();
    if all.iter().any(|r| r.cpu.is_some()) {
        parts.push(format!("CPU {}", format_cpu(cpu)));
    }
    parts.join(" · ")
}

pub fn layers(s: &State) -> Vec<El> {
    if !s.session_panel.open {
        return Vec::new();
    }
    let ink = &s.ink;
    let kit = &s.editor.kit;
    let panel = &s.session_panel;
    let all = groups(s);
    let shown = visible_groups(s);
    let count = |f: Filter| {
        all.iter()
            .flat_map(|g| &g.rows)
            .filter(|r| passes(f, r))
            .count()
    };
    let max_kib = shown
        .iter()
        .flat_map(|g| &g.rows)
        .filter_map(|r| r.ram_kib)
        .max()
        .unwrap_or(0);

    let title = row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(theme::txt("Sessions", theme::T14S, ink.text))
        .child(
            theme::txt(&summary(s, &all), theme::T12, ink.muted)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(theme::txt(
            &format!("{} · esc", open_chord_label()),
            theme::T11,
            ink.muted,
        ));

    let search = rune_kit::TextInput::new(&panel.query)
        .placeholder("Filter by name, agent, account or project")
        .width(Some(320.0))
        .on_edit(|s: &mut State| -> &mut TextEdit { &mut s.session_panel.query })
        .on_key(input_key)
        .on_change(|s: &mut State, _tx: &mut Tx| {
            s.session_panel.confirm = None;
            settle_cursor(s);
        })
        .build(kit);

    let idle = idle_agents(&shown);
    let mut tools = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(search)
        .child(chip(s, format!("All {}", count(Filter::All)), Filter::All))
        .child(chip(
            s,
            format!("Idle {}", count(Filter::Idle)),
            Filter::Idle,
        ))
        .child(chip(
            s,
            format!("Needs you {}", count(Filter::NeedsYou)),
            Filter::NeedsYou,
        ))
        .child(el().grow(1.0));
    if let Some(Confirm::Idle(keys)) = &panel.confirm {
        let n = keys.len();
        tools = tools
            .child(theme::txt(
                &format!("Stop {n} idle agent{}?", if n == 1 { "" } else { "s" }),
                theme::T12,
                ink.warning,
            ))
            .child(
                rune_kit::Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .on_press(cancel)
                    .build(kit),
            )
            .child(
                rune_kit::Button::new("Stop")
                    .variant(ButtonVariant::Danger)
                    .on_press(confirm)
                    .build(kit),
            );
    } else if !idle.is_empty() {
        let n = idle.len();
        tools = tools.child(
            rune_kit::Button::new(format!(
                "Stop {n} idle agent{}",
                if n == 1 { "" } else { "s" }
            ))
            .variant(ButtonVariant::Outline)
            .on_press(ask_stop_idle)
            .build(kit),
        );
    }

    // The list is as tall as its rows, up to the card's room: a scroll view
    // has no height of its own to give a card that sizes to its content.
    let rows_n = shown.iter().map(|g| g.rows.len()).sum::<usize>() as f32;
    let content_h = if shown.is_empty() {
        80.0
    } else {
        shown.len() as f32 * (HEADING_H + 2.0) + rows_n * (ROW_H + 2.0)
    };
    let mut list = col()
        .key("session-panel-list")
        .role("listbox")
        .label("Sessions")
        .w_full()
        .h(content_h.min(LIST_MAX_H))
        .shrink()
        .min_h(0.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    if shown.is_empty() {
        let empty = if all.is_empty() {
            "No sessions are running."
        } else {
            "No sessions match."
        };
        list = list.child(
            row()
                .w_full()
                .h(80.0)
                .items_center()
                .justify_center()
                .child(theme::txt(empty, theme::T12, ink.muted)),
        );
    }
    for group in &shown {
        let group_kib: Option<u64> = {
            let keys: Vec<String> = group
                .rows
                .iter()
                .filter(|r| r.ram_kib.is_some())
                .map(|r| r.key.clone())
                .collect();
            (!keys.is_empty() && sample_fresh(s))
                .then(|| app_core::session_debug::memory_kib(&s.debug, &keys))
                .flatten()
        };
        let mut heading = row()
            .w_full()
            .h(HEADING_H)
            .px(10.0)
            .pt(6.0)
            .gap(8.0)
            .items_center()
            .child(theme::txt(&group.title, theme::T12M, ink.text))
            .child(
                theme::txt(&group.detail, theme::T11, ink.muted)
                    .grow(1.0)
                    .min_w(0.0),
            );
        if let Some(kib) = group_kib {
            heading = heading.child(theme::txt(&format_kib(kib), theme::T11, ink.muted));
        }
        list = list.child(heading);
        for row_data in &group.rows {
            list = list.child(session_row(s, row_data, max_kib));
        }
    }

    let footer = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(theme::txt(
            &format!("↑↓ select · ↵ open tab · {}", stop_chord_label()),
            theme::T11,
            ink.muted,
        ))
        .child(el().grow(1.0))
        .child(
            theme::txt(
                "RAM counts each session's processes and sub-agents; an estimate",
                theme::T11,
                ink.muted,
            )
            .min_w(0.0)
            .truncate(),
        );

    let mut card = col()
        .key("session-panel")
        .role("dialog")
        .label("Sessions")
        .w_full()
        .max_w(980.0)
        .max_h(720.0)
        .min_h(0.0)
        .fill(ink.panel)
        .border_sides([1.0; 4], ink.border)
        .radius(10.0)
        .padding(16.0)
        .gap(12.0)
        .child(title)
        .child(tools)
        .child(header_cells(ink))
        .child(el().w_full().h(1.0).fill(ink.border))
        .child(list)
        .child(el().w_full().h(1.0).fill(ink.border))
        .child(footer)
        .modal(true, close)
        .modal_click_outside(true);
    if let Some(cursor) = &panel.cursor {
        card = card.active_descendant(format!("session-panel-row:{cursor}"));
    }
    if let Some(key) = &panel.return_focus {
        card = card.focus_return(key);
    }
    vec![
        el().key("session-panel-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(ink.bg.alpha(0.55))
            .a11y_hidden(),
        col()
            .key("session-panel-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            // Below the header, so the chip that opened the panel stays in view.
            .px(24.0)
            .pt(56.0)
            .pb(24.0)
            .items_center()
            .child(card),
    ]
}

/// The header's memory chip: the sessions' total RAM, opening the panel.
pub fn header_chip(s: &State, ink: &Ink) -> El {
    let open = s.session_panel.open;
    let live = s.data.sessions.iter().filter(|v| !v.ended()).count();
    let text = total_kib(s).map(format_kib);
    let mut chip = row()
        .key("sessions-button")
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .fill(ink.accent.alpha(if open { 0.16 } else { 0.0 }))
        .hover_group()
        .hover(ink.text.alpha(0.08))
        .press(ink.text.alpha(0.12))
        .press_scale(0.95)
        .role("toggle")
        .label("Sessions")
        .checked(open)
        .help(format!(
            "Sessions ({}): {live} running, their memory and CPU",
            open_chord_label()
        ))
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .child(theme::ic(&theme::MEMORY_STICK, 16.0, ink.muted).group_color(ink.text));
    if let Some(text) = text {
        chip = chip.child(theme::txt(&text, theme::T12TN, ink.muted).group_color(ink.text));
    }
    chip.on_press(|s: &mut State, tx: &mut Tx| {
        toggle(s, tx);
        crate::yield_focus(s, tx);
    })
}

#[cfg(test)]
mod tests;
