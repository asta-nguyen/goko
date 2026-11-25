//! Teams navigation and run controls. The daemon is authoritative for transitions.

use super::{chat, state, team_presets};
use app_core::error::BridgeError;
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::{El, ScrollSpec, Tx, col, row};
use rune_kit::{
    Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, SegmentedControl, TextArea,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

use crate::State;
use crate::editor::backend::{Job, ReplyData, Req};
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

#[derive(Clone, Debug)]
pub enum Pending {
    List(Option<i64>),
    Detail(String),
    Start,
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
}

#[derive(Default)]
pub struct TeamsState {
    pub open: bool,
    presets_view: bool,
    pub(super) presets: team_presets::PresetsState,
    runs: Vec<BotTeamRun>,
    next: Option<i64>,
    selected: Option<String>,
    detail: Option<BotTeamRunDetail>,
    form: Option<RunForm>,
    evidence: Option<TeamAttemptEvidence>,
    selected_attempt: Option<String>,
    pub(super) chat: Option<state::ChatState>,
    pub(super) chat_bot: Option<String>,
    check_index: u32,
    diff: Option<(String, String, bool)>,
    answer: TextEdit,
    pending: bool,
    submitted_action: Option<(String, String, u64, TeamRunAction)>,
    pub(super) error: Option<String>,
}

#[derive(Default)]
struct RunForm {
    preset: Option<TeamPreset>,
    roster: team_presets::RosterForm,
    project: Option<String>,
    base: Option<String>,
    refs: Vec<ComboboxOption>,
    project_picker: ComboboxState,
    base_picker: ComboboxState,
    task: TextEdit,
    checks: TextEdit,
    submitted: Option<BotTeamRunInput>,
}

#[derive(Deserialize)]
struct RunsPage {
    runs: Vec<BotTeamRun>,
    next: Option<i64>,
}

fn request(s: &mut State, kind: Pending, build: impl Fn(u64) -> Request + Send + 'static) {
    state::call(s, state::PendingKind::Teams(kind), build);
}

pub fn toggle(s: &mut State) {
    s.bots.teams.open = !s.bots.teams.open;
    if s.bots.teams.open {
        refresh(s);
    }
}

pub(super) fn refresh(s: &mut State) {
    team_presets::load(s, None);
    load(s, None);
    if let Some(id) = s.bots.teams.selected.clone() {
        load_run(s, &id);
    }
}

fn load(s: &mut State, before: Option<i64>) {
    request(s, Pending::List(before), move |id| {
        Request::BotTeamRunList { id, before }
    });
}

fn load_run(s: &mut State, run_id: &str) {
    let run_id = run_id.to_owned();
    request(s, Pending::Detail(run_id.clone()), move |id| {
        Request::BotTeamRunOpen {
            id,
            run_id: run_id.clone(),
            attempt_id: None,
            before_seq: None,
            check_index: None,
            diff: false,
        }
    });
}

fn select_run(s: &mut State, run_id: &str) {
    let teams = &mut s.bots.teams;
    teams.presets_view = false;
    teams.selected = Some(run_id.to_owned());
    teams.form = None;
    teams.detail = None;
    teams.evidence = None;
    teams.selected_attempt = None;
    teams.chat = None;
    teams.chat_bot = None;
    teams.diff = None;
    teams.answer = TextEdit::new("");
    load_run(s, run_id);
}

pub(super) fn begin(s: &mut State, preset: Option<TeamPreset>) {
    let teams = &mut s.bots.teams;
    teams.presets_view = false;
    teams.selected = None;
    teams.detail = None;
    teams.error = None;
    teams.form = Some(RunForm {
        preset,
        checks: TextEdit::new(r#"[{"program":"cargo","args":["test"]}]"#),
        ..RunForm::default()
    });
    s.editor.refresh_projects();
}

fn choose_project(s: &mut State, project: &str) {
    let Some(form) = s.bots.teams.form.as_mut() else {
        return;
    };
    form.project = Some(project.into());
    form.base = None;
    form.refs.clear();
    form.base_picker = ComboboxState::default();
    if !s.editor.backend.send(Job::project(Req::WorktreeBranches {
        project_id: project.into(),
    })) {
        s.bots.teams.error = Some("Could not load branches. Select the project again.".into());
    }
}

pub(crate) fn on_branches(s: &mut State, project: &str, result: &Result<ReplyData, String>) {
    let Some(form) = s
        .bots
        .teams
        .form
        .as_mut()
        .filter(|f| f.project.as_deref() == Some(project))
    else {
        return;
    };
    match result {
        Ok(ReplyData::WorktreeBranches(refs)) => {
            form.refs = refs
                .bases
                .iter()
                .map(|branch| {
                    let ns = if branch.kind == "local" {
                        "heads"
                    } else {
                        "remotes"
                    };
                    ComboboxOption::new(format!("refs/{ns}/{}", branch.name), &branch.name)
                })
                .collect();
        }
        Err(error) => s.bots.teams.error = Some(error.clone()),
        _ => {}
    }
}

fn submit(s: &mut State) {
    if s.bots.teams.pending {
        return;
    }
    let Some(form) = &mut s.bots.teams.form else {
        return;
    };
    let input = if let Some(input) = &form.submitted {
        input.clone()
    } else {
        let (Some(project_id), Some(base_ref)) = (form.project.clone(), form.base.clone()) else {
            return;
        };
        let team = if let Some(preset) = &form.preset {
            TeamSelection::Preset {
                preset_id: preset.id.clone(),
                revision: preset.revision,
            }
        } else if let Some(roles) = form.roster.roles() {
            TeamSelection::AdHoc {
                bots: TeamRoles {
                    pm: roles.pm.bot_id,
                    dev: roles.dev.bot_id,
                    qa: roles.qa.bot_id,
                },
            }
        } else {
            s.bots.teams.error = Some("Choose PM, Dev and QA.".into());
            return;
        };
        let checks = match serde_json::from_str::<Vec<TeamCheck>>(&form.checks.text) {
            Ok(checks) if !checks.is_empty() => checks,
            _ => {
                s.bots.teams.error = Some("Enter at least one check as JSON: [{\"program\":\"cargo\",\"args\":[\"test\"]}].".into());
                return;
            }
        };
        if form.task.text.trim().is_empty() {
            return;
        }
        BotTeamRunInput {
            request_id: uuid::Uuid::new_v4().to_string(),
            project_id,
            base_ref,
            team,
            brief: form.task.text.clone(),
            checks,
            thread_id: None,
        }
    };
    form.submitted = Some(input.clone());
    s.bots.teams.pending = true;
    request(s, Pending::Start, move |id| Request::BotTeamRunStart {
        id,
        input: input.clone(),
    });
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
    }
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
    if let Pending::Preset(kind) = kind {
        team_presets::reply(s, kind, response);
        return;
    }
    if matches!(kind, Pending::Start | Pending::Act) {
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
            if !uncertain {
                if matches!(kind, Pending::Start)
                    && let Some(form) = &mut s.bots.teams.form
                {
                    form.submitted = None;
                }
                if matches!(kind, Pending::Act) {
                    s.bots.teams.submitted_action = None;
                    if let Some(id) = s.bots.teams.selected.clone() {
                        load_run(s, &id);
                    }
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
        Pending::Detail(id) if teams.selected.as_ref() == Some(&id) => {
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
            teams.detail = Some(detail);
            let selected = if follow && teams.diff.is_none() {
                latest
            } else {
                teams.selected_attempt.clone()
            };
            if let Some(attempt) = selected {
                let index = if teams.selected_attempt.as_ref() == Some(&attempt) {
                    teams.check_index
                } else {
                    0
                };
                evidence(s, &attempt, None, index);
            }
        }
        Pending::Start | Pending::Act => {
            let run: BotTeamRun = parse(value)?;
            let start = matches!(kind, Pending::Start);
            teams.error = None;
            teams.answer = TextEdit::new("");
            teams.submitted_action = None;
            if start {
                select_run(s, &run.id);
            } else {
                load_run(s, &run.id);
            }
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
    TextArea::new(text)
        .placeholder(placeholder)
        .width(None)
        .auto_grow(lines, lines + 4)
        .on_edit(get)
        .build(&s.editor.kit)
        .key(key)
}

pub(super) fn view(s: &State, ink: &Ink) -> El {
    let teams = &s.bots.teams;
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .grow(1.0)
        .gap(12.0)
        .padding(16.0)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .wrap()
                .child(theme::txt("Teams", T14M, ink.text).grow(1.0))
                .child(
                    SegmentedControl::new(
                        &["Runs", "Presets"],
                        Some(usize::from(teams.presets_view)),
                    )
                    .label("Teams view")
                    .width(Some(168.0))
                    .on_pick(|s: &mut State, index, _| {
                        s.bots.teams.presets_view = index == 1;
                        if s.bots.teams.presets_view {
                            team_presets::load(s, None);
                        } else {
                            load(s, None);
                        }
                    })
                    .build(&s.editor.kit),
                )
                .child(
                    Button::new("Refresh")
                        .icon(&theme::REFRESH)
                        .variant(ButtonVariant::Outline)
                        .on_press(refresh)
                        .build(&s.editor.kit),
                ),
        );
    if let Some(error) = &teams.error {
        body = body.child(theme::txt(error, T12, ink.danger).wrap());
    }
    body.child(if teams.presets_view {
        team_presets::view(s, ink)
    } else if let Some(form) = &teams.form {
        form_view(s, ink, form)
    } else if let Some(detail) = &teams.detail {
        detail_view(s, ink, detail)
    } else {
        run_list(s, ink)
    })
}

fn run_list(s: &State, ink: &Ink) -> El {
    let teams = &s.bots.teams;
    let mut list = col().gap(8.0).child(
        row().child(
            Button::new("New team run")
                .icon(&theme::PLUS)
                .variant(ButtonVariant::Submit)
                .on_press(|s| begin(s, None))
                .build(&s.editor.kit),
        ),
    );
    if teams.runs.is_empty() {
        list = list.child(
            theme::txt(
                "No team runs yet. Choose a preset or start with three local bots.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    for run in &teams.runs {
        let id = run.id.clone();
        let name = run
            .preset
            .as_ref()
            .map_or("Ad hoc team", |preset| preset.name.as_str());
        let project = project_name(s, &run.project_id);
        list = list.child(button(
            s,
            &format!("{name} / {project} - {}", status(run.status)),
            move |s| select_run(s, &id),
        ));
    }
    if let Some(before) = teams.next {
        list = list.child(button(s, "Older runs", move |s| load(s, Some(before))));
    }
    list.grow(1.0).min_h(0.0).scroll(ScrollSpec {
        stick_bottom: false,
    })
}

fn project_name<'a>(s: &'a State, project_id: &'a str) -> &'a str {
    s.editor
        .projects
        .iter()
        .find(|p| p.project.id == project_id)
        .map_or(project_id, |p| p.project.name.as_str())
}

fn form_view(s: &State, ink: &Ink, form: &RunForm) -> El {
    let mut layer = Vec::new();
    let kit = &s.editor.kit;
    let projects: Vec<_> = s
        .editor
        .projects
        .iter()
        .filter(|p| !p.missing)
        .map(|p| ComboboxOption::new(&p.project.id, &p.project.name))
        .collect();
    let mut content = col().gap(10.0).w_full()
        .child(theme::txt("Start a team run", T14M, ink.text))
        .child(theme::txt("Checks run candidate code on this machine. Only run against trusted projects. Worktrees are not sandboxes.", T12, ink.warning).wrap());
    if form.submitted.is_none() {
        content = content.child(if let Some(preset) = &form.preset {
            theme::txt(
                &format!(
                    "{}: {} / {} / {}",
                    preset.name, preset.roles.pm.name, preset.roles.dev.name, preset.roles.qa.name
                ),
                T12M,
                ink.text,
            )
            .wrap()
        } else {
            team_presets::roster_view(
                s,
                ink,
                &form.roster,
                |s| &mut s.bots.teams.form.as_mut().unwrap().roster,
                &mut layer,
            )
        });
        if form.preset.is_none()
            && let Some(roles) = form.roster.roles()
        {
            content = content.child(button(s, "Save as preset", move |s| {
                s.bots.teams.presets_view = true;
                team_presets::from_roster(s, &roles);
            }));
        }
        content = content
            .child(
                Combobox::new(
                    "team-project",
                    &form.project_picker,
                    &projects,
                    |s: &mut State| &mut s.bots.teams.form.as_mut().unwrap().project_picker,
                )
                .label("Project")
                .current(form.project.as_deref())
                .width(340.0)
                .on_choose(|s: &mut State, id: &str, _tx: &mut Tx| choose_project(s, id))
                .build(kit, &mut layer),
            )
            .child(
                Combobox::new(
                    "team-base",
                    &form.base_picker,
                    &form.refs,
                    |s: &mut State| &mut s.bots.teams.form.as_mut().unwrap().base_picker,
                )
                .label("Base branch")
                .current(form.base.as_deref())
                .width(340.0)
                .on_choose(|s: &mut State, id: &str, _tx: &mut Tx| {
                    s.bots.teams.form.as_mut().unwrap().base = Some(id.into())
                })
                .build(kit, &mut layer),
            )
            .child(theme::txt("Task and acceptance criteria", T12M, ink.text))
            .child(field(
                s,
                "team-brief",
                &form.task,
                "What should change? What must be true when it is done?",
                3,
                |s| &mut s.bots.teams.form.as_mut().unwrap().task,
            ))
            .child(theme::txt("Approved checks (argv JSON)", T12M, ink.text))
            .child(field(
                s,
                "team-checks",
                &form.checks,
                r#"[{"program":"cargo","args":["test"]}]"#,
                2,
                |s| &mut s.bots.teams.form.as_mut().unwrap().checks,
            ));
    }
    content = content.child(
        row()
            .gap(8.0)
            .child(
                Button::new(if form.submitted.is_some() {
                    "Retry start"
                } else {
                    "Run team and approved checks"
                })
                .variant(ButtonVariant::Submit)
                .disabled(
                    s.bots.teams.pending
                        || form.project.is_none()
                        || form.base.is_none()
                        || form.task.text.trim().is_empty(),
                )
                .on_press(submit)
                .build(kit),
            )
            .child(
                Button::new("Back")
                    .disabled(s.bots.teams.pending)
                    .on_press(|s: &mut State| s.bots.teams.form = None)
                    .build(kit),
            ),
    );
    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(content)
        .children(layer)
}

fn status(status: TeamRunStatus) -> &'static str {
    match status {
        TeamRunStatus::Preparing => "Preparing",
        TeamRunStatus::Running => "Running",
        TeamRunStatus::NeedsYou => "Needs you",
        TeamRunStatus::Stopping => "Stopping",
        TeamRunStatus::Interrupted => "Interrupted",
        TeamRunStatus::ReadyForReview => "Ready for review",
        TeamRunStatus::Accepted => "Accepted",
        TeamRunStatus::Cancelled => "Stopped",
    }
}

fn detail_view(s: &State, ink: &Ink, detail: &BotTeamRunDetail) -> El {
    let run = &detail.run;
    let revision = run.revision;
    let teams = &s.bots.teams;
    let mut panel = col()
        .gap(9.0)
        .min_h(0.0)
        .grow(1.0)
        .w_full()
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(button(s, "All runs", |s| {
                    s.bots.teams.selected = None;
                    s.bots.teams.detail = None;
                    load(s, None);
                }))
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
        panel = panel
            .child(field(
                s,
                "team-answer",
                &teams.answer,
                "Answer PM before Dev starts",
                2,
                |s| &mut s.bots.teams.answer,
            ))
            .child(
                Button::new("Answer PM")
                    .variant(ButtonVariant::Submit)
                    .disabled(teams.pending || teams.answer.text.trim().is_empty())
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
                    })
                    .build(&s.editor.kit),
            );
    }
    let mut actions = row().gap(8.0).wrap();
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
        actions = actions.child(button(s, "Stop run", move |s| {
            act(s, &id, revision, TeamRunAction::Stop)
        }));
    }
    if let Some(candidate) = &run.candidate {
        let sha = candidate.sha.clone();
        actions = actions.child(button(s, "Review diff", open_diff));
        let project = run.project_id.clone();
        let path = candidate.path.clone();
        actions = actions.child(
            Button::new("Open Dev worktree")
                .on_press_tx(move |s, tx| {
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
            actions = actions.child(button(s, "Accept verified SHA", move |s| {
                act(s, &id, revision, TeamRunAction::Accept { sha: sha.clone() })
            }));
        }
        panel = panel.child(
            theme::txt(&format!("Candidate {}", candidate.sha), T11, ink.muted).wrap_anywhere(),
        );
    }
    let mut timeline = row().wrap().gap(6.0);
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
