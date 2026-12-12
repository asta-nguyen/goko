//! The team page: its header, thread chat body, task history and the reused
//! task detail. The daemon is authoritative for transitions.

use super::{chat, state, team_chat, team_chat_start, team_form, team_presets};
use app_core::error::BridgeError;
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::{El, ScrollSpec, col, el, row};
use rune_kit::{Button, ButtonVariant};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

use crate::State;
use crate::editor::backend::ReplyData;
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

#[derive(Clone, Debug)]
pub enum Pending {
    List(Option<i64>),
    Detail {
        id: String,
        diff: bool,
    },
    Act,
    Evidence {
        id: String,
        before: Option<i64>,
        index: u32,
    },
    Diff {
        id: String,
        sha: String,
    },
    Preset(team_presets::Pending),
    Chat(team_chat::Pending),
    Start(team_chat_start::Pending),
}

/// Which view fills the team page's right column.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TeamPane {
    #[default]
    Chat,
    History,
    RunDetail,
    Work,
    WorkerDiff,
}

#[derive(Default)]
pub struct TeamsState {
    pub open: bool,
    pub(crate) selected_team: Option<String>,
    pub(super) presets: team_presets::PresetsState,
    pub(crate) form: Option<team_form::TeamDraft>,
    runs: Vec<BotTeamRun>,
    next: Option<i64>,
    pub(super) selected: Option<String>,
    pub(super) detail: Option<BotTeamRunDetail>,
    pub(super) evidence: Option<TeamAttemptEvidence>,
    pub(super) selected_attempt: Option<String>,
    pub(super) chat: Option<state::ChatState>,
    pub(super) chat_bot: Option<String>,
    check_index: u32,
    diff: Option<(String, String, bool)>,
    answer: TextEdit,
    pending: bool,
    submitted_action: Option<(String, String, u64, TeamRunAction)>,
    pub(super) error: Option<String>,
    pub(crate) pane: TeamPane,
    pub(crate) thread: team_chat::TeamChatState,
}

#[derive(Deserialize)]
struct RunsPage {
    #[serde(default)]
    runs: Vec<BotTeamRun>,
    #[serde(default)]
    next: Option<i64>,
}

fn request(s: &mut State, kind: Pending, build: impl Fn(u64) -> Request + Send + 'static) {
    state::call(s, state::PendingKind::Teams(kind), build);
}

pub(super) fn refresh(s: &mut State) {
    team_presets::refresh(s);
    if !s.daemon.supports_teams() || !s.data.connected {
        return;
    }
    load(s, None);
    if let Some(id) = s.bots.teams.selected.clone() {
        load_run(s, &id);
    }
    team_chat::refresh(s);
}

pub(crate) fn select_team(s: &mut State, team_id: &str) {
    let teams = &mut s.bots.teams;
    teams.open = true;
    teams.selected_team = Some(team_id.to_owned());
    teams.selected = None;
    teams.detail = None;
    teams.evidence = None;
    teams.selected_attempt = None;
    teams.chat = None;
    teams.chat_bot = None;
    teams.diff = None;
    teams.answer = TextEdit::new("");
    teams.form = None;
    teams.error = None;
    teams.pane = TeamPane::Chat;
    s.bots.selected = None;
    s.bots.dialog = None;
    s.bots.dialog_error = None;
    if s.daemon.supports_teams() && s.data.connected {
        load(s, None);
        team_chat::select_team(s, team_id);
    } else {
        team_chat::reset(s);
        s.bots.teams.thread.team_id = Some(team_id.to_owned());
    }
}

fn load(s: &mut State, before: Option<i64>) {
    request(s, Pending::List(before), move |id| {
        Request::BotTeamRunList { id, before }
    });
}

fn load_run(s: &mut State, run_id: &str) {
    let run_id = run_id.to_owned();
    request(
        s,
        Pending::Detail {
            id: run_id.clone(),
            diff: false,
        },
        move |id| Request::BotTeamRunOpen {
            id,
            run_id: run_id.clone(),
            attempt_id: None,
            before_seq: None,
            check_index: None,
            diff: false,
        },
    );
}

/// Open a run's detail in place, optionally straight to its pinned diff.
pub(super) fn open_run(s: &mut State, run_id: &str, diff: bool) {
    let run_id = run_id.to_owned();
    let teams = &mut s.bots.teams;
    teams.pane = TeamPane::RunDetail;
    teams.selected = Some(run_id.clone());
    teams.detail = None;
    teams.evidence = None;
    teams.selected_attempt = None;
    teams.chat = None;
    teams.chat_bot = None;
    teams.diff = None;
    teams.answer = TextEdit::new("");
    teams.thread.start = None;
    if diff {
        let key = run_id.clone();
        request(
            s,
            Pending::Detail {
                id: run_id.clone(),
                diff: true,
            },
            move |id| Request::BotTeamRunOpen {
                id,
                run_id: key.clone(),
                attempt_id: None,
                before_seq: None,
                check_index: None,
                diff: false,
            },
        );
    } else {
        load_run(s, &run_id);
    }
}

/// Reload an open run detail after an action changed it.
pub(super) fn reload_detail(s: &mut State, run_id: &str) {
    if s.bots.teams.selected.as_deref() == Some(run_id) {
        load_run(s, run_id);
    }
}

fn select_run(s: &mut State, run_id: &str) {
    open_run(s, run_id, false);
}

pub(super) fn open_history(s: &mut State) {
    s.bots.teams.pane = TeamPane::History;
    s.bots.teams.thread.start = None;
    load(s, None);
}

pub(super) fn back_to_thread(s: &mut State) {
    s.bots.teams.pane = TeamPane::Chat;
    s.bots.teams.selected = None;
    s.bots.teams.detail = None;
    s.bots.teams.evidence = None;
    s.bots.teams.selected_attempt = None;
    s.bots.teams.chat = None;
    s.bots.teams.chat_bot = None;
    s.bots.teams.diff = None;
    s.bots.teams.answer = TextEdit::new("");
    team_chat::back_to_chat(s);
}

pub(super) fn selected_preset(s: &State) -> Option<&TeamPreset> {
    let id = s.bots.teams.selected_team.as_deref()?;
    s.bots.teams.presets.find(id).map(|row| &row.preset)
}

impl TeamsState {
    /// The newest linked run that still occupies a thread, for its status dot.
    pub(super) fn thread_status(&self, thread_id: &str) -> Option<TeamRunStatus> {
        self.runs
            .iter()
            .find(|run| run.thread_id.as_deref() == Some(thread_id) && run.status.occupies_thread())
            .map(|run| run.status)
    }
}

fn act(s: &mut State, run_id: &str, revision: u64, action: TeamRunAction) {
    let teams = &mut s.bots.teams;
    if teams.pending || teams.selected.as_deref() != Some(run_id) {
        return;
    }
    let (key, run_id, revision, action) = teams
        .submitted_action
        .clone()
        .filter(|(_, id, rev, known)| id == run_id && *rev == revision && *known == action)
        .unwrap_or_else(|| {
            (
                uuid::Uuid::new_v4().to_string(),
                run_id.to_owned(),
                revision,
                action,
            )
        });
    teams.submitted_action = Some((key.clone(), run_id.clone(), revision, action.clone()));
    teams.pending = true;
    request(s, Pending::Act, move |id| Request::BotTeamRunAct {
        id,
        request_id: key.clone(),
        run_id: run_id.clone(),
        revision,
        action: action.clone(),
    });
}

fn evidence(s: &mut State, attempt: &str, before: Option<i64>, index: u32) {
    let Some(run_id) = s.bots.teams.selected.clone() else {
        return;
    };
    let attempt = attempt.to_owned();
    let teams = &mut s.bots.teams;
    if teams.selected_attempt.as_deref() != Some(&attempt) {
        teams.chat = None;
        teams.evidence = None;
    }
    teams.selected_attempt = Some(attempt.clone());
    teams.check_index = index;
    teams.diff = None;
    request(
        s,
        Pending::Evidence {
            id: attempt.clone(),
            before,
            index,
        },
        move |id| Request::BotTeamRunOpen {
            id,
            run_id: run_id.clone(),
            attempt_id: Some(attempt.clone()),
            before_seq: before,
            check_index: Some(index),
            diff: false,
        },
    );
}

pub(super) fn older_history(s: &mut State) {
    if let Some(attempt) = s.bots.teams.selected_attempt.clone() {
        let before = s
            .bots
            .teams
            .chat
            .as_ref()
            .and_then(|chat| chat.messages.first())
            .map(|msg| msg.seq);
        if before.is_some() {
            evidence(s, &attempt, before, 0);
        }
        return;
    }
    if s.bots.teams.pane != TeamPane::Work {
        return;
    }
    let Some(bot_id) = s.bots.teams.chat_bot.clone() else {
        return;
    };
    let Some(chat) = s.bots.teams.chat.as_ref() else {
        return;
    };
    let Some(before_seq) = chat.messages.first().map(|message| message.seq) else {
        return;
    };
    let chat_id = chat.chat_id.clone();
    state::call(s, state::PendingKind::History(chat_id.clone()), move |id| {
        Request::BotChatHistory {
            id,
            bot_id: bot_id.clone(),
            chat_id: chat_id.clone(),
            before_seq: Some(before_seq),
            limit: Some(100),
        }
    });
}

fn open_diff(s: &mut State) {
    let Some(detail) = s.bots.teams.detail.as_ref() else {
        return;
    };
    let Some(candidate) = &detail.run.candidate else {
        return;
    };
    let id = detail.run.id.clone();
    let sha = candidate.sha.clone();
    s.bots.teams.selected_attempt = None;
    request(
        s,
        Pending::Diff {
            id: id.clone(),
            sha,
        },
        move |request| Request::BotTeamRunOpen {
            id: request,
            run_id: id.clone(),
            attempt_id: None,
            before_seq: None,
            check_index: None,
            diff: true,
        },
    );
}

pub(super) fn event(s: &mut State, run_id: &str, revision: u64) {
    if !s.bots.teams.open {
        return;
    }
    if s.bots.teams.selected.as_deref() == Some(run_id)
        && s.bots
            .teams
            .detail
            .as_ref()
            .is_none_or(|d| d.run.revision < revision)
    {
        load_run(s, run_id);
    }
    team_chat::run_event(s, run_id);
    if !s
        .bots
        .pending
        .iter()
        .any(|(kind, _)| matches!(kind, state::PendingKind::Teams(Pending::List(None))))
    {
        load(s, None);
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value)
        .map_err(|_| "The daemon returned an unexpected Teams response.".into())
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    match &kind {
        Pending::Preset(kind) => {
            team_presets::reply(s, kind.clone(), response);
            return;
        }
        Pending::Chat(kind) => {
            team_chat::reply(s, kind.clone(), response);
            return;
        }
        Pending::Start(kind) => {
            team_chat_start::reply(s, kind.clone(), response);
            return;
        }
        _ => {}
    }
    if matches!(kind, Pending::Act) {
        s.bots.teams.pending = false;
    }
    let value = match response {
        Ok(value) => value,
        Err(error) => {
            let uncertain = matches!(
                error.code,
                app_core::error::Code::Disconnected | app_core::error::Code::Timeout
            );
            s.bots.teams.error = Some(error.message);
            if !uncertain && matches!(kind, Pending::Act) {
                s.bots.teams.submitted_action = None;
                if let Some(id) = s.bots.teams.selected.clone() {
                    load_run(s, &id);
                }
            }
            return;
        }
    };
    if let Err(error) = apply(s, kind, value) {
        s.bots.teams.error = Some(error);
    }
}

fn apply(s: &mut State, kind: Pending, value: Value) -> Result<(), String> {
    let teams = &mut s.bots.teams;
    let mut want_diff = false;
    match kind {
        Pending::List(before) => {
            let page: RunsPage = parse(value)?;
            if before.is_none() {
                teams.runs.clear();
            }
            for run in page.runs {
                if let Some(previous) = teams.runs.iter_mut().find(|known| known.id == run.id) {
                    if previous.revision <= run.revision {
                        *previous = run;
                    }
                } else {
                    teams.runs.push(run);
                }
            }
            teams.next = page.next;
        }
        Pending::Detail { id, diff } if teams.selected.as_ref() == Some(&id) => {
            let detail: BotTeamRunDetail = parse(value)?;
            if teams
                .detail
                .as_ref()
                .is_some_and(|d| d.run.revision > detail.run.revision)
            {
                return Ok(());
            }
            let latest = detail.attempts.last().map(|attempt| attempt.id.clone());
            if teams.diff.as_ref().is_some_and(|(sha, _, _)| {
                detail
                    .run
                    .candidate
                    .as_ref()
                    .is_none_or(|candidate| &candidate.sha != sha)
            }) {
                teams.diff = None;
            }
            let follow = teams.selected_attempt.as_ref().is_none_or(|id| {
                teams
                    .detail
                    .as_ref()
                    .and_then(|detail| detail.attempts.last())
                    .is_some_and(|last| &last.id == id)
            });
            let candidate = detail.run.candidate.is_some();
            teams.detail = Some(detail);
            want_diff = diff && candidate;
            let selected = if follow && teams.diff.is_none() {
                latest
            } else {
                teams.selected_attempt.clone()
            };
            if !want_diff && let Some(attempt) = selected {
                let index = if teams.selected_attempt.as_ref() == Some(&attempt) {
                    teams.check_index
                } else {
                    0
                };
                evidence(s, &attempt, None, index);
            }
        }
        Pending::Act => {
            let run: BotTeamRun = parse(value)?;
            teams.error = None;
            teams.answer = TextEdit::new("");
            teams.submitted_action = None;
            load_run(s, &run.id);
            load(s, None);
        }
        Pending::Evidence { id, before, index }
            if teams.selected_attempt.as_ref() == Some(&id) && teams.check_index == index =>
        {
            let mut evidence: TeamAttemptEvidence = parse(value)?;
            if let Some(history) = evidence.history.take() {
                let chat_id = evidence.attempt.chat_id.clone().unwrap_or_default();
                let known = teams.chat.as_mut().filter(|chat| chat.chat_id == chat_id);
                if let Some(chat) = known {
                    let mut by_seq = chat
                        .messages
                        .drain(..)
                        .map(|msg| (msg.seq, msg))
                        .collect::<HashMap<_, _>>();
                    by_seq.extend(history.messages.into_iter().map(|msg| (msg.seq, msg)));
                    chat.messages = by_seq.into_values().collect();
                    chat.messages.sort_by_key(|msg| msg.seq);
                    if before.is_some() {
                        chat.has_more = history.has_more;
                    }
                    if before.is_none() {
                        chat.permissions = evidence.permissions.clone();
                        chat.turn = evidence.turn.clone();
                    }
                } else {
                    teams.chat_bot = Some(evidence.attempt.bot_id.clone());
                    teams.chat = Some(state::ChatState {
                        permissions: evidence.permissions.clone(),
                        chat_id,
                        messages: history.messages,
                        turn: evidence.turn.clone(),
                        streaming: None,
                        has_more: history.has_more,
                        sending: false,
                        queued: false,
                        expanded: Default::default(),
                        full: Default::default(),
                    });
                }
            }
            teams.evidence = Some(evidence);
        }
        Pending::Diff { id, sha }
            if teams.selected.as_ref() == Some(&id)
                && teams.selected_attempt.is_none()
                && teams
                    .detail
                    .as_ref()
                    .and_then(|d| d.run.candidate.as_ref())
                    .is_some_and(|candidate| candidate.sha == sha) =>
        {
            if !value["label"].as_str().is_some_and(|label| {
                label
                    .rsplit_once("..")
                    .is_some_and(|(_, candidate)| candidate == sha)
            }) {
                return Err(
                    "The candidate changed while loading its diff. Refresh and review again."
                        .into(),
                );
            }
            teams.diff = Some((
                sha,
                value["patch"].as_str().unwrap_or_default().into(),
                value["truncated"].as_bool().unwrap_or(false),
            ));
        }
        _ => {}
    }
    if want_diff {
        open_diff(s);
    }
    Ok(())
}

pub(super) fn button(s: &State, label: &str, action: impl Fn(&mut State) + 'static) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .on_press(action)
        .build(&s.editor.kit)
}

pub(super) fn field(
    s: &State,
    key: &str,
    text: &TextEdit,
    placeholder: &str,
    lines: usize,
    get: impl Fn(&mut State) -> &mut TextEdit + 'static,
) -> El {
    rune_kit::TextArea::new(text)
        .placeholder(placeholder)
        .width(None)
        .auto_grow(lines, lines + 4)
        .on_edit(get)
        .build(&s.editor.kit)
        .key(key)
}

/// The Start sheet loads a project's branches here.
pub(crate) fn on_branches(s: &mut State, project: &str, result: &Result<ReplyData, String>) {
    team_chat_start::on_branches(s, project, result);
}

pub(super) fn view(s: &State, ink: &Ink) -> El {
    let mut layer = Vec::new();
    if let Some(overlay) = team_presets::overlay(s, ink, &mut layer) {
        let mut page = col()
            .key("team-overlay")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .padding(24.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(overlay);
        if let Some(error) = &s.bots.teams.error {
            page = page.child(theme::txt(error, T12, ink.danger).wrap());
        }
        return col()
            .key("team-view")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(page)
            .children(layer);
    }
    if let Some(form) = &s.bots.teams.form {
        return team_form::view(s, ink, form, &mut layer);
    }
    let mut page = col()
        .key("team-view")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full();
    if let Some(error) = &s.bots.teams.error {
        page = page.child(
            row()
                .w_full()
                .padding(8.0)
                .gap(8.0)
                .items_center()
                .child(
                    theme::txt(error, T12, ink.danger)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .child(
                    Button::new("Retry")
                        .variant(ButtonVariant::Ghost)
                        .icon(&theme::REFRESH)
                        .on_press(refresh)
                        .build(&s.editor.kit),
                ),
        );
    }
    if let Some(notice) = s.bots.teams.presets.notice() {
        page = page.child(theme::txt(notice, T12, ink.muted).w_full().padding(8.0));
    }
    let Some(team_id) = s.bots.teams.selected_team.clone() else {
        return page.child(empty_team(s, ink));
    };
    let Some(row) = s.bots.teams.presets.find(&team_id) else {
        return page.child(missing_team(s, ink));
    };
    page.child(
        col()
            .key("team-page")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(team_header(s, ink, &row.preset, row))
            .child(el().w_full().h(1.0).fill(ink.border))
            .child(team_chat::body(s, ink, &mut layer)),
    )
    .children(layer)
}

fn team_header(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    row_info: &team_presets::PresetRow,
) -> El {
    let members = super::list::team_members(preset);
    let name = |role: TeamRole, snapshot: &TeamRoleSnapshot| {
        if snapshot.bot_id.is_empty() || row_info.missing.contains(&role) {
            return None;
        }
        if !snapshot.name.is_empty() {
            return Some(snapshot.name.clone());
        }
        Some(
            members
                .iter()
                .find(|member| member.bot_id == snapshot.bot_id)
                .map_or_else(|| snapshot.bot_id.clone(), |member| member.name.clone()),
        )
    };
    // "Lead: Ana · QA: Bo · 3 members": an empty Dev or QA is left out (the
    // chip below says what is missing) rather than shown as a dash.
    let mut parts: Vec<String> = [
        ("Lead", TeamRole::Pm, &preset.roles.pm),
        ("Dev", TeamRole::Dev, &preset.roles.dev),
        ("QA", TeamRole::Qa, &preset.roles.qa),
    ]
    .into_iter()
    .filter_map(|(label, role, snapshot)| match name(role, snapshot) {
        Some(name) => Some(format!("{label}: {name}")),
        // Every team needs a lead, so its absence is said, not hidden.
        None if role == TeamRole::Pm => Some("No lead".to_owned()),
        None => None,
    })
    .collect();
    parts.push(super::list::member_count(members.len()));
    let line = parts.join(" · ");
    // A lead that starts its own workers doesn't need Dev and QA.
    let missing = !preset.lead_runs_workers
        && (preset.roles.dev.bot_id.is_empty()
            || preset.roles.qa.bot_id.is_empty()
            || row_info.missing.contains(&TeamRole::Dev)
            || row_info.missing.contains(&TeamRole::Qa));
    let edit = preset.clone();
    let mut header = col()
        .key("team-header")
        .w_full()
        .px(20.0)
        .pt(14.0)
        .pb(12.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(super::list::member_stack(ink, &members, 24.0, 14.0))
                        .child(theme::txt(&preset.name, T14M, ink.text).truncate()),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::new("New thread")
                                .variant(ButtonVariant::Outline)
                                .icon(&theme::PLUS)
                                .on_press(|s: &mut State| team_chat::new_thread(s))
                                .build(&s.editor.kit),
                        )
                        .child(
                            Button::new("Team settings")
                                .variant(ButtonVariant::Ghost)
                                .icon(&theme::SETTINGS)
                                .on_press(move |s: &mut State| team_form::open_edit(s, &edit))
                                .build(&s.editor.kit),
                        ),
                ),
        )
        .child(theme::txt(&line, T12, ink.muted));
    if missing {
        header = header.child(
            row().child(
                super::chip("Add Dev and QA to run code tasks", ink.warning)
                    .role("button")
                    .label("Add Dev and QA to run code tasks")
                    .hover(ink.text.alpha(0.06))
                    .press(ink.text.alpha(0.10))
                    .on_press(|s: &mut State| team_form::open_selected(s)),
            ),
        );
    }
    header
}

/// The team's tasks, with the existing run detail behind each row.
pub(super) fn history_view(s: &State, ink: &Ink) -> El {
    let teams = &s.bots.teams;
    let Some(team_id) = teams.selected_team.as_deref() else {
        return col().key("team-history").grow(1.0).min_h(0.0);
    };
    let runs: Vec<&BotTeamRun> = teams
        .runs
        .iter()
        .filter(|run| {
            run.preset
                .as_ref()
                .is_some_and(|preset| preset.id == team_id)
        })
        .collect();
    let mut list = col()
        .key("team-history")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(8.0)
        .padding(20.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(button(s, "Back to chat", back_to_thread))
                .child(theme::txt("Task history", T14M, ink.text)),
        );
    if runs.is_empty() {
        list = list
            .child(theme::txt("No tasks yet.", T14M, ink.text))
            .child(
                theme::txt("Tasks start from a team thread.", T12, ink.muted)
                    .w_full()
                    .wrap(),
            );
    } else {
        list = list.child(theme::txt("Tasks", T12M, ink.text));
        for run in runs {
            let id = run.id.clone();
            let project = project_name(s, &run.project_id);
            list = list.child(button(
                s,
                &format!("{project} · {}", status(run.status)),
                move |s| select_run(s, &id),
            ));
        }
    }
    if let Some(before) = teams.next {
        list = list.child(button(s, "Older tasks", move |s| load(s, Some(before))));
    }
    list
}

fn empty_team(s: &State, ink: &Ink) -> El {
    col()
        .key("team-empty")
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(theme::ic(&theme::USERS, 28.0, ink.muted))
        .child(theme::txt("Select a team", T14M, ink.text))
        .child(theme::txt(
            "Choose a team in the sidebar, or create one.",
            T12,
            ink.muted,
        ))
        .child(
            Button::new("New team")
                .variant(ButtonVariant::Submit)
                .icon(&theme::PLUS)
                .on_press(|s: &mut State| team_form::open_new(s))
                .build(&s.editor.kit),
        )
}

fn missing_team(s: &State, ink: &Ink) -> El {
    col()
        .key("team-missing")
        .grow(1.0)
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(theme::txt("This team is no longer here.", T14M, ink.text))
        .child(
            Button::new("Back to bots")
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut State| {
                    s.bots.teams.open = false;
                    s.bots.teams.selected_team = None;
                    s.bots.ensure_selection();
                })
                .build(&s.editor.kit),
        )
}

fn project_name<'a>(s: &'a State, project_id: &'a str) -> &'a str {
    s.editor
        .projects
        .iter()
        .find(|p| p.project.id == project_id)
        .map_or(project_id, |p| p.project.name.as_str())
}

fn status(status: TeamRunStatus) -> &'static str {
    match status {
        TeamRunStatus::Preparing => "Preparing",
        TeamRunStatus::Running => "Running",
        TeamRunStatus::NeedsYou => "Needs you",
        TeamRunStatus::Stopping => "Stopping",
        TeamRunStatus::Interrupted => "Interrupted",
        TeamRunStatus::ReadyForReview => "Ready for review",
        TeamRunStatus::Accepted => "Approved",
        TeamRunStatus::Cancelled => "Stopped",
    }
}

pub(super) fn detail_view(s: &State, ink: &Ink, detail: &BotTeamRunDetail) -> El {
    let run = &detail.run;
    let revision = run.revision;
    let teams = &s.bots.teams;
    let mut panel = col()
        .gap(9.0)
        .min_h(0.0)
        .grow(1.0)
        .w_full()
        .padding(20.0)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(button(s, "Back to thread", back_to_thread))
                .child(theme::txt(status(run.status), T14M, ink.text)),
        )
        .child(
            theme::txt(
                &format!(
                    "{} / {} at {}",
                    project_name(s, &run.project_id),
                    run.base_ref,
                    run.base_sha
                ),
                T11,
                ink.muted,
            )
            .wrap_anywhere(),
        )
        .child(theme::txt(&detail.brief, T12, ink.text).wrap());
    if let Some(note) = &run.note {
        panel = panel.child(theme::txt(note, T12, ink.muted).wrap());
    }
    if let Some(plan) = &detail.plan {
        panel = panel.child(
            theme::txt(
                &format!("Done means: {}", plan.criteria.join(" / ")),
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    if let Some(q) = &run.question {
        for question in &q.questions {
            panel = panel.child(theme::txt(question, T12M, ink.text).wrap());
        }
        let id = q.id.clone();
        let run_id = run.id.clone();
        let empty = teams.answer.text.trim().is_empty();
        let mut answer = Button::new("Answer PM")
            .variant(ButtonVariant::Submit)
            .disabled(teams.pending || empty)
            .on_press(move |s: &mut State| {
                act(
                    s,
                    &run_id,
                    revision,
                    TeamRunAction::Answer {
                        question_id: id.clone(),
                        text: s.bots.teams.answer.text.clone(),
                    },
                )
            });
        if teams.pending {
            answer = answer.help("Wait for the current task action to finish");
        } else if empty {
            answer = answer.help("Write an answer first");
        }
        panel = panel
            .child(field(
                s,
                "team-answer",
                &teams.answer,
                "Answer PM before Dev starts",
                2,
                |s| &mut s.bots.teams.answer,
            ))
            .child(answer.build(&s.editor.kit));
    }
    let mut actions = row().gap(8.0).flex_wrap();
    if run.can_continue && !teams.pending {
        let id = run.id.clone();
        actions = actions.child(button(s, "Continue", move |s| {
            act(s, &id, revision, TeamRunAction::Continue)
        }));
    }
    if matches!(
        run.status,
        TeamRunStatus::Preparing
            | TeamRunStatus::Running
            | TeamRunStatus::NeedsYou
            | TeamRunStatus::ReadyForReview
    ) && !teams.pending
    {
        let id = run.id.clone();
        actions = actions.child(button(s, "Stop task", move |s| {
            act(s, &id, revision, TeamRunAction::Stop)
        }));
    }
    if let Some(candidate) = &run.candidate {
        let sha = candidate.sha.clone();
        actions = actions.child(button(s, "Review diff", open_diff));
        let project = run.project_id.clone();
        let path = candidate.path.clone();
        actions = actions.child(
            Button::new("Open code")
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                    crate::editor::navigation::navigate(
                        s,
                        crate::editor::navigation::PendingNav::OpenProjectRunCheckout {
                            project_id: project.clone(),
                            checkout: path.clone().into(),
                        },
                        tx,
                    );
                })
                .build(&s.editor.kit),
        );
        if run.status == TeamRunStatus::ReadyForReview && !teams.pending {
            let id = run.id.clone();
            actions = actions.child(
                Button::new("Approve")
                    .variant(ButtonVariant::Submit)
                    .help("Records approval of this exact commit. Does not merge or push.")
                    .on_press(move |s: &mut State| {
                        act(s, &id, revision, TeamRunAction::Accept { sha: sha.clone() })
                    })
                    .build(&s.editor.kit),
            );
        }
        panel = panel.child(
            theme::txt(&format!("Candidate {}", candidate.sha), T11, ink.muted).wrap_anywhere(),
        );
    }
    let mut timeline = row().flex_wrap().gap(6.0);
    for (i, attempt) in detail.attempts.iter().enumerate() {
        let id = attempt.id.clone();
        let (stage, role) = match attempt.stage {
            TeamStage::Pm => ("PM", &run.roles.pm),
            TeamStage::Dev => ("Dev", &run.roles.dev),
            TeamStage::Checks => ("Checks", &run.roles.qa),
            TeamStage::Qa => ("QA", &run.roles.qa),
        };
        timeline = timeline.child(button(
            s,
            &format!(
                "{}. {stage} / {} ({})",
                i + 1,
                role.name,
                attempt.status.as_str()
            ),
            move |s| evidence(s, &id, None, 0),
        ));
    }
    panel = panel.child(actions).child(timeline);
    if let Some((_, patch, truncated)) = &teams.diff {
        return panel.child(
            col()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(theme::txt(
                    if *truncated {
                        "Pinned diff (truncated)"
                    } else {
                        "Pinned diff"
                    },
                    T12M,
                    ink.text,
                ))
                .child(theme::txt(patch, T11, ink.text).wrap_anywhere()),
        );
    }
    if let Some(evidence) = teams
        .evidence
        .as_ref()
        .filter(|e| teams.selected_attempt.as_ref() == Some(&e.attempt.id))
    {
        panel = panel.child(theme::txt(&evidence.attempt.path, T11, ink.muted).wrap_anywhere());
        if let Some(sha) = &evidence.attempt.sha {
            panel = panel.child(theme::txt(sha, T11, ink.muted).wrap_anywhere());
        }
        if let Some(check) = &evidence.check {
            let id = evidence.attempt.id.clone();
            let index = teams.check_index;
            let mut paging = row().gap(6.0);
            if index > 0 {
                let id = id.clone();
                paging = paging.child(button(s, "Previous check", move |s| {
                    self::evidence(s, &id, None, index - 1)
                }));
            }
            if evidence.more_checks {
                paging = paging.child(button(s, "Next check", move |s| {
                    self::evidence(s, &id, None, index + 1)
                }));
            }
            let command = serde_json::to_string(&check.command).unwrap_or_default();
            let outcome = serde_json::to_string(&check.outcome).unwrap_or_default();
            return panel.child(paging).child(
                col()
                    .gap(6.0)
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(
                        theme::txt(
                            &format!("Check {} / {command}\n{outcome}", index + 1),
                            T12M,
                            ink.text,
                        )
                        .wrap_anywhere(),
                    )
                    .child(theme::txt(
                        if check.truncated {
                            "Output (truncated)"
                        } else {
                            "Output"
                        },
                        T11,
                        ink.muted,
                    ))
                    .child(theme::txt(&check.stdout, T11, ink.text).wrap_anywhere())
                    .child(theme::txt("Standard error", T11, ink.muted))
                    .child(theme::txt(&check.stderr, T11, ink.text).wrap_anywhere()),
            );
        }
        if evidence.attempt.chat_id.is_some() {
            return panel.child(chat::transcript(s, ink, false));
        }
    }
    panel
}
