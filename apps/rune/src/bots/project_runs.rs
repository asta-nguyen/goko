//! Owner-started project runs, separate from the bot's Home chat.

use app_core::error::{BridgeError, Code};
use protocol::bot::{
    BotProjectRun, BotProjectRunDetail, BotProjectRunInput, BotProjectRunStatus as Status,
    PermissionMode, TurnStatus,
};
use protocol::message::Request;
use rune::{El, ScrollSpec, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Combobox, ComboboxOption, ComboboxState, TextArea};
use serde_json::Value;

use super::state::{self, ChatState, PendingKind};
use crate::State;
use crate::editor::backend::{Job, ReplyData, Req};
use crate::theme::{self, Ink, T11, T12, T12M, T14M};

#[derive(Default)]
pub struct ProjectRunsState {
    runs: Vec<BotProjectRun>,
    selected: Option<String>,
    pub(super) chat: Option<ChatState>,
    form: Option<Form>,
    error: Option<String>,
}

#[derive(Default)]
struct Form {
    project: Option<String>,
    base: Option<String>,
    projects_picker: ComboboxState,
    branches_picker: ComboboxState,
    refs: Option<Vec<ComboboxOption>>,
    brief: rune::edit::TextEdit,
    done_means: rune::edit::TextEdit,
    submitted: Option<BotProjectRunInput>,
    pending: bool,
}

impl ProjectRunsState {
    pub(super) fn select_other_bot(&mut self) {
        *self = Self::default();
    }

    pub(super) fn has_runs(&self) -> bool {
        !self.runs.is_empty()
    }

    pub(super) fn active(&self) -> bool {
        self.runs.iter().any(|run| run.status.active())
    }

    fn put(&mut self, run: BotProjectRun) {
        if let Some(known) = self.runs.iter_mut().find(|known| known.id == run.id) {
            // An event can arrive before the older start/list snapshot.
            if known.status.active() && run.status != Status::Preparing {
                *known = run;
            }
        } else {
            self.runs.insert(0, run);
        }
    }
}

pub(super) fn refresh(s: &mut State) {
    refresh_list(s);
    if !s.daemon.supports_project_runs() {
        return;
    }
    s.editor.refresh_projects();
    if s.bots.project_runs.form.is_none()
        && let Some(run_id) = s.bots.project_runs.selected.clone()
    {
        open(s, run_id);
    }
}

pub(super) fn refresh_list(s: &mut State) {
    if !s.daemon.supports_project_runs() {
        return;
    }
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    state::call(s, PendingKind::ProjectRunList(bot_id.clone()), move |id| {
        Request::BotProjectRunList {
            id,
            bot_id: bot_id.clone(),
        }
    });
}

fn open(s: &mut State, run_id: String) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    let panel = &mut s.bots.project_runs;
    if panel.selected.as_ref() != Some(&run_id) {
        panel.chat = None;
    }
    panel.selected = Some(run_id.clone());
    panel.form = None;
    panel.error = None;
    state::call(s, PendingKind::ProjectRunOpen(run_id.clone()), move |id| {
        Request::BotProjectRunOpen {
            id,
            bot_id: bot_id.clone(),
            run_id: run_id.clone(),
        }
    });
}

fn new_form(s: &mut State) {
    s.bots.project_runs.error = None;
    s.bots.project_runs.form = Some(Form::default());
    s.editor.refresh_projects();
}

fn pick_project(s: &mut State, project: &str) {
    let Some(form) = s
        .bots
        .project_runs
        .form
        .as_mut()
        .filter(|form| form.submitted.is_none())
    else {
        return;
    };
    form.project = Some(project.to_owned());
    form.base = None;
    form.refs = None;
    form.branches_picker = ComboboxState::default();
    s.bots.project_runs.error = None;
    if !s.editor.backend.send(Job::project(Req::WorktreeBranches {
        project_id: project.to_owned(),
    })) {
        s.bots.project_runs.error =
            Some("Could not load branches. Select the project again.".into());
    }
}

pub(crate) fn on_branches(s: &mut State, project_id: &str, result: &Result<ReplyData, String>) {
    let Some(form) = s
        .bots
        .project_runs
        .form
        .as_mut()
        .filter(|form| form.project.as_deref() == Some(project_id))
    else {
        return;
    };
    match result {
        Ok(ReplyData::WorktreeBranches(branches)) => {
            form.refs = Some(
                branches
                    .bases
                    .iter()
                    .map(|reference| {
                        let namespace = if reference.kind == "local" {
                            "heads"
                        } else {
                            "remotes"
                        };
                        let mut choice = ComboboxOption::new(
                            format!("refs/{namespace}/{}", reference.name),
                            &reference.name,
                        );
                        choice.detail = if namespace == "heads" {
                            "Local branch".into()
                        } else {
                            "Remote-tracking branch".into()
                        };
                        choice
                    })
                    .collect(),
            );
        }
        Err(error) => s.bots.project_runs.error = Some(error.clone()),
        _ => {}
    }
}

fn submit(s: &mut State) {
    let (Some(bot_id), Some(form)) = (s.bots.selected.clone(), s.bots.project_runs.form.as_mut())
    else {
        return;
    };
    if form.pending {
        return;
    }
    let Some(input) = form.submitted.clone().or_else(|| {
        Some(BotProjectRunInput {
            request_id: uuid::Uuid::new_v4().to_string(),
            bot_id,
            project_id: form.project.clone()?,
            base_ref: form.base.clone()?,
            brief: form.brief.text.trim().to_owned(),
            done_means: form.done_means.text.trim().to_owned(),
        })
    }) else {
        return;
    };
    if input.brief.is_empty() || input.done_means.is_empty() {
        return;
    }
    form.submitted = Some(input.clone());
    form.pending = true;
    s.bots.project_runs.error = None;
    state::call(
        s,
        PendingKind::ProjectRunStart(input.request_id.clone()),
        move |id| Request::BotProjectRunStart {
            id,
            input: input.clone(),
        },
    );
}

pub(super) fn apply_reply(s: &mut State, kind: PendingKind, result: Result<Value, BridgeError>) {
    let panel = &mut s.bots.project_runs;
    match kind {
        PendingKind::ProjectRunStart(id) => {
            let Some(form) = panel.form.as_mut().filter(|form| {
                form.submitted
                    .as_ref()
                    .is_some_and(|input| input.request_id == id)
            }) else {
                return;
            };
            form.pending = false;
            match result {
                Ok(value) => match serde_json::from_value::<BotProjectRun>(value) {
                    Ok(run) => {
                        panel.put(run);
                        open(s, id);
                    }
                    Err(_) => {
                        panel.error = Some(
                            "Could not read the run receipt. Retry this request to recover it."
                                .into(),
                        )
                    }
                },
                Err(error) => {
                    if matches!(error.code, Code::Daemon(code) if code != protocol::message::ErrorCode::Internal)
                    {
                        form.submitted = None;
                    }
                    panel.error = Some(error.message);
                }
            }
        }
        PendingKind::ProjectRunList(bot_id) if s.bots.selected.as_deref() == Some(&bot_id) => {
            match result {
                Ok(value) => {
                    match serde_json::from_value::<Vec<BotProjectRun>>(value["runs"].clone()) {
                        Ok(mut runs) => {
                            runs.reverse();
                            for run in runs {
                                panel.put(run);
                            }
                        }
                        Err(_) => panel.error = Some("Could not read project runs.".into()),
                    }
                }
                Err(error) => panel.error = Some(error.message),
            }
        }
        PendingKind::ProjectRunOpen(id) if panel.selected.as_deref() == Some(&id) => match result {
            Ok(value) => match serde_json::from_value::<BotProjectRunDetail>(value) {
                Ok(detail) if s.bots.selected.as_deref() == Some(&detail.run.bot_id) => {
                    let mut chat = ChatState::new(&detail.chat);
                    if chat.turn.is_none() {
                        chat.permissions.clear();
                    }
                    if let Some(previous) = panel.chat.take() {
                        chat.expanded = previous.expanded;
                        chat.full = previous.full;
                        if chat.turn.as_ref().is_some_and(|turn| {
                            matches!(
                                turn.status,
                                TurnStatus::Running | TurnStatus::WaitingPermission
                            )
                        }) {
                            chat.streaming = previous.streaming;
                        }
                    }
                    panel.chat = Some(chat);
                    let project = detail.run.project_id.clone();
                    panel.put(detail.run);
                    s.editor.request_worktrees(&project);
                }
                Ok(_) => {}
                Err(_) => panel.error = Some("Could not read this project run.".into()),
            },
            Err(error) => panel.error = Some(error.message),
        },
        _ => {}
    }
}

pub(super) fn apply_event(s: &mut State, run: BotProjectRun) {
    if s.bots.selected.as_deref() != Some(&run.bot_id) {
        return;
    }
    let panel = &mut s.bots.project_runs;
    let selected = panel.selected.as_ref() == Some(&run.id);
    let submitting = panel.form.as_ref().is_some_and(|form| {
        form.submitted
            .as_ref()
            .is_some_and(|input| input.request_id == run.id)
    });
    let refresh = selected && !run.status.active() || submitting && !run.status.active();
    let id = run.id.clone();
    panel.put(run);
    if refresh && s.bots.tab == state::BotTab::ProjectRuns && (panel.form.is_none() || submitting) {
        open(s, id);
    }
}

fn status(status: Status) -> &'static str {
    match status {
        Status::Preparing => "Preparing",
        Status::Running => "Running",
        Status::ReadyForReview => "Ready for review",
        Status::Failed => "Failed",
        Status::Cancelled => "Cancelled",
        Status::Interrupted => "Interrupted",
    }
}

fn project_name<'a>(s: &'a State, run: &'a BotProjectRun) -> &'a str {
    s.editor
        .projects
        .iter()
        .find(|p| p.project.id == run.project_id)
        .map_or("Unregistered project", |p| p.project.name.as_str())
}

fn checkout_available(s: &State, run: &BotProjectRun) -> bool {
    !run.status.active()
        && s.editor
            .projects
            .iter()
            .any(|project| project.project.id == run.project_id && !project.missing)
        && s.editor
            .sidebar_worktrees
            .get(&run.project_id)
            .filter(|entry| !entry.loading && entry.error.is_none())
            .and_then(|entry| entry.list.as_ref())
            .is_some_and(|list| {
                list.worktrees
                    .iter()
                    .any(|item| !item.is_root && !item.missing && item.path == run.path)
            })
        && std::path::Path::new(&run.path).is_dir()
}

pub(super) fn view(s: &State, ink: &Ink) -> El {
    let panel = &s.bots.project_runs;
    let can_start = !panel.active()
        && s.bots
            .selected_entry()
            .is_some_and(|entry| !entry.bot.paused);
    let mut page = col().key("bot-project-runs").grow(1.0).min_h(0.0).w_full();
    if let Some(error) = panel.error.as_ref().or(s.bots.error.as_ref()) {
        page = page.child(theme::txt(error, T12, ink.danger).wrap_anywhere().px(16.0));
    }
    if let Some(form) = &panel.form {
        return page.child(form_view(s, ink, form));
    }
    let kit = &s.editor.kit;
    if let Some(run) = panel
        .runs
        .iter()
        .find(|run| panel.selected.as_ref() == Some(&run.id))
    {
        let available = checkout_available(s, run);
        let active = panel
            .chat
            .as_ref()
            .and_then(|chat| chat.turn.as_ref())
            .is_some_and(|turn| {
                matches!(
                    turn.status,
                    TurnStatus::Running | TurnStatus::WaitingPermission
                )
            });
        let mut actions = row()
            .gap(6.0)
            .flex_wrap()
            .child(
                Button::new("All runs")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut State| {
                        s.bots.project_runs.selected = None;
                        s.bots.project_runs.chat = None;
                        s.bots.project_runs.error = None;
                    })
                    .build(kit),
            )
            .child(
                Button::new("Open worktree")
                    .disabled(!available)
                    .on_press_tx({
                        let run = run.clone();
                        move |s: &mut State, tx: &mut Tx| {
                            if !checkout_available(s, &run) {
                                s.bots.project_runs.error =
                                    Some("The saved checkout is no longer available.".into());
                                return;
                            }
                            crate::editor::navigation::navigate(
                                s,
                                crate::editor::navigation::PendingNav::OpenProjectRunCheckout {
                                    project_id: run.project_id.clone(),
                                    checkout: run.path.clone().into(),
                                },
                                tx,
                            );
                        }
                    })
                    .build(kit),
            );
        if active {
            actions = actions.child(
                Button::new("Stop")
                    .variant(ButtonVariant::Outline)
                    .on_press(state::cancel_turn)
                    .build(kit),
            );
        }
        let mut info = col()
            .w_full()
            .px(20.0)
            .py(12.0)
            .gap(6.0)
            .child(actions)
            .child(theme::txt(
                &format!("{}  /  {}", project_name(s, run), status(run.status)),
                T14M,
                ink.text,
            ))
            .child(
                theme::txt(
                    &format!("Base: {} ({})", run.base_ref, run.base_sha),
                    T11,
                    ink.muted,
                )
                .wrap_anywhere(),
            )
            .child(
                theme::txt(&format!("{}  /  {}", run.branch, run.path), T11, ink.muted)
                    .wrap_anywhere(),
            );
        if !run.status.active() && !available {
            info = info.child(theme::txt(
                "Checkout unavailable or not yet verified.",
                T11,
                ink.muted,
            ));
        }
        if let Some(error) = &run.error {
            info = info.child(theme::txt(error, T12, ink.danger).wrap_anywhere());
        }
        return page
            .child(info)
            .child(super::chat::transcript(s, ink, false));
    }
    let mut rows = col().w_full().gap(6.0);
    for run in &panel.runs {
        let id = run.id.clone();
        rows = rows.child(
            Button::new(format!(
                "{} / {} / {}",
                project_name(s, run),
                run.branch,
                status(run.status)
            ))
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut State| open(s, id.clone()))
            .build(kit),
        );
    }
    if panel.runs.is_empty() {
        rows = rows.child(
            theme::txt(
                "No project runs yet. Give this bot a task in a Git worktree.",
                T12,
                ink.muted,
            )
            .wrap(),
        );
    }
    page.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(20.0)
            .py(16.0)
            .gap(14.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                row()
                    .gap(10.0)
                    .items_center()
                    .flex_wrap()
                    .child(theme::txt("Project runs", T14M, ink.text))
                    .child(
                        Button::new("Run on project")
                            .icon(&theme::PLUS)
                            .variant(ButtonVariant::Submit)
                            .disabled(!can_start)
                            .on_press(new_form)
                            .build(kit),
                    ),
            )
            .child(rows),
    )
}

fn form_view(s: &State, ink: &Ink, form: &Form) -> El {
    let kit = &s.editor.kit;
    let locked = form.submitted.is_some();
    let projects: Vec<_> = s
        .editor
        .projects
        .iter()
        .filter(|p| !p.missing)
        .map(|p| {
            let mut choice = ComboboxOption::new(&p.project.id, &p.project.name);
            choice.detail = p.project.root.clone();
            choice
        })
        .collect();
    let refs = form.refs.as_deref().unwrap_or_default();
    let permission = s
        .bots
        .selected_entry()
        .map(|entry| entry.bot.permission_mode)
        .unwrap_or(PermissionMode::Ask);
    let permission = if permission == PermissionMode::FullAccess {
        "Ask; if the agent cannot ask, the run is refused."
    } else {
        permission.as_str()
    };
    let mut layer = Vec::new();
    let mut details = col().key("bot-project-run-form").px(20.0).py(16.0).gap(12.0).w_full().min_h(0.0).grow(1.0).scroll(ScrollSpec { stick_bottom: false })
        .child(theme::txt("Run on project", T14M, ink.text))
        .child(theme::txt("Goko creates a fresh worktree from the selected branch. It does not copy environment files. A worktree is not a sandbox.", T12, ink.muted).wrap())
        .child(theme::txt(&format!("Permissions: {permission}"), T12M, ink.text));
    if locked {
        if let Some(input) = &form.submitted {
            let name = projects
                .iter()
                .find(|p| p.id == input.project_id)
                .map_or(input.project_id.as_str(), |p| p.label.as_str());
            details = details
                .child(theme::txt(
                    &format!("{name} / {}", input.base_ref),
                    T12M,
                    ink.text,
                ))
                .child(theme::txt(&input.brief, T12, ink.text).wrap_anywhere())
                .child(
                    theme::txt(&format!("Done means: {}", input.done_means), T12, ink.muted)
                        .wrap_anywhere(),
                );
        }
    } else {
        details = details
            .child(
                Combobox::new(
                    "bot-run-project",
                    &form.projects_picker,
                    &projects,
                    |s: &mut State| &mut s.bots.project_runs.form.as_mut().unwrap().projects_picker,
                )
                .label("Project")
                .placeholder("Choose a project")
                .current(form.project.as_deref())
                .width(360.0)
                .on_choose(|s: &mut State, id: &str, _: &mut Tx| pick_project(s, id))
                .build(kit, &mut layer),
            )
            .child(
                Combobox::new(
                    "bot-run-base",
                    &form.branches_picker,
                    refs,
                    |s: &mut State| &mut s.bots.project_runs.form.as_mut().unwrap().branches_picker,
                )
                .label("Base branch")
                .placeholder("Choose a base branch")
                .current(form.base.as_deref())
                .width(360.0)
                .on_choose(|s: &mut State, id: &str, _: &mut Tx| {
                    s.bots.project_runs.form.as_mut().unwrap().base = Some(id.to_owned())
                })
                .build(kit, &mut layer),
            );
        if form.refs.as_ref().is_some_and(Vec::is_empty) {
            details = details.child(theme::txt(
                "This project has no usable Git branches.",
                T12,
                ink.muted,
            ));
        }
        details = details
            .child(theme::txt("Task", T12M, ink.text))
            .child(
                TextArea::new(&form.brief)
                    .placeholder("What should the bot change?")
                    .width(None)
                    .auto_grow(3, 7)
                    .on_edit(|s: &mut State| &mut s.bots.project_runs.form.as_mut().unwrap().brief)
                    .build(kit),
            )
            .child(theme::txt("Done means", T12M, ink.text))
            .child(
                TextArea::new(&form.done_means)
                    .placeholder("What must be true for this to be ready for review?")
                    .width(None)
                    .auto_grow(2, 5)
                    .on_edit(|s: &mut State| {
                        &mut s.bots.project_runs.form.as_mut().unwrap().done_means
                    })
                    .build(kit),
            );
    }
    let incomplete = form.project.is_none()
        || form.base.is_none()
        || form.brief.text.trim().is_empty()
        || form.done_means.text.trim().is_empty();
    let details = details.child(
        row()
            .gap(6.0)
            .child(
                Button::new(if form.pending {
                    "Submitting..."
                } else if locked {
                    "Retry same request"
                } else {
                    "Run"
                })
                .disabled(form.pending || incomplete)
                .variant(ButtonVariant::Submit)
                .on_press(submit)
                .build(kit),
            )
            .child(
                Button::new("Back")
                    .disabled(form.pending)
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut State| {
                        s.bots.project_runs.form = None;
                        s.bots.project_runs.error = None;
                    })
                    .build(kit),
            ),
    );
    rune_kit::root(details, layer).grow(1.0).min_h(0.0).w_full()
}
