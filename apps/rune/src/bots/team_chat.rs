//! The team page body: threads beside the chat, the posts and task cards, the
//! composer, and the worker transcript a running turn opens.

use std::collections::{HashMap, HashSet};

use app_core::error::{BridgeError, Code};
use protocol::bot::{BotChatHistory, BotMessage, BotPermission, TurnStatus};
use protocol::message::Request;
use protocol::team::*;
use rune::edit::TextEdit;
use rune::{El, ScrollSpec, Tx, col, el, row};
use rune_kit::{Button, ButtonVariant, TextArea};
use serde::Deserialize;
use serde_json::Value;

use super::chat;
use super::state::{self, PendingKind};
use super::team_runs::{self, Pending as RunsPending, TeamPane};
use crate::State;
use crate::theme::{self, Ink, T11, T11M, T12, T12M, T14M};

mod workers;

/// The thread column's width.
pub(super) const THREADS_WIDTH: f32 = 220.0;
/// A thread row's height.
const THREAD_ROW: f32 = 44.0;
/// The composer shows at most this many member chips before "+N".
const CHIPS: usize = 6;

#[derive(Clone, Debug)]
pub(crate) enum Pending {
    Threads {
        team_id: String,
        before: Option<i64>,
    },
    Thread {
        thread_id: String,
        before: Option<i64>,
    },
    Post {
        message_id: String,
    },
    Stop,
    Worker {
        chat_id: String,
    },
    WorkHistory {
        chat_id: String,
    },
    RunDetail {
        run_id: String,
        revision: u64,
    },
    RunPermissions {
        chat_id: String,
        attempt_id: String,
    },
    Act {
        run_id: String,
        clear_draft: bool,
    },
    WorkerAct {
        worker_id: String,
    },
    Gate {
        gate_id: String,
    },
    WorkerDiff {
        worker_id: String,
    },
    WorkerPermissions {
        chat_id: String,
    },
    ProjectPreview {
        request: uuid::Uuid,
    },
    ProjectSkills {
        request: uuid::Uuid,
    },
}

/// A worker's base..HEAD diff, opened from its card.
pub(crate) struct WorkerDiff {
    pub(crate) label: String,
    pub(crate) sha: String,
    pub(crate) text: String,
}

#[derive(Deserialize)]
struct ThreadsPage {
    #[serde(default)]
    threads: Vec<TeamThread>,
    #[serde(default)]
    next: Option<i64>,
}

#[derive(Deserialize)]
struct PostReply {
    thread: TeamThread,
}

struct Worker {
    bot_id: String,
    chat_id: String,
    messages: Vec<BotMessage>,
    has_more: bool,
    permissions: Vec<BotPermission>,
    closed: HashSet<String>,
    loaded: bool,
}

/// The setting that remembers whether the task and worker panel is open.
pub const PANEL_KEY: &str = "goko.bots.team_panel";

pub(crate) struct TeamChatState {
    pub(crate) team_id: Option<String>,
    pub(crate) threads: Vec<TeamThread>,
    pub(crate) threads_next: Option<i64>,
    threads_loading: bool,
    threads_dirty: bool,
    pub(crate) selected_thread: Option<String>,
    pub(crate) detail: Option<TeamThreadDetail>,
    pub(crate) loading: bool,
    dirty: bool,
    pub(crate) new_thread: bool,
    /// The project a draft will pin, or General.
    pub(crate) choice: super::team_thread_project::Choice,
    /// The draft follows the editor's project until the owner picks one.
    pub(crate) choice_auto: bool,
    pub(crate) draft_skills_disabled: bool,
    pub(crate) project_controls: super::team_thread_project::ProjectControls,
    pub(crate) draft: TextEdit,
    /// Unsent text kept with its own thread or project draft.
    drafts: HashMap<String, TextEdit>,
    submitted_post: Option<(String, String)>,
    pub(crate) posting: bool,
    pub(crate) stopping: bool,
    pub(crate) error: Option<String>,
    worker: Option<Worker>,
    worker_pending: Option<String>,
    pub(crate) run_details: HashMap<String, BotTeamRunDetail>,
    /// Pending permission cards of the running attempts, by chat.
    pub(crate) run_permissions: HashMap<String, Vec<BotPermission>>,
    run_pending: HashSet<String>,
    run_permission_pending: HashSet<String>,
    act_pending: bool,
    submitted_action: Option<(String, String, u64, TeamRunAction)>,
    pub(crate) start: Option<super::team_chat_start::StartSheet>,
    /// Worker ids with an owner action in flight.
    pub(crate) worker_actions: HashSet<String>,
    /// Gate ids with a resolution in flight.
    pub(crate) gate_pending: HashSet<String>,
    /// Pending permission cards of the active workers, by chat.
    pub(crate) worker_permissions: HashMap<String, Vec<BotPermission>>,
    permission_pending: HashSet<String>,
    pub(crate) worker_diff: Option<WorkerDiff>,
    pub(crate) clearing: usize,
    /// The task and worker side panel is open; remembered across restarts.
    pub(crate) panel_open: bool,
    /// Who a message without @mentions goes to; the lead by default.
    pub(crate) recipient: Recipient,
    recipient_menu: bool,
}

/// The composer's recipient when the message names nobody itself.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum Recipient {
    #[default]
    Lead,
    Member(String),
    Everyone,
}

impl Default for TeamChatState {
    fn default() -> Self {
        Self {
            team_id: None,
            threads: Vec::new(),
            threads_next: None,
            threads_loading: false,
            threads_dirty: false,
            selected_thread: None,
            detail: None,
            loading: false,
            dirty: false,
            new_thread: false,
            choice: super::team_thread_project::Choice::Unchosen,
            choice_auto: false,
            draft_skills_disabled: false,
            project_controls: Default::default(),
            draft: TextEdit::new(""),
            drafts: HashMap::new(),
            submitted_post: None,
            posting: false,
            stopping: false,
            error: None,
            worker: None,
            worker_pending: None,
            run_details: HashMap::new(),
            run_permissions: HashMap::new(),
            run_pending: HashSet::new(),
            run_permission_pending: HashSet::new(),
            act_pending: false,
            submitted_action: None,
            start: None,
            worker_actions: HashSet::new(),
            gate_pending: HashSet::new(),
            worker_permissions: HashMap::new(),
            permission_pending: HashSet::new(),
            worker_diff: None,
            clearing: 0,
            panel_open: true,
            recipient: Recipient::Lead,
            recipient_menu: false,
        }
    }
}

impl TeamChatState {
    fn draft_key(&self) -> String {
        if let Some(thread_id) = &self.selected_thread {
            format!("thread:{thread_id}")
        } else {
            match &self.choice {
                super::team_thread_project::Choice::Project(project) => {
                    format!("draft:project:{project}")
                }
                super::team_thread_project::Choice::General => "draft:general".into(),
                super::team_thread_project::Choice::Unchosen => "draft:unchosen".into(),
            }
        }
    }

    fn stash_draft(&mut self) {
        let key = self.draft_key();
        let draft = std::mem::replace(&mut self.draft, TextEdit::new(""));
        self.drafts.insert(key, draft);
    }

    fn restore_draft(&mut self) {
        self.draft = self
            .drafts
            .remove(&self.draft_key())
            .unwrap_or_else(|| TextEdit::new(""));
    }

    /// Whether a run linked to `thread_id` has a permission card waiting.
    pub(super) fn has_pending_permission(&self, thread_id: &str) -> bool {
        self.run_details.values().any(|detail| {
            detail.run.thread_id.as_deref() == Some(thread_id)
                && detail.attempts.iter().any(|attempt| {
                    attempt.chat_id.as_ref().is_some_and(|chat_id| {
                        self.run_permissions
                            .get(chat_id)
                            .is_some_and(|permissions| !permissions.is_empty())
                    })
                })
        })
    }
}

/// Start a fresh team chat state and load the team's threads.
pub(super) fn select_team(s: &mut State, team_id: &str) {
    let chat = &mut s.bots.teams.thread;
    *chat = TeamChatState::default();
    chat.team_id = Some(team_id.to_owned());
    s.bots.teams.pane = TeamPane::Chat;
    if s.daemon.supports_teams() && s.data.connected {
        load_threads(s, None);
    }
}

pub(super) fn reset(s: &mut State) {
    s.bots.teams.thread = TeamChatState::default();
    s.bots.teams.pane = TeamPane::Chat;
}

/// Reload the open team's threads and its open thread.
pub(super) fn refresh(s: &mut State) {
    if s.bots.teams.thread.team_id.is_none() {
        return;
    }
    load_threads(s, None);
    if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
        open_thread(s, &thread_id, None);
    }
}

pub(crate) fn reload_threads(s: &mut State) {
    load_threads(s, None);
}

pub(crate) fn reload_thread(s: &mut State, thread_id: &str) {
    open_thread(s, thread_id, None);
}

fn load_threads(s: &mut State, before: Option<i64>) {
    let Some(team_id) = s.bots.teams.thread.team_id.clone() else {
        return;
    };
    let chat = &mut s.bots.teams.thread;
    if before.is_none() && chat.threads_loading {
        chat.threads_dirty = true;
        return;
    }
    chat.threads_loading = true;
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Threads {
            team_id: team_id.clone(),
            before,
        })),
        move |id| Request::BotTeamThreadList {
            id,
            team_id: team_id.clone(),
            before,
        },
    );
}

fn open_thread(s: &mut State, thread_id: &str, before: Option<i64>) {
    let chat = &mut s.bots.teams.thread;
    if before.is_none() {
        if chat.loading {
            chat.dirty = true;
            return;
        }
        chat.loading = true;
    }
    let thread = thread_id.to_owned();
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Thread {
            thread_id: thread.clone(),
            before,
        })),
        move |id| Request::BotTeamThreadOpen {
            id,
            thread_id: thread.clone(),
            before_seq: before,
        },
    );
}

pub(super) fn select_thread(s: &mut State, thread_id: &str) {
    {
        let chat = &mut s.bots.teams.thread;
        chat.stash_draft();
        chat.selected_thread = Some(thread_id.to_owned());
        chat.new_thread = false;
        chat.detail = None;
        chat.loading = false;
        chat.dirty = false;
        chat.error = None;
        chat.start = None;
        chat.worker = None;
        chat.project_controls = Default::default();
        chat.restore_draft();
        chat.run_permissions.clear();
        chat.run_permission_pending.clear();
    }
    s.bots.teams.pane = TeamPane::Chat;
    open_thread(s, thread_id, None);
}

pub(crate) fn new_thread(s: &mut State) {
    let choice = super::team_thread_project::initial_choice(s);
    let chat = &mut s.bots.teams.thread;
    chat.stash_draft();
    chat.selected_thread = None;
    chat.detail = None;
    chat.loading = false;
    chat.dirty = false;
    chat.new_thread = true;
    chat.choice = choice;
    chat.choice_auto = true;
    chat.draft_skills_disabled = false;
    chat.project_controls = Default::default();
    chat.restore_draft();
    chat.error = None;
    chat.start = None;
    chat.worker = None;
    chat.run_permissions.clear();
    chat.run_permission_pending.clear();
    chat.draft.focused = true;
    s.bots.teams.pane = TeamPane::Chat;
}

/// A new draft for one project, used by the editor-mismatch action.
pub(crate) fn new_thread_for(s: &mut State, project: Option<&str>) {
    new_thread(s);
    if let Some(project) = project {
        let chat = &mut s.bots.teams.thread;
        chat.stash_draft();
        chat.choice = super::team_thread_project::Choice::Project(project.to_owned());
        chat.choice_auto = false;
        chat.restore_draft();
        chat.draft.focused = true;
    }
}

pub(super) fn back_to_chat(s: &mut State) {
    s.bots.teams.pane = TeamPane::Chat;
    s.bots.teams.thread.worker_diff = None;
    s.bots.teams.chat = None;
    s.bots.teams.chat_bot = None;
    if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
        open_thread(s, &thread_id, None);
    }
}

fn stop(s: &mut State) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    if s.bots.teams.thread.stopping {
        return;
    }
    s.bots.teams.thread.stopping = true;
    s.bots.teams.thread.error = None;
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Stop)),
        move |id| Request::BotTeamThreadStop {
            id,
            thread_id: thread_id.clone(),
        },
    );
}

/// One owner action on a worker's card.
fn act_on_worker(s: &mut State, worker_id: &str, action: TeamWorkerAction) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    if !s
        .bots
        .teams
        .thread
        .worker_actions
        .insert(worker_id.to_owned())
    {
        return;
    }
    s.bots.teams.thread.error = None;
    let worker = worker_id.to_owned();
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::WorkerAct {
            worker_id: worker_id.to_owned(),
        })),
        move |id| Request::BotTeamWorkerAct {
            id,
            thread_id: Some(thread_id.clone()),
            worker_id: worker.clone(),
            action: action.clone(),
        },
    );
}

fn open_worker_diff(s: &mut State, worker_id: &str) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    s.bots.teams.thread.error = None;
    let worker = worker_id.to_owned();
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::WorkerDiff {
            worker_id: worker_id.to_owned(),
        })),
        move |id| Request::BotTeamWorkerOpen {
            id,
            thread_id: Some(thread_id.clone()),
            worker_id: worker.clone(),
            before_seq: None,
            diff: true,
        },
    );
}

fn resolve_gate(s: &mut State, gate_id: &str, resolution: &str) {
    let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() else {
        return;
    };
    if !s.bots.teams.thread.gate_pending.insert(gate_id.to_owned()) {
        return;
    }
    s.bots.teams.thread.error = None;
    let gate = gate_id.to_owned();
    let resolution = resolution.to_owned();
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Gate {
            gate_id: gate_id.to_owned(),
        })),
        move |id| Request::BotTeamGateResolve {
            id,
            thread_id: Some(thread_id.clone()),
            gate_id: gate.clone(),
            resolution: resolution.clone(),
        },
    );
}

/// Hides every settled failed, stopped, interrupted or abandoned worker.
fn clear_failed(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    let ids: Vec<String> = detail
        .workers
        .iter()
        .filter(|worker| !worker.cleared && settled_for_clear(worker.status))
        .map(|worker| worker.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    s.bots.teams.thread.clearing = ids.len();
    for id in ids {
        act_on_worker(s, &id, TeamWorkerAction::Clear);
    }
}

fn settled_for_clear(status: TeamWorkerStatus) -> bool {
    matches!(
        status,
        TeamWorkerStatus::Failed
            | TeamWorkerStatus::Stopped
            | TeamWorkerStatus::Interrupted
            | TeamWorkerStatus::Abandoned
    )
}

fn active_worker(status: TeamWorkerStatus) -> bool {
    matches!(
        status,
        TeamWorkerStatus::Running
            | TeamWorkerStatus::WaitingForLead
            | TeamWorkerStatus::WaitingForYou
            | TeamWorkerStatus::Stopping
    )
}

/// Loads the pending permission cards of every active worker that has a chat.
fn load_worker_permissions(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    let wanted: Vec<(String, String)> = detail
        .workers
        .iter()
        .filter(|worker| active_worker(worker.status))
        .filter_map(|worker| {
            worker
                .chat_id
                .clone()
                .map(|chat_id| (worker.bot_id.clone(), chat_id))
        })
        .filter(|(_, chat_id)| {
            !s.bots.teams.thread.worker_permissions.contains_key(chat_id)
                && !s.bots.teams.thread.permission_pending.contains(chat_id)
        })
        .collect();
    for (bot_id, chat_id) in wanted {
        request_worker_permissions(s, &bot_id, &chat_id);
    }
}

fn request_worker_permissions(s: &mut State, bot_id: &str, chat_id: &str) {
    if !s
        .bots
        .teams
        .thread
        .permission_pending
        .insert(chat_id.to_owned())
    {
        return;
    }
    let (bot_id, chat_id) = (bot_id.to_owned(), chat_id.to_owned());
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::WorkerPermissions {
            chat_id: chat_id.clone(),
        })),
        move |id| Request::BotChatHistory {
            id,
            bot_id: bot_id.clone(),
            chat_id: chat_id.clone(),
            before_seq: None,
            limit: Some(50),
        },
    );
}

pub(crate) fn send(s: &mut State) {
    let Some(team_id) = s.bots.teams.thread.team_id.clone() else {
        return;
    };
    let text = s.bots.teams.thread.draft.text.trim().to_owned();
    if text.is_empty() {
        return;
    }
    if text.len() > state::TEXT_CAP {
        s.bots.teams.thread.error = Some("The message is longer than 64 KiB.".into());
        return;
    }
    if let Some((run_id, revision, question_id, _)) = pending_question(s) {
        answer(s, &run_id, revision, &question_id, &text);
        return;
    }
    if s.bots.teams.thread.selected_thread.is_none() && !s.bots.teams.thread.posting {
        // The project a new thread pins is fixed now: a path in the message,
        // else the editor's project when the owner never picked one.
        let choice = super::team_thread_project::send_choice(s, &text);
        let chat = &mut s.bots.teams.thread;
        chat.choice = choice;
        chat.choice_auto = false;
    }
    if let Some(reason) = super::team_thread_project::can_send(s) {
        s.bots.teams.thread.error = Some(reason.into());
        return;
    }
    let text = addressed(s, text);
    let chat = &mut s.bots.teams.thread;
    if chat.posting {
        return;
    }
    let key = match &chat.submitted_post {
        Some((key, known)) if known == &text => key.clone(),
        _ => uuid::Uuid::new_v4().to_string(),
    };
    chat.submitted_post = Some((key.clone(), text.clone()));
    chat.posting = true;
    chat.error = None;
    let thread_id = chat.selected_thread.clone();
    let (project_id, skills_disabled) = if thread_id.is_none() {
        (
            chat.choice.project().map(str::to_owned),
            chat.draft_skills_disabled,
        )
    } else {
        (None, false)
    };
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Post {
            message_id: key.clone(),
        })),
        move |id| Request::BotTeamThreadPost {
            id,
            team_id: team_id.clone(),
            thread_id: thread_id.clone(),
            message_id: key.clone(),
            text: text.clone(),
            project_id: project_id.clone(),
            project_skills_disabled: skills_disabled,
        },
    );
}

fn answer(s: &mut State, run_id: &str, revision: u64, question_id: &str, text: &str) {
    act(
        s,
        run_id,
        revision,
        TeamRunAction::Answer {
            question_id: question_id.to_owned(),
            text: text.to_owned(),
        },
        true,
    );
}

fn act(s: &mut State, run_id: &str, revision: u64, action: TeamRunAction, clear_draft: bool) {
    let chat = &mut s.bots.teams.thread;
    if chat.act_pending {
        return;
    }
    let (key, run_id, revision, action) = chat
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
    chat.submitted_action = Some((key.clone(), run_id.clone(), revision, action.clone()));
    chat.act_pending = true;
    chat.error = None;
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Act {
            run_id: run_id.clone(),
            clear_draft,
        })),
        move |id| Request::BotTeamRunAct {
            id,
            request_id: key.clone(),
            run_id: run_id.clone(),
            revision,
            action: action.clone(),
        },
    );
}

/// The composer's Enter: send; Shift+Enter inserts a newline.
pub(crate) fn composer_key(s: &mut State, key: &rune::KeyEvent) -> bool {
    if key.key != rune::Key::Enter {
        return false;
    }
    if key.mods.shift {
        s.bots.teams.thread.draft.insert("\n");
    } else {
        send(s);
    }
    true
}

/// The recipient picked in the composer, as the mention the daemon routes
/// by. A message that names anyone itself goes as written.
fn addressed(s: &State, text: String) -> String {
    let Some(preset) = selected_preset(s) else {
        return text;
    };
    let members = members_of(preset);
    if parse_mentions(&text, &members).attempted {
        return text;
    }
    match &s.bots.teams.thread.recipient {
        Recipient::Lead => text,
        Recipient::Everyone => format!("@all {text}"),
        Recipient::Member(bot_id) => match member_name(preset, bot_id) {
            Some(name) if bot_id != &preset.roles.pm.bot_id => format!("@{name} {text}"),
            _ => text,
        },
    }
}

fn insert_mention(s: &mut State, name: &str) {
    let draft = &mut s.bots.teams.thread.draft;
    let end = draft.text.len();
    draft.set_caret(end);
    draft.insert(&format!("@{name} "));
    draft.focused = true;
}

pub(super) fn thread_event(s: &mut State, thread_id: &str, team_id: &str) {
    if !s.bots.teams.open || s.bots.teams.thread.team_id.as_deref() != Some(team_id) {
        return;
    }
    load_threads(s, None);
    if s.bots.teams.thread.selected_thread.as_deref() == Some(thread_id) {
        open_thread(s, thread_id, None);
    }
}

pub(super) fn run_event(s: &mut State, run_id: &str) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    if !detail.runs.iter().any(|run| run.id == run_id) {
        return;
    }
    let thread_id = detail.thread.id.clone();
    open_thread(s, &thread_id, None);
}

pub(super) fn permission_requested(s: &mut State, chat_id: &str, request: &BotPermission) {
    if worker_chat_active(s, chat_id) {
        let permissions = s
            .bots
            .teams
            .thread
            .worker_permissions
            .entry(chat_id.to_owned())
            .or_default();
        if !permissions
            .iter()
            .any(|known| known.request_id == request.request_id)
        {
            permissions.push(request.clone());
        }
    }
    if is_running_attempt_chat(s, chat_id) {
        let permissions = s
            .bots
            .teams
            .thread
            .run_permissions
            .entry(chat_id.to_owned())
            .or_default();
        if !permissions
            .iter()
            .any(|known| known.request_id == request.request_id)
        {
            permissions.push(request.clone());
        }
    }
    let chat = &mut s.bots.teams.thread;
    let Some(worker) = chat
        .worker
        .as_mut()
        .filter(|worker| worker.chat_id == chat_id)
    else {
        return;
    };
    if !worker
        .permissions
        .iter()
        .any(|known| known.request_id == request.request_id)
    {
        worker.permissions.push(request.clone());
    }
}

pub(super) fn permission_closed(s: &mut State, chat_id: &str, request_id: &str) {
    if let Some(permissions) = s.bots.teams.thread.worker_permissions.get_mut(chat_id) {
        permissions.retain(|request| request.request_id != request_id);
    }
    if let Some(permissions) = s.bots.teams.thread.run_permissions.get_mut(chat_id) {
        permissions.retain(|request| request.request_id != request_id);
    }
    let chat = &mut s.bots.teams.thread;
    let Some(worker) = chat
        .worker
        .as_mut()
        .filter(|worker| worker.chat_id == chat_id)
    else {
        return;
    };
    worker
        .permissions
        .retain(|request| request.request_id != request_id);
    worker.closed.insert(request_id.to_owned());
}

fn show_work(s: &mut State, post: &TeamPost) {
    let (Some(bot_id), Some(chat_id)) = (post.bot_id.clone(), post.chat_id.clone()) else {
        return;
    };
    let worker = s
        .bots
        .teams
        .thread
        .worker
        .as_ref()
        .filter(|worker| worker.chat_id == chat_id);
    let loaded = worker.is_some_and(|worker| worker.loaded);
    let chat = state::ChatState {
        chat_id: chat_id.clone(),
        messages: worker.map_or_else(Vec::new, |worker| worker.messages.clone()),
        turn: None,
        streaming: None,
        permissions: worker.map_or_else(Vec::new, |worker| worker.permissions.clone()),
        has_more: worker.is_some_and(|worker| worker.has_more),
        sending: false,
        queued: false,
        expanded: Default::default(),
        full: Default::default(),
    };
    s.bots.teams.chat = Some(chat);
    s.bots.teams.chat_bot = Some(bot_id.clone());
    s.bots.teams.pane = TeamPane::Work;
    s.bots.teams.selected_attempt = None;
    s.bots.teams.thread.start = None;
    if !loaded {
        state::call(
            s,
            PendingKind::Teams(RunsPending::Chat(Pending::WorkHistory {
                chat_id: chat_id.clone(),
            })),
            move |id| Request::BotChatHistory {
                id,
                bot_id: bot_id.clone(),
                chat_id: chat_id.clone(),
                before_seq: None,
                limit: Some(100),
            },
        );
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value)
        .map_err(|_| "The daemon returned an unexpected Teams response.".into())
}

pub(super) fn reply(s: &mut State, kind: Pending, response: Result<Value, BridgeError>) {
    if let Pending::ProjectPreview { request } = &kind {
        super::team_thread_project::reply(s, *request, false, response);
        return;
    }
    if let Pending::ProjectSkills { request } = &kind {
        super::team_thread_project::reply(s, *request, true, response);
        return;
    }
    match &kind {
        Pending::Post { .. } => s.bots.teams.thread.posting = false,
        Pending::Stop => s.bots.teams.thread.stopping = false,
        Pending::Act { .. } => s.bots.teams.thread.act_pending = false,
        Pending::Worker { chat_id }
            if s.bots.teams.thread.worker_pending.as_deref() == Some(chat_id.as_str()) =>
        {
            s.bots.teams.thread.worker_pending = None;
        }
        Pending::RunPermissions { attempt_id, .. } => {
            s.bots
                .teams
                .thread
                .run_permission_pending
                .remove(attempt_id);
        }
        _ => {}
    }
    let value = match response {
        Ok(value) => value,
        Err(error) => {
            let uncertain = matches!(error.code, Code::Disconnected | Code::Timeout);
            if matches!(kind, Pending::Act { .. }) && !uncertain {
                s.bots.teams.thread.submitted_action = None;
            }
            if let Pending::WorkerAct { worker_id } = &kind {
                s.bots.teams.thread.worker_actions.remove(worker_id);
                if s.bots.teams.thread.clearing > 0 {
                    s.bots.teams.thread.clearing -= 1;
                }
            }
            if let Pending::Gate { gate_id } = &kind {
                s.bots.teams.thread.gate_pending.remove(gate_id);
            }
            if let Pending::WorkerPermissions { chat_id } = &kind {
                s.bots.teams.thread.permission_pending.remove(chat_id);
            }
            if matches!(kind, Pending::Threads { .. }) {
                s.bots.teams.thread.threads_loading = false;
            }
            if let Pending::RunDetail { run_id, .. } = &kind {
                s.bots.teams.thread.run_pending.remove(run_id);
            }
            if matches!(kind, Pending::RunPermissions { .. }) {
                return;
            }
            if let Pending::Worker { chat_id } = &kind
                && s.bots
                    .teams
                    .thread
                    .worker
                    .as_ref()
                    .is_some_and(|worker| &worker.chat_id == chat_id)
            {
                s.bots.teams.thread.worker = None;
            }
            if let Pending::Thread { thread_id, before } = &kind
                && before.is_none()
                && s.bots.teams.thread.selected_thread.as_deref() == Some(thread_id)
            {
                s.bots.teams.thread.loading = false;
            }
            s.bots.teams.thread.error = Some(error.message);
            return;
        }
    };
    if let Err(error) = apply(s, kind, value) {
        s.bots.teams.thread.error = Some(error);
    }
}

fn apply(s: &mut State, kind: Pending, value: Value) -> Result<(), String> {
    match kind {
        Pending::ProjectPreview { .. } | Pending::ProjectSkills { .. } => return Ok(()),
        Pending::Threads { team_id, before } => {
            let page: ThreadsPage = parse(value)?;
            let chat = &mut s.bots.teams.thread;
            if chat.team_id.as_deref() != Some(team_id.as_str()) {
                return Ok(());
            }
            if before.is_none() {
                chat.threads.clear();
            }
            for thread in page.threads {
                match chat.threads.iter_mut().find(|known| known.id == thread.id) {
                    Some(known) if known.updated_at <= thread.updated_at => *known = thread,
                    Some(_) => {}
                    None => chat.threads.push(thread),
                }
            }
            chat.threads
                .sort_by_key(|thread| std::cmp::Reverse(thread.updated_at));
            chat.threads_next = page.next;
            chat.threads_loading = false;
            let dirty = std::mem::take(&mut chat.threads_dirty);
            let open = (!chat.new_thread && chat.selected_thread.is_none())
                .then(|| chat.threads.first().map(|thread| thread.id.clone()))
                .flatten();
            if dirty {
                load_threads(s, None);
            }
            if let Some(thread_id) = open {
                select_thread(s, &thread_id);
            }
        }
        Pending::Thread { thread_id, before } => {
            let detail: TeamThreadDetail = parse(value)?;
            {
                let chat = &mut s.bots.teams.thread;
                if chat.selected_thread.as_deref() != Some(thread_id.as_str()) {
                    return Ok(());
                }
                if before.is_none() {
                    chat.detail = Some(detail);
                } else if let Some(known) = chat.detail.as_mut() {
                    let mut posts: Vec<TeamPost> = detail
                        .posts
                        .into_iter()
                        .filter(|post| !known.posts.iter().any(|older| older.id == post.id))
                        .collect();
                    posts.extend(std::mem::take(&mut known.posts));
                    posts.sort_by_key(|post| post.seq);
                    known.posts = posts;
                    known.has_more = detail.has_more;
                } else {
                    chat.detail = Some(detail);
                }
                if before.is_none() {
                    chat.loading = false;
                }
            }
            sync_worker(s);
            prune_worker_permissions(s);
            load_worker_permissions(s);
            ensure_run_details(s);
            prune_run_permissions(s);
            refresh_run_permissions(s);
            let dirty = std::mem::take(&mut s.bots.teams.thread.dirty);
            if dirty {
                open_thread(s, &thread_id, None);
            }
        }
        Pending::Post { message_id } => {
            let reply: PostReply = parse(value)?;
            {
                let chat = &mut s.bots.teams.thread;
                chat.posting = false;
                if chat
                    .submitted_post
                    .as_ref()
                    .is_some_and(|(key, _)| key == &message_id)
                {
                    chat.submitted_post = None;
                }
                let sent_key = chat.draft_key();
                chat.drafts.remove(&sent_key);
                chat.draft = TextEdit::new("");
                chat.draft.focused = true;
                chat.selected_thread = Some(reply.thread.id.clone());
                chat.new_thread = false;
                chat.error = None;
            }
            s.bots.teams.pane = TeamPane::Chat;
            open_thread(s, &reply.thread.id, None);
            load_threads(s, None);
        }
        Pending::Stop => {
            s.bots.teams.thread.error = None;
            if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
                open_thread(s, &thread_id, None);
            }
            load_threads(s, None);
        }
        Pending::Worker { chat_id } => {
            let history: BotChatHistory = parse(value)?;
            let permissions = state::permissions_from(&history.messages, &chat_id);
            let chat = &mut s.bots.teams.thread;
            let Some(worker) = chat
                .worker
                .as_mut()
                .filter(|worker| worker.chat_id == chat_id)
            else {
                return Ok(());
            };
            let mut merged: Vec<BotPermission> = permissions
                .into_iter()
                .filter(|request| !worker.closed.contains(&request.request_id))
                .collect();
            for known in &worker.permissions {
                if !merged
                    .iter()
                    .any(|request| request.request_id == known.request_id)
                {
                    merged.push(known.clone());
                }
            }
            worker.messages = history.messages.clone();
            worker.has_more = history.has_more;
            worker.permissions = merged;
            worker.loaded = true;
        }
        Pending::WorkHistory { chat_id } => {
            let history: BotChatHistory = parse(value)?;
            let closed = s
                .bots
                .teams
                .thread
                .worker
                .as_ref()
                .filter(|worker| worker.chat_id == chat_id)
                .map(|worker| worker.closed.clone())
                .unwrap_or_default();
            let permissions: Vec<BotPermission> =
                state::permissions_from(&history.messages, &chat_id)
                    .into_iter()
                    .filter(|request| !closed.contains(&request.request_id))
                    .collect();
            if let Some(chat) = s
                .bots
                .teams
                .chat
                .as_mut()
                .filter(|chat| chat.chat_id == chat_id)
            {
                chat.messages = history.messages.clone();
                chat.has_more = history.has_more;
                chat.permissions = permissions.clone();
            }
            if let Some(worker) = s
                .bots
                .teams
                .thread
                .worker
                .as_mut()
                .filter(|worker| worker.chat_id == chat_id)
            {
                worker.messages = history.messages;
                worker.has_more = history.has_more;
                worker.permissions = permissions;
                worker.loaded = true;
            }
        }
        Pending::RunDetail { run_id, revision } => {
            let detail: BotTeamRunDetail = parse(value)?;
            let newer = {
                let chat = &mut s.bots.teams.thread;
                chat.run_pending.remove(&run_id);
                if chat
                    .detail
                    .as_ref()
                    .is_none_or(|thread| !thread.runs.iter().any(|run| run.id == run_id))
                {
                    return Ok(());
                }
                let newer = chat
                    .run_details
                    .get(&run_id)
                    .is_none_or(|known| known.run.revision < revision);
                if newer {
                    chat.run_details.insert(run_id.clone(), detail);
                }
                newer
            };
            if newer {
                prune_run_permissions(s);
                request_run_permissions(s, &run_id);
            }
        }
        Pending::RunPermissions {
            chat_id,
            attempt_id,
        } => {
            let evidence: TeamAttemptEvidence = parse(value)?;
            let still_running = matches!(
                evidence.attempt.status,
                TurnStatus::Running | TurnStatus::WaitingPermission
            ) && s.bots.teams.thread.detail.as_ref().is_some_and(|detail| {
                detail.runs.iter().any(|run| {
                    running_attempt(run, s.bots.teams.thread.run_details.get(&run.id)).is_some_and(
                        |attempt| {
                            attempt.id == attempt_id
                                && attempt.chat_id.as_deref() == Some(chat_id.as_str())
                        },
                    )
                })
            });
            let chat = &mut s.bots.teams.thread;
            if still_running {
                chat.run_permissions.insert(chat_id, evidence.permissions);
            } else {
                chat.run_permissions.remove(&chat_id);
            }
        }
        Pending::WorkerAct { worker_id } => {
            let chat = &mut s.bots.teams.thread;
            chat.worker_actions.remove(&worker_id);
            chat.error = None;
            if chat.clearing > 0 {
                chat.clearing -= 1;
            }
            if let Some(thread_id) = chat.selected_thread.clone() {
                open_thread(s, &thread_id, None);
            }
        }
        Pending::Gate { gate_id } => {
            s.bots.teams.thread.gate_pending.remove(&gate_id);
            s.bots.teams.thread.error = None;
            if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
                open_thread(s, &thread_id, None);
            }
        }
        Pending::WorkerDiff { worker_id } => {
            let open: TeamWorkerOpen = parse(value)?;
            let head = open
                .dispatches
                .iter()
                .rev()
                .find_map(|dispatch| {
                    dispatch
                        .facts
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                        .and_then(|facts| {
                            facts.get("head").and_then(Value::as_str).map(str::to_owned)
                        })
                })
                .unwrap_or_else(|| open.worker.base_sha.clone());
            s.bots.teams.thread.worker_diff = Some(WorkerDiff {
                label: open.worker.label,
                sha: head,
                text: open.diff.unwrap_or_default(),
            });
            s.bots.teams.pane = TeamPane::WorkerDiff;
            let _ = worker_id;
        }
        Pending::WorkerPermissions { chat_id } => {
            s.bots.teams.thread.permission_pending.remove(&chat_id);
            let history: BotChatHistory = parse(value)?;
            let permissions = state::permissions_from(&history.messages, &chat_id);
            s.bots
                .teams
                .thread
                .worker_permissions
                .insert(chat_id, permissions);
        }
        Pending::Act {
            run_id,
            clear_draft,
        } => {
            let run: BotTeamRun = parse(value)?;
            let chat = &mut s.bots.teams.thread;
            chat.act_pending = false;
            chat.submitted_action = None;
            chat.error = None;
            if clear_draft {
                chat.draft = TextEdit::new("");
                chat.draft.focused = true;
            }
            if let Some(thread_id) = chat.selected_thread.clone() {
                open_thread(s, &thread_id, None);
            }
            if s.bots.teams.selected.as_deref() == Some(run_id.as_str()) {
                team_runs::reload_detail(s, &run.id);
            }
            load_threads(s, None);
        }
    }
    Ok(())
}

/// Keeps only permission cards of workers still active in the open thread.
fn prune_worker_permissions(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        s.bots.teams.thread.worker_permissions.clear();
        return;
    };
    let active: HashSet<String> = detail
        .workers
        .iter()
        .filter(|worker| active_worker(worker.status))
        .filter_map(|worker| worker.chat_id.clone())
        .collect();
    s.bots
        .teams
        .thread
        .worker_permissions
        .retain(|chat_id, _| active.contains(chat_id));
}

fn worker_chat_active(s: &State, chat_id: &str) -> bool {
    s.bots.teams.thread.detail.as_ref().is_some_and(|detail| {
        detail.workers.iter().any(|worker| {
            worker.chat_id.as_deref() == Some(chat_id) && active_worker(worker.status)
        })
    })
}

fn sync_worker(s: &mut State) {
    let running = s.bots.teams.thread.detail.as_ref().and_then(|detail| {
        detail
            .posts
            .iter()
            .rev()
            .find(|post| {
                post.kind == TeamPostKind::Member
                    && post.status == TeamPostStatus::Running
                    && post.chat_id.is_some()
            })
            .map(|post| {
                (
                    post.bot_id.clone().unwrap_or_default(),
                    post.chat_id.clone().unwrap_or_default(),
                )
            })
    });
    let Some((bot_id, chat_id)) = running else {
        s.bots.teams.thread.worker = None;
        s.bots.teams.thread.worker_pending = None;
        return;
    };
    let chat = &mut s.bots.teams.thread;
    if chat
        .worker
        .as_ref()
        .is_some_and(|worker| worker.chat_id == chat_id)
    {
        return;
    }
    chat.worker = Some(Worker {
        bot_id: bot_id.clone(),
        chat_id: chat_id.clone(),
        messages: Vec::new(),
        has_more: false,
        permissions: Vec::new(),
        closed: HashSet::new(),
        loaded: false,
    });
    if chat.worker_pending.as_deref() == Some(chat_id.as_str()) {
        return;
    }
    chat.worker_pending = Some(chat_id.clone());
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::Worker {
            chat_id: chat_id.clone(),
        })),
        move |id| Request::BotChatHistory {
            id,
            bot_id: bot_id.clone(),
            chat_id: chat_id.clone(),
            before_seq: None,
            limit: Some(100),
        },
    );
}

fn ensure_run_details(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    let mut wanted = Vec::new();
    for post in &detail.posts {
        let Some(run_id) = post.run_id.as_deref() else {
            continue;
        };
        let Some(run) = detail.runs.iter().find(|run| run.id == run_id) else {
            continue;
        };
        let known = s.bots.teams.thread.run_details.get(run_id);
        if known.is_some_and(|known| known.run.revision >= run.revision) {
            continue;
        }
        if s.bots.teams.thread.run_pending.contains(run_id) {
            continue;
        }
        wanted.push((run.id.clone(), run.revision));
    }
    for (run_id, revision) in wanted {
        s.bots.teams.thread.run_pending.insert(run_id.clone());
        state::call(
            s,
            PendingKind::Teams(RunsPending::Chat(Pending::RunDetail {
                run_id: run_id.clone(),
                revision,
            })),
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
}

/// The attempt a run is working in right now.
fn running_attempt<'a>(
    run: &BotTeamRun,
    detail: Option<&'a BotTeamRunDetail>,
) -> Option<&'a TeamAttempt> {
    if !matches!(
        run.status,
        TeamRunStatus::Preparing | TeamRunStatus::Running
    ) {
        return None;
    }
    detail
        .filter(|detail| detail.run.id == run.id)
        .and_then(|detail| {
            detail.attempts.iter().rev().find(|attempt| {
                matches!(
                    attempt.status,
                    TurnStatus::Running | TurnStatus::WaitingPermission
                )
            })
        })
}

/// Whether `chat_id` is a running attempt of a run in the open thread.
fn is_running_attempt_chat(s: &State, chat_id: &str) -> bool {
    if !s.bots.teams.open {
        return false;
    }
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return false;
    };
    detail.runs.iter().any(|run| {
        running_attempt(run, s.bots.teams.thread.run_details.get(&run.id))
            .is_some_and(|attempt| attempt.chat_id.as_deref() == Some(chat_id))
    })
}

/// Forget permission cards of attempts that are no longer running.
fn prune_run_permissions(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        s.bots.teams.thread.run_permissions.clear();
        return;
    };
    let running: HashSet<String> = detail
        .runs
        .iter()
        .filter_map(|run| {
            running_attempt(run, s.bots.teams.thread.run_details.get(&run.id))
                .and_then(|attempt| attempt.chat_id.clone())
        })
        .collect();
    s.bots
        .teams
        .thread
        .run_permissions
        .retain(|chat_id, _| running.contains(chat_id));
}

/// Re-ask for the pending permission cards of every running attempt the thread
/// has no answer for, such as after leaving the thread and coming back.
fn refresh_run_permissions(s: &mut State) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    let wanted: Vec<String> = detail
        .runs
        .iter()
        .filter(|run| {
            running_attempt(run, s.bots.teams.thread.run_details.get(&run.id))
                .and_then(|attempt| attempt.chat_id.as_ref())
                .is_some_and(|chat_id| !s.bots.teams.thread.run_permissions.contains_key(chat_id))
        })
        .map(|run| run.id.clone())
        .collect();
    for run_id in wanted {
        request_run_permissions(s, &run_id);
    }
}

/// Ask the daemon for a running attempt's pending permission cards.
fn request_run_permissions(s: &mut State, run_id: &str) {
    let Some(detail) = s.bots.teams.thread.detail.as_ref() else {
        return;
    };
    let Some(run) = detail.runs.iter().find(|run| run.id == run_id) else {
        return;
    };
    let Some(attempt) = running_attempt(run, s.bots.teams.thread.run_details.get(run_id)) else {
        return;
    };
    let Some(chat_id) = attempt.chat_id.clone() else {
        return;
    };
    let attempt_id = attempt.id.clone();
    if !s
        .bots
        .teams
        .thread
        .run_permission_pending
        .insert(attempt_id.clone())
    {
        return;
    }
    let run_id = run_id.to_owned();
    state::call(
        s,
        PendingKind::Teams(RunsPending::Chat(Pending::RunPermissions {
            chat_id,
            attempt_id: attempt_id.clone(),
        })),
        move |id| Request::BotTeamRunOpen {
            id,
            run_id: run_id.clone(),
            attempt_id: Some(attempt_id.clone()),
            before_seq: None,
            check_index: None,
            diff: false,
        },
    );
}

fn selected_preset(s: &State) -> Option<&TeamPreset> {
    team_runs::selected_preset(s)
}

fn members_of(preset: &TeamPreset) -> Vec<TeamMember> {
    super::list::team_members(preset)
}

fn member_name<'a>(preset: &'a TeamPreset, bot_id: &str) -> Option<&'a str> {
    if bot_id.is_empty() {
        return None;
    }
    preset
        .members
        .iter()
        .find(|member| member.bot_id == bot_id)
        .map(|member| member.name.as_str())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            preset
                .roles
                .iter()
                .find(|(_, role)| role.bot_id == bot_id)
                .map(|(_, role)| role.name.as_str())
                .filter(|name| !name.is_empty())
        })
}

fn lead_name(preset: &TeamPreset) -> String {
    member_name(preset, &preset.roles.pm.bot_id).map_or_else(|| "the lead".into(), str::to_owned)
}

fn member_role<'a>(members: &'a [TeamMember], bot_id: &str) -> &'a str {
    members
        .iter()
        .find(|member| member.bot_id == bot_id)
        .map_or("", |member| member.role.as_str())
}

/// A member's place in the team in one word, for the chip beside its name.
pub(super) fn role_label(preset: Option<&TeamPreset>, bot_id: &str) -> &'static str {
    let Some(preset) = preset.filter(|_| !bot_id.is_empty()) else {
        return "Member";
    };
    if preset.roles.pm.bot_id == bot_id {
        "Lead"
    } else if preset.roles.dev.bot_id == bot_id {
        "Dev"
    } else if preset.roles.qa.bot_id == bot_id {
        "QA"
    } else {
        "Member"
    }
}

/// A small muted chip, used for a member's role label.
pub(super) fn chip(ink: &Ink, text: &str) -> El {
    el().px(6.0)
        .py(1.0)
        .radius(6.0)
        .fill(ink.text.alpha(0.06))
        .child(theme::txt(text, T11, ink.muted))
}

fn active_run(s: &State) -> Option<&BotTeamRun> {
    let detail = s.bots.teams.thread.detail.as_ref()?;
    let id = detail.active_run.as_deref()?;
    detail.runs.iter().find(|run| run.id == id)
}

fn pending_question(s: &State) -> Option<(String, u64, String, String)> {
    let run = active_run(s)?;
    let question = run
        .question
        .as_ref()
        .filter(|question| !question.questions.is_empty())?;
    Some((
        run.id.clone(),
        run.revision,
        question.id.clone(),
        question.questions[0].clone(),
    ))
}

fn status_text(status: TeamRunStatus) -> &'static str {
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

fn status_color(status: TeamRunStatus, ink: &Ink) -> rune::Color {
    match status {
        TeamRunStatus::Preparing | TeamRunStatus::Running | TeamRunStatus::Stopping => ink.accent,
        TeamRunStatus::NeedsYou | TeamRunStatus::Interrupted => ink.warning,
        TeamRunStatus::ReadyForReview | TeamRunStatus::Accepted => ink.success,
        TeamRunStatus::Cancelled => ink.muted,
    }
}

fn project_name<'a>(s: &'a State, project_id: &'a str) -> &'a str {
    s.editor
        .projects
        .iter()
        .find(|view| view.project.id == project_id)
        .map_or(project_id, |view| view.project.name.as_str())
}

fn branch_name(base_ref: &str) -> &str {
    base_ref
        .strip_prefix("refs/heads/")
        .or_else(|| base_ref.strip_prefix("refs/remotes/"))
        .unwrap_or(base_ref)
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn relative_time(epoch_ms: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let elapsed = now_ms.saturating_sub(epoch_ms).max(0);
    if elapsed < MINUTE {
        return "just now".into();
    }
    if elapsed < HOUR {
        return format!("{}m", elapsed / MINUTE);
    }
    if elapsed < DAY {
        return format!("{}h", elapsed / HOUR);
    }
    use chrono::TimeZone;
    let local = chrono::Local.timestamp_millis_opt(epoch_ms).single();
    let Some(local) = local else {
        return "—".into();
    };
    if elapsed < 7 * DAY {
        local.format("%a").to_string()
    } else {
        local.format("%b %-d").to_string()
    }
}

fn thread_dot(s: &State, ink: &Ink, thread_id: &str) -> Option<El> {
    if s.bots.teams.thread.has_pending_permission(thread_id) {
        return Some(el().size(6.0, 6.0).radius(3.0).fill(ink.warning));
    }
    let status = s.bots.teams.thread_status(thread_id)?;
    let color = match status {
        TeamRunStatus::Preparing | TeamRunStatus::Running | TeamRunStatus::Stopping => ink.accent,
        TeamRunStatus::NeedsYou => ink.warning,
        TeamRunStatus::ReadyForReview => ink.success,
        _ => return None,
    };
    Some(el().size(6.0, 6.0).radius(3.0).fill(color))
}

/// The team page body: the thread column and the chat column.
pub(super) fn body(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    if let Some(sheet) = &s.bots.teams.thread.start {
        layer.extend(super::team_chat_start::layers(s, ink, sheet));
    }
    let right = match s.bots.teams.pane {
        TeamPane::Chat => chat_column(s, ink, layer),
        TeamPane::History => team_runs::history_view(s, ink),
        TeamPane::RunDetail => match &s.bots.teams.detail {
            Some(detail) => team_runs::detail_view(s, ink, detail),
            None => col()
                .key("team-run-loading")
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(8.0)
                .child(theme::working_spinner(14.0, ink, &s.editor.kit))
                .child(theme::txt("Opening task…", T12, ink.muted)),
        },
        TeamPane::Work => work_column(s, ink),
        TeamPane::WorkerDiff => worker_diff_column(s, ink),
    };
    row()
        .key("team-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(thread_column(s, ink))
        .child(el().w(1.0).h_full().fill(ink.border))
        .child(right)
}

fn thread_column(s: &State, ink: &Ink) -> El {
    let chat = &s.bots.teams.thread;
    let mut list = col().w_full().gap(2.0);
    if chat.threads.is_empty() {
        let text = if chat.threads_loading {
            "Loading threads…"
        } else {
            "No threads yet."
        };
        list = list.child(theme::txt(text, T11, ink.muted).w_full().wrap());
    } else {
        for thread in &chat.threads {
            list = list.child(thread_row(s, ink, thread));
        }
        if let Some(before) = chat.threads_next {
            list = list.child(
                Button::new("More threads")
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut State| load_threads(s, Some(before)))
                    .build(&s.editor.kit),
            );
        }
    }
    let history = Button::new("Task history")
        .variant(ButtonVariant::Ghost)
        .icon(&theme::ROWS_2)
        .expanded(s.bots.teams.pane == TeamPane::History)
        .on_press(team_runs::open_history)
        .build(&s.editor.kit);
    col()
        .key("team-threads")
        .w(THREADS_WIDTH)
        .h_full()
        .min_h(0.0)
        .padding(8.0)
        .gap(4.0)
        .child(list.grow(1.0).min_h(0.0).scroll(ScrollSpec {
            stick_bottom: false,
        }))
        .child(history)
}

fn thread_row(s: &State, ink: &Ink, thread: &TeamThread) -> El {
    let thread_id = thread.id.clone();
    let selected = s.bots.teams.thread.selected_thread.as_deref() == Some(thread.id.as_str());
    let mut item = row()
        .key(format!("thread:{}", thread.id))
        .w_full()
        .h(THREAD_ROW)
        .px(6.0)
        .gap(8.0)
        .items_center()
        .radius(6.0)
        .role("button")
        .label(&thread.title)
        .hover(ink.text.alpha(0.06))
        .press(ink.text.alpha(0.10))
        .on_press(move |s: &mut State| select_thread(s, &thread_id));
    if selected {
        item = item.fill(ink.text.alpha(0.08));
    }
    let project = thread.project_id.as_deref().map_or_else(
        || "General chat".to_owned(),
        |id| super::team_thread_project::label(s, Some(id)),
    );
    item = item.child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                theme::txt(&thread.title, T12M, ink.text)
                    .w_full()
                    .truncate()
                    .help_when_truncated(thread.title.clone()),
            )
            .child(
                theme::txt(
                    &format!("{project} · {}", relative_time(thread.updated_at, s.now_ms)),
                    T11,
                    ink.muted,
                )
                .w_full()
                .truncate(),
            ),
    );
    if let Some(dot) = thread_dot(s, ink, &thread.id) {
        item = item.child(dot);
    }
    item
}

fn chat_column(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let Some(preset) = selected_preset(s) else {
        return col().key("team-chat").grow(1.0).min_h(0.0);
    };
    let chat = &s.bots.teams.thread;
    let mut column = col()
        .key("team-chat")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full();
    let Some(detail) = &chat.detail else {
        let body = if chat.selected_thread.is_none() {
            empty_thread(ink, preset)
        } else if chat.loading {
            col()
                .gap(8.0)
                .center()
                .child(theme::working_spinner(14.0, ink, kit))
                .child(theme::txt("Opening thread…", T12, ink.muted))
        } else {
            empty_thread(ink, preset)
        };
        return column
            .child(body.grow(1.0).min_h(0.0))
            .child(project_context_row(s, ink, layer))
            .child(composer_row(s, ink, preset, layer));
    };
    let mut thread = col().w_full().max_w(chat::CHAT_WIDTH).gap(14.0);
    if detail.has_more {
        let thread_id = detail.thread.id.clone();
        let before = detail.posts.first().map(|post| post.seq);
        thread = thread.child(
            row().w_full().justify_center().child(
                Button::new("Load earlier")
                    .variant(ButtonVariant::Outline)
                    .on_press(move |s: &mut State| {
                        if let Some(before) = before {
                            open_thread(s, &thread_id, Some(before));
                        }
                    })
                    .build(kit),
            ),
        );
    }
    let members = members_of(preset);
    for post in &detail.posts {
        thread = thread.child(post_view(s, ink, preset, &members, post));
    }
    let messages = col()
        .key("team-messages")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(20.0)
        .py(16.0)
        .items_center();
    let messages = if detail.posts.is_empty() {
        messages
            .justify_center()
            .child(empty_thread_content(ink, preset))
    } else {
        messages
            .scroll(ScrollSpec { stick_bottom: true })
            .child(thread)
    };
    column = column.child(target_bar(s, ink, preset, detail, layer));
    let panel = workers::panel(s, ink, preset, detail).filter(|_| chat.panel_open);
    if panel.is_none()
        && let Some(tasks) = workers::tasks(ink, detail)
    {
        column = column.child(tasks);
    }
    if let Some(context) = workers::context(s, ink, preset, detail) {
        column = column.child(context);
    }
    column = match panel {
        Some(panel) => column.child(
            row()
                .key("team-chat-main")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(messages)
                .child(panel.mr(12.0).my(8.0).radius(8.0)),
        ),
        None => column.child(messages.w_full()),
    };
    if let Some(error) = &chat.error {
        column = column.child(error_row(s, ink, error));
    }
    column.child(composer_row(s, ink, preset, layer))
}

/// The thread's project and target, as one chip in its top bar.
fn target_bar(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    detail: &TeamThreadDetail,
    layer: &mut Vec<El>,
) -> El {
    let mut bar = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .px(20.0)
        .pt(8.0)
        .child(
            super::team_thread_project::target_chip(s, ink, preset, detail, layer)
                .grow(1.0)
                .min_w(0.0),
        );
    if !detail.tasks.is_empty() || !detail.workers.is_empty() {
        let open = s.bots.teams.thread.panel_open;
        let label = if open {
            "Hide tasks and workers"
        } else {
            "Show tasks and workers"
        };
        bar = bar.child(
            Button::new("Tasks")
                .variant(if open {
                    ButtonVariant::Outline
                } else {
                    ButtonVariant::GhostMuted
                })
                .control_size(rune_kit::ControlSize::Small)
                .expanded(open)
                .help(label)
                .on_press(toggle_panel)
                .build(&s.editor.kit)
                .key("team-panel-toggle"),
        );
    }
    bar
}

/// Open or close the task and worker panel, and remember the choice.
pub(crate) fn toggle_panel(s: &mut State) {
    let open = !s.bots.teams.thread.panel_open;
    s.bots.teams.thread.panel_open = open;
    let _ = crate::editor::backend::enqueue(
        &mut s.editor.backend,
        crate::editor::backend::Job::project(crate::editor::backend::Req::SetSetting {
            key: PANEL_KEY.to_string(),
            value: if open { "open" } else { "closed" }.to_string(),
        }),
    );
}

/// The composer sits at the bottom, centred on the chat column.
/// The thread's project card, inset and as wide as the composer under it so
/// it doesn't run to the panel's edge.
fn project_context_row(s: &State, ink: &Ink, layer: &mut Vec<El>) -> El {
    col().w_full().px(20.0).items_center().child(
        super::team_thread_project::context(s, ink, layer)
            .max_w(chat::CHAT_WIDTH)
            .w_full()
            .min_w(0.0),
    )
}

fn composer_row(s: &State, ink: &Ink, preset: &TeamPreset, layer: &mut Vec<El>) -> El {
    let mut column = col().w_full().px(20.0).pt(8.0).pb(14.0).items_center();
    if let Some(pinned) = pinned_permissions(s, ink) {
        column = column.child(pinned.max_w(chat::CHAT_WIDTH).w_full().min_w(0.0));
    }
    if let Some(detail) = &s.bots.teams.thread.detail
        && let Some(tray) = workers::tray(s, ink, preset, detail)
    {
        column = column.child(tray.max_w(chat::CHAT_WIDTH).w_full().min_w(0.0));
    }
    if let Some(detail) = &s.bots.teams.thread.detail
        && let Some(line) = workers::activity(s, ink, preset, detail)
    {
        column = column.child(line.max_w(chat::CHAT_WIDTH).w_full().min_w(0.0));
    }
    column.child(composer(s, ink, preset, layer))
}

/// The pending permission cards of the active workers, pinned above the composer.
fn pinned_permissions(s: &State, ink: &Ink) -> Option<El> {
    let detail = s.bots.teams.thread.detail.as_ref()?;
    let mut cards = col().key("team-pinned-permissions").w_full().gap(6.0);
    let mut any = false;
    for worker in detail
        .workers
        .iter()
        .filter(|worker| active_worker(worker.status))
    {
        let Some(chat_id) = worker.chat_id.as_deref() else {
            continue;
        };
        for request in s
            .bots
            .teams
            .thread
            .worker_permissions
            .get(chat_id)
            .into_iter()
            .flatten()
        {
            cards = cards.child(chat::permission_card(
                s,
                ink,
                request,
                Some(&worker.bot_id),
                true,
            ));
            any = true;
        }
    }
    any.then_some(cards)
}

fn error_row(s: &State, ink: &Ink, error: &str) -> El {
    row()
        .w_full()
        .px(20.0)
        .pb(6.0)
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
                .on_press(|s: &mut State| {
                    s.bots.teams.thread.error = None;
                    if let Some(thread_id) = s.bots.teams.thread.selected_thread.clone() {
                        reload_thread(s, &thread_id);
                    }
                    reload_threads(s);
                })
                .build(&s.editor.kit),
        )
}

fn empty_thread(ink: &Ink, preset: &TeamPreset) -> El {
    col()
        .key("team-chat-empty")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .child(empty_thread_content(ink, preset))
}

fn empty_thread_content(ink: &Ink, preset: &TeamPreset) -> El {
    let members = members_of(preset);
    col()
        .key("team-chat-empty-content")
        .max_w(420.0)
        .gap(8.0)
        .items_center()
        .child(super::list::member_stack(ink, &members, 42.0, 28.0))
        .child(theme::txt(
            &format!("Chat with {}", preset.name),
            T14M,
            ink.text,
        ))
        .child(
            theme::txt(
                &format!(
                    "Messages go to {} unless you @mention someone. Ask the lead to start workers.",
                    lead_name(preset)
                ),
                T12,
                ink.muted,
            )
            .w_full()
            .wrap()
            .center(),
        )
}

fn post_view(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    members: &[TeamMember],
    post: &TeamPost,
) -> El {
    match post.kind {
        TeamPostKind::Owner => owner_post(ink, post),
        TeamPostKind::System if post.worker_id.is_some() => {
            let worker = s.bots.teams.thread.detail.as_ref().and_then(|detail| {
                detail
                    .workers
                    .iter()
                    .find(|worker| Some(&worker.id) == post.worker_id.as_ref())
            });
            worker_post(s, ink, preset, post, worker)
        }
        TeamPostKind::System if post.run_id.is_some() => {
            let run = s.bots.teams.thread.detail.as_ref().and_then(|detail| {
                detail
                    .runs
                    .iter()
                    .find(|run| Some(&run.id) == post.run_id.as_ref())
            });
            match run {
                Some(run) => run_card(s, ink, run),
                None => system_line(ink, &post.text),
            }
        }
        TeamPostKind::System => system_line(ink, &post.text),
        TeamPostKind::Member => member_post(s, ink, members, post),
    }
}

fn owner_post(ink: &Ink, post: &TeamPost) -> El {
    col()
        .key(format!("post:{}", post.id))
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(8.0)
        .fill(ink.text.alpha(0.06))
        .child(theme::txt("You", T11M, ink.muted))
        .child(
            super::links::plain_text(&post.text, ink.text, ink.accent)
                .w_full()
                .wrap_anywhere(),
        )
}

fn worker_post(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    post: &TeamPost,
    worker: Option<&TeamWorker>,
) -> El {
    let attribution = worker.map_or_else(
        || "Worker update".to_owned(),
        |worker| {
            format!(
                "{} - {}",
                worker.label,
                workers::worker_name(s, worker, preset)
            )
        },
    );
    col()
        .key(format!("worker-post:{}", post.id))
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .padding(10.0)
        .radius(8.0)
        .fill(ink.accent.alpha(0.08))
        .child(theme::txt(&attribution, T11M, ink.muted))
        .child(
            theme::txt(&post.text, T12, ink.text)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .selectable(true),
        )
}

fn system_line(ink: &Ink, text: &str) -> El {
    row().w_full().min_w(0.0).center().child(
        theme::txt(text, T11, ink.muted)
            .w_full()
            .min_w(0.0)
            .max_w(chat::CHAT_WIDTH)
            .wrap_anywhere()
            .center(),
    )
}

/// Where agents compact their context on their own, in tokens. Claude Code on
/// a 1M-token model compacts at about 367K by default, far below the window it
/// reports, so a share of the window alone would warn only after it compacted.
pub(super) const AUTO_COMPACT_TOKENS: u64 = 367_000;

/// The share of the compaction point (the smaller of the reported window and
/// [`AUTO_COMPACT_TOKENS`]) from which a context label turns to warning.
pub(super) const CONTEXT_WARN_SHARE: f64 = 0.8;

/// How full an agent's context is, as a short label: the live size its agent
/// reports when `live`, else the size kept with the post or worker. Near the
/// point where the agent compacts on its own it is shown in the warning color.
pub(super) fn context_label(
    s: &State,
    ink: &Ink,
    chat_id: Option<&str>,
    live: bool,
    kept: Option<ContextUsage>,
) -> Option<El> {
    let current = chat_id
        .filter(|_| live)
        .and_then(|chat_id| s.bots.usage.get(chat_id))
        .map(|usage| (usage.used, usage.size))
        .or(kept.map(|usage| (usage.used, usage.size)))?;
    let (used, size) = current;
    if size == 0 {
        return None;
    }
    let pct = (used.min(size) as f64 * 100.0 / size as f64).round();
    let compacts_at = size.min(AUTO_COMPACT_TOKENS);
    let full = used as f64 >= compacts_at as f64 * CONTEXT_WARN_SHARE;
    let text = if full {
        format!("{pct:.0}% context, compacting soon")
    } else {
        format!("{pct:.0}% context")
    };
    let tokens = |n: u64| {
        if n < 1000 {
            n.to_string()
        } else {
            format!("{}k", (n + 500) / 1000)
        }
    };
    Some(
        theme::txt(&text, T11, if full { ink.warning } else { ink.muted }).help(format!(
            "{} of {} tokens; the agent compacts on its own near {}",
            tokens(used),
            tokens(size),
            tokens(compacts_at)
        )),
    )
}

fn member_post(s: &State, ink: &Ink, members: &[TeamMember], post: &TeamPost) -> El {
    let kit = &s.editor.kit;
    let bot_id = post.bot_id.as_deref();
    let role = bot_id.map_or("", |id| member_role(members, id));
    let label = role_label(selected_preset(s), bot_id.unwrap_or_default());
    // The name keeps room for a few letters; the role chip and context
    // label give way first on a narrow pane.
    let mut name = theme::txt(&post.name, T11M, ink.text)
        .min_w(56.0)
        .truncate();
    if !role.is_empty() {
        name = name.help(role.to_owned());
    }
    let mut author = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(super::avatar(ink, bot_id, &post.name, 22.0))
        .child(name);
    if !label.eq_ignore_ascii_case(post.name.trim()) {
        let mut tag = chip(ink, label).key(format!("post-role:{}", post.id));
        if !role.is_empty() {
            tag = tag.help(role.to_owned());
        }
        author = author.child(tag);
    }
    if let Some(context) = context_label(
        s,
        ink,
        post.chat_id.as_deref(),
        post.status == TeamPostStatus::Running,
        post.context,
    ) {
        author = author
            .child(theme::txt("·", T11, ink.muted))
            .child(context.min_w(0.0).truncate());
    }
    if post.status == TeamPostStatus::Done && !post.text.trim().is_empty() {
        author = super::copy::header_with_copy(author, &post.text, ink);
    }
    let mut block = col()
        .key(format!("post:{}", post.id))
        .w_full()
        .gap(6.0)
        .hover_group_focus()
        .child(author);
    if matches!(post.status, TeamPostStatus::Done | TeamPostStatus::Running)
        && !post.text.trim().is_empty()
    {
        block = block.child(super::copy::reply_markdown(
            &post.text,
            post.status == TeamPostStatus::Running,
            ink,
            kit,
        ));
    }
    match post.status {
        TeamPostStatus::Running => {
            block = block.child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(theme::working_spinner(12.0, ink, kit))
                    .child(theme::txt("Thinking…", T12, ink.muted)),
            );
            if let Some(worker) = s
                .bots
                .teams
                .thread
                .worker
                .as_ref()
                .filter(|worker| Some(&worker.chat_id) == post.chat_id.as_ref())
            {
                for permission in &worker.permissions {
                    block = block.child(chat::permission_card(
                        s,
                        ink,
                        permission,
                        Some(&worker.bot_id),
                        false,
                    ));
                }
            }
        }
        TeamPostStatus::Error => {
            block = block.child(chat::banner(
                if post.text.trim().is_empty() {
                    "The turn ended with an error."
                } else {
                    &post.text
                },
                ink.danger,
            ));
        }
        TeamPostStatus::Interrupted => {
            block = block.child(chat::banner(
                "Interrupted when Goko restarted.",
                ink.warning,
            ));
        }
        TeamPostStatus::Cancelled => {
            block = block.child(theme::txt("Stopped.", T12, ink.muted));
        }
        TeamPostStatus::Done => {}
    }
    if post.chat_id.is_some() {
        let post = post.clone();
        block = block.child(
            row().child(
                Button::new("Show work")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(rune_kit::ControlSize::Small)
                    .icon(&theme::TERMINAL)
                    .on_press(move |s: &mut State| show_work(s, &post))
                    .build(kit),
            ),
        );
    }
    block
}

fn run_card(s: &State, ink: &Ink, run: &BotTeamRun) -> El {
    let detail = s.bots.teams.thread.run_details.get(&run.id);
    let attempt = running_attempt(run, detail);
    let permissions = attempt
        .and_then(|attempt| attempt.chat_id.as_deref())
        .and_then(|chat_id| s.bots.teams.thread.run_permissions.get(chat_id));
    let needs_you = permissions.is_some_and(|permissions| !permissions.is_empty());
    let mut card = col()
        .key(format!("task:{}", run.id))
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(8.0)
        .border(1.0, ink.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(theme::txt("Task", T12M, ink.text).grow(1.0).min_w(0.0))
                .child(super::chip(
                    if needs_you {
                        "Needs you"
                    } else {
                        status_text(run.status)
                    },
                    if needs_you {
                        ink.warning
                    } else {
                        status_color(run.status, ink)
                    },
                )),
        )
        .child(theme::txt(
            &format!(
                "{} · {}",
                project_name(s, &run.project_id),
                branch_name(&run.base_ref)
            ),
            T11,
            ink.muted,
        ))
        .child(stage_stepper(ink, run, detail));
    if let Some(note) = &run.note {
        card = card.child(theme::txt(note, T12, ink.muted).w_full().wrap());
    }
    if let (Some(attempt), Some(permissions)) = (attempt, permissions.filter(|p| !p.is_empty())) {
        let name = stage_member(run, attempt.stage).unwrap_or("The bot");
        card = card.child(theme::txt(
            &format!("{name} is waiting for your permission."),
            T12,
            ink.warning,
        ));
        for permission in permissions {
            card = card.child(chat::permission_card(
                s,
                ink,
                permission,
                Some(&attempt.bot_id),
                false,
            ));
        }
    }
    match run.status {
        TeamRunStatus::Preparing | TeamRunStatus::Running => {
            card = card.child(run_actions(s, run, false));
        }
        TeamRunStatus::NeedsYou => {
            if let Some(question) = &run.question {
                for line in &question.questions {
                    card = card.child(theme::txt(line, T12M, ink.text).w_full().wrap());
                }
                card = card.child(theme::txt("Answer in the box below.", T11, ink.muted));
            } else {
                card = card.child(run_actions(s, run, true));
            }
        }
        TeamRunStatus::Stopping => {}
        TeamRunStatus::Interrupted => {
            card = card.child(run_actions(s, run, true));
        }
        TeamRunStatus::ReadyForReview => {
            card = card.child(review_actions(s, run));
        }
        TeamRunStatus::Accepted => {
            let sha = run
                .candidate
                .as_ref()
                .map(|candidate| short_sha(&candidate.sha));
            card = card.child(theme::txt(
                &match sha {
                    Some(sha) => format!("Approved {sha}"),
                    None => "Approved".to_owned(),
                },
                T11,
                ink.success,
            ));
        }
        TeamRunStatus::Cancelled => {}
    }
    card
}

fn stage_member(run: &BotTeamRun, stage: TeamStage) -> Option<&str> {
    let role = match stage {
        TeamStage::Pm => &run.roles.pm,
        TeamStage::Dev => &run.roles.dev,
        TeamStage::Qa => &run.roles.qa,
        TeamStage::Checks => return None,
    };
    (!role.name.is_empty()).then_some(role.name.as_str())
}

fn stage_stepper(ink: &Ink, run: &BotTeamRun, detail: Option<&BotTeamRunDetail>) -> El {
    const STAGES: [&str; 5] = ["PM", "Dev", "Checks", "QA", "Review"];
    let current = match run.status {
        TeamRunStatus::ReadyForReview | TeamRunStatus::Accepted => 4,
        _ => detail
            .and_then(|detail| detail.attempts.last())
            .map_or(0, |attempt| match attempt.stage {
                TeamStage::Pm => 0,
                TeamStage::Dev => 1,
                TeamStage::Checks => 2,
                TeamStage::Qa => 3,
            }),
    };
    let mut line = row().w_full().gap(4.0).items_center();
    for (index, stage) in STAGES.into_iter().enumerate() {
        if index > 0 {
            line = line.child(theme::txt("→", T11, ink.muted));
        }
        line = line.child(if index == current {
            theme::txt(stage, T11M, ink.text)
        } else {
            theme::txt(stage, T11, ink.muted)
        });
    }
    line
}

fn run_actions(s: &State, run: &BotTeamRun, continue_or_details: bool) -> El {
    let kit = &s.editor.kit;
    let pending = s.bots.teams.thread.act_pending;
    let mut actions = row().gap(8.0).flex_wrap();
    if continue_or_details && run.can_continue {
        let id = run.id.clone();
        let revision = run.revision;
        let mut button = Button::new("Continue")
            .variant(ButtonVariant::Outline)
            .disabled(pending);
        if pending {
            button = button.help("Wait for the current task action to finish");
        }
        actions = actions.child(
            button
                .on_press(move |s: &mut State| {
                    act(s, &id, revision, TeamRunAction::Continue, false);
                })
                .build(kit),
        );
    }
    actions = actions.child(details_button(s, run));
    if matches!(
        run.status,
        TeamRunStatus::Preparing | TeamRunStatus::Running | TeamRunStatus::Interrupted
    ) {
        let id = run.id.clone();
        let revision = run.revision;
        let mut button = Button::new("Stop task")
            .variant(ButtonVariant::Outline)
            .disabled(pending);
        if pending {
            button = button.help("Wait for the current task action to finish");
        }
        actions = actions.child(
            button
                .on_press(move |s: &mut State| {
                    act(s, &id, revision, TeamRunAction::Stop, false);
                })
                .build(kit),
        );
    }
    actions
}

fn details_button(s: &State, run: &BotTeamRun) -> El {
    let id = run.id.clone();
    Button::new("Details")
        .variant(ButtonVariant::Ghost)
        .icon(&theme::OPEN_FILE)
        .on_press(move |s: &mut State| team_runs::open_run(s, &id, false))
        .build(&s.editor.kit)
}

fn review_actions(s: &State, run: &BotTeamRun) -> El {
    let kit = &s.editor.kit;
    let pending = s.bots.teams.thread.act_pending;
    let Some(candidate) = &run.candidate else {
        return run_actions(s, run, true);
    };
    let mut actions = row().gap(8.0).flex_wrap();
    let id = run.id.clone();
    actions = actions.child(
        Button::new("Review diff")
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut State| team_runs::open_run(s, &id, true))
            .build(kit),
    );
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
            .build(kit),
    );
    let id = run.id.clone();
    let revision = run.revision;
    let sha = candidate.sha.clone();
    let mut approve = Button::new("Approve")
        .variant(ButtonVariant::Submit)
        .disabled(pending)
        .help("Records approval of this exact commit. Does not merge or push.");
    if pending {
        approve = approve.help("Wait for the current task action to finish");
    }
    actions = actions.child(
        approve
            .on_press(move |s: &mut State| {
                act(
                    s,
                    &id,
                    revision,
                    TeamRunAction::Accept { sha: sha.clone() },
                    false,
                );
            })
            .build(kit),
    );
    actions
}

fn composer(s: &State, ink: &Ink, preset: &TeamPreset, layer: &mut Vec<El>) -> El {
    let kit = &s.editor.kit;
    let chat = &s.bots.teams.thread;
    let draft = &chat.draft;
    let over = draft.text.len() > state::TEXT_CAP;
    let members = members_of(preset);
    let question = pending_question(s);
    let placeholder = match &question {
        Some(_) => "Answer the lead…".to_owned(),
        None => format!("Message {} · @ to mention", preset.name),
    };
    let field = TextArea::new(draft)
        .placeholder(placeholder)
        .label("Message")
        .width(None)
        .auto_grow(2, 8)
        .invalid(over)
        .on_edit(|s: &mut State| &mut s.bots.teams.thread.draft)
        .on_key(|s: &mut State, key: &rune::KeyEvent, _tx: &mut Tx| composer_key(s, key))
        .build(kit);
    let mut column = col()
        .key("team-composer")
        .w_full()
        .max_w(chat::CHAT_WIDTH)
        .gap(6.0);
    if let Some((_, _, _, line)) = &question {
        column = column.child(
            theme::txt(&format!("PM asks: {line}"), T12, ink.warning)
                .w_full()
                .wrap()
                .padding(8.0)
                .radius(6.0)
                .fill(ink.warning.alpha(0.12)),
        );
    }
    column = column.child(member_chips(ink, &members));
    column = column.child(field);
    let empty = draft.text.trim().is_empty();
    let busy = chat.posting || chat.act_pending;
    let running = chat.detail.as_ref().is_some_and(|detail| {
        detail
            .posts
            .iter()
            .any(|post| post.status == TeamPostStatus::Running)
            || !detail.waiting.is_empty()
    });
    let mut actions = row().w_full().gap(8.0).items_center().child(
        row()
            .grow(1.0)
            .min_w(0.0)
            .child(audience_line(s, ink, preset, &members, layer)),
    );
    if running {
        let mut stop = Button::new("Stop")
            .variant(ButtonVariant::Outline)
            .disabled(chat.stopping);
        if chat.stopping {
            stop = stop.help("Stopping…");
        }
        actions = actions.child(stop.on_press(stop_thread).build(kit));
    }
    let mut send = Button::new("Send")
        .variant(ButtonVariant::Submit)
        .disabled(empty || over || busy);
    if over {
        send = send.help("The message is longer than 64 KiB");
    } else if busy {
        send = send.help("Wait for the message to send");
    } else if empty {
        send = send.help("Write a message first");
    }
    actions = actions.child(send.on_press(send_draft).build(kit));
    column.child(actions)
}

fn stop_thread(s: &mut State) {
    stop(s);
}

fn send_draft(s: &mut State) {
    send(s);
}

fn member_chips(ink: &Ink, members: &[TeamMember]) -> El {
    let mut chips = row().w_full().gap(4.0).items_center().flex_wrap();
    for member in members.iter().take(CHIPS) {
        let name = if member.name.is_empty() {
            "Bot".to_owned()
        } else {
            member.name.clone()
        };
        let shown = name.clone();
        chips = chips.child(
            row()
                .h(22.0)
                .px(6.0)
                .gap(4.0)
                .items_center()
                .radius(6.0)
                .role("button")
                .label(format!("Mention {name}"))
                .help(format!("Mention {name}"))
                .hover(ink.text.alpha(0.06))
                .press(ink.text.alpha(0.10))
                .on_press(move |s: &mut State| insert_mention(s, &name))
                .child(super::avatar(ink, Some(&member.bot_id), &member.name, 16.0))
                .child(theme::txt(&shown, T11, ink.text).max_w(80.0).truncate()),
        );
    }
    if members.len() > CHIPS {
        chips = chips.child(theme::txt(
            &format!("+{}", members.len() - CHIPS),
            T11,
            ink.muted,
        ));
    }
    chips
}

fn audience_line(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    members: &[TeamMember],
    layer: &mut Vec<El>,
) -> El {
    let mentions = parse_mentions(&s.bots.teams.thread.draft.text, members);
    if let Some(name) = mentions.unresolved.first() {
        return theme::txt(&format!("@{name} isn't in this team"), T11, ink.danger).truncate();
    }
    if mentions.all {
        return theme::txt("To everyone", T11, ink.muted).truncate();
    }
    if !mentions.resolved.is_empty() {
        let names: Vec<&str> = mentions
            .resolved
            .iter()
            .filter_map(|index| members.get(*index))
            .map(|member| member.name.as_str())
            .collect();
        return theme::txt(&format!("To {}", names.join(", ")), T11, ink.muted).truncate();
    }
    if pending_question(s).is_some() {
        let lead = member_name(preset, &preset.roles.pm.bot_id).unwrap_or("the lead");
        return theme::txt(&format!("Answering {lead}"), T11, ink.muted).truncate();
    }
    recipient_chip(s, ink, preset, members, layer)
}

/// Who a message goes to when it names nobody: the lead unless the owner
/// picks another member, or everyone.
fn recipient_chip(
    s: &State,
    ink: &Ink,
    preset: &TeamPreset,
    members: &[TeamMember],
    layer: &mut Vec<El>,
) -> El {
    let lead = member_name(preset, &preset.roles.pm.bot_id);
    let (text, color) = match &s.bots.teams.thread.recipient {
        Recipient::Everyone => ("To everyone".to_owned(), ink.text),
        Recipient::Member(bot_id) if Some(bot_id) != Some(&preset.roles.pm.bot_id) => {
            match member_name(preset, bot_id) {
                Some(name) => (format!("To {name}"), ink.text),
                None => lead_text(lead, ink),
            }
        }
        _ => lead_text(lead, ink),
    };
    let chip = row()
        .key("team-recipient")
        .min_w(0.0)
        .h(22.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .radius(6.0)
        .fill(ink.text.alpha(0.06))
        .hover(ink.text.alpha(0.10))
        .press(ink.text.alpha(0.16))
        .role("button")
        .label(format!("Recipient: {text}"))
        .help("Who gets a message that mentions nobody. An @mention in the message wins.")
        .focusable(true)
        .focus_ring(2.0, 1.0, ink.accent)
        .on_press(|s: &mut State| {
            let chat = &mut s.bots.teams.thread;
            chat.recipient_menu = !chat.recipient_menu;
        })
        .child(theme::txt(&text, T11, color).min_w(0.0).truncate())
        .child(theme::ic(&theme::CHEVRON_DOWN, 11.0, ink.muted));
    let close = |s: &mut State| s.bots.teams.thread.recipient_menu = false;
    let mut menu = rune_kit::Menu::new("team-recipient-menu")
        .trigger(chip)
        .placement(rune_kit::Placement::TopStart)
        .open(s.bots.teams.thread.recipient_menu)
        .on_close(close);
    let picked = &s.bots.teams.thread.recipient;
    for member in members {
        let is_lead = member.bot_id == preset.roles.pm.bot_id;
        let name = if member.name.is_empty() {
            "Bot".to_owned()
        } else {
            member.name.clone()
        };
        let checked = if is_lead {
            matches!(picked, Recipient::Lead)
                || matches!(picked, Recipient::Member(id) if member_name(preset, id).is_none())
        } else {
            matches!(picked, Recipient::Member(id) if id == &member.bot_id)
        };
        let choice = if is_lead {
            Recipient::Lead
        } else {
            Recipient::Member(member.bot_id.clone())
        };
        let title = if is_lead {
            format!("{name} (lead)")
        } else {
            name
        };
        menu = menu.item(rune_kit::MenuItem::new(title).checked(checked).on_select(
            move |s: &mut State| {
                let chat = &mut s.bots.teams.thread;
                chat.recipient = choice.clone();
                chat.recipient_menu = false;
                chat.draft.focused = true;
            },
        ));
    }
    menu = menu.separator().item(
        rune_kit::MenuItem::new("Everyone")
            .checked(matches!(picked, Recipient::Everyone))
            .on_select(|s: &mut State| {
                let chat = &mut s.bots.teams.thread;
                chat.recipient = Recipient::Everyone;
                chat.recipient_menu = false;
                chat.draft.focused = true;
            }),
    );
    menu.build(&s.editor.kit, layer)
}

fn lead_text(lead: Option<&str>, ink: &Ink) -> (String, rune::Color) {
    match lead {
        Some(lead) => (format!("To {lead} (lead)"), ink.text),
        None => (
            "No lead. Choose one in Team settings.".to_owned(),
            ink.danger,
        ),
    }
}

fn worker_diff_column(s: &State, ink: &Ink) -> El {
    let kit = &s.editor.kit;
    let Some(diff) = &s.bots.teams.thread.worker_diff else {
        return col().key("team-worker-diff").grow(1.0);
    };
    let text = if diff.text.trim().is_empty() {
        "No committed changes since the worker's start.".to_owned()
    } else {
        diff.text.clone()
    };
    col()
        .key("team-worker-diff")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full()
        .padding(20.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    Button::new("Back to thread")
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut State| back_to_chat(s))
                        .build(kit),
                )
                .child(
                    theme::txt(
                        &format!("{} · {} to HEAD", diff.label, short_sha(&diff.sha)),
                        T12M,
                        ink.text,
                    )
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
                ),
        )
        .child(
            theme::txt(&text, T11, ink.text)
                .w_full()
                .min_w(0.0)
                .wrap()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        )
}

fn work_column(s: &State, ink: &Ink) -> El {
    let mut column = col()
        .key("team-work")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .w_full();
    column = column.child(
        row().w_full().px(20.0).pt(12.0).child(
            Button::new("Back to thread")
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut State| back_to_chat(s))
                .build(&s.editor.kit),
        ),
    );
    column.child(chat::transcript(s, ink, false))
}

fn parse_mentions(text: &str, members: &[TeamMember]) -> Mentions {
    let chars = blank(text);
    let len = chars.len();
    let mut mentions = Mentions::default();
    let mut i = 0;
    while i < len {
        if chars[i] != '@' || (i > 0 && is_word(chars[i - 1])) {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < len && is_word(chars[end]) {
            end += 1;
        }
        if end == start {
            i += 1;
            continue;
        }
        mentions.attempted = true;
        let token: String = chars[start..end].iter().collect();
        if token.eq_ignore_ascii_case("all") {
            mentions.all = true;
            i = end;
            continue;
        }
        let mut best: Option<(usize, usize)> = None;
        let mut ambiguous = false;
        for (index, member) in members.iter().enumerate() {
            let name: Vec<char> = member.name.chars().collect();
            if name.is_empty() || !starts_with_ignore_case(&chars[start..], &name) {
                continue;
            }
            let after = start + name.len();
            if after < len && is_word(chars[after]) {
                continue;
            }
            match best {
                Some((_, length)) if length > name.len() => {}
                Some((_, length)) if length == name.len() => ambiguous = true,
                _ => {
                    best = Some((index, name.len()));
                    ambiguous = false;
                }
            }
        }
        match best {
            Some((index, _)) if !ambiguous => {
                if !mentions.resolved.contains(&index) {
                    mentions.resolved.push(index);
                }
                i = start + members[index].name.chars().count();
            }
            _ => {
                if !mentions
                    .unresolved
                    .iter()
                    .any(|known| known.eq_ignore_ascii_case(&token))
                {
                    mentions.unresolved.push(token);
                }
                i = end;
            }
        }
    }
    mentions
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn same_char(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn starts_with_ignore_case(text: &[char], name: &[char]) -> bool {
    text.len() >= name.len()
        && text[..name.len()]
            .iter()
            .zip(name)
            .all(|(a, b)| same_char(*a, *b))
}

/// Blank fenced code, inline code, block quotes, and quoted strings so their
/// `@` signs are not read as mentions.
fn blank(text: &str) -> Vec<char> {
    let mut chars: Vec<char> = text.chars().collect();
    let len = chars.len();

    let mut line_start = 0;
    while line_start < len {
        let mut line_end = line_start;
        while line_end < len && chars[line_end] != '\n' {
            line_end += 1;
        }
        let mut first = line_start;
        while first < line_end && chars[first].is_whitespace() {
            first += 1;
        }
        if first < line_end && chars[first] == '>' {
            for ch in &mut chars[line_start..line_end] {
                *ch = ' ';
            }
        }
        line_start = line_end + 1;
    }

    let mut i = 0;
    while i < len {
        if chars[i] == '"' {
            let mut j = i + 1;
            while j < len && chars[j] != '"' && chars[j] != '\n' {
                j += 1;
            }
            if j < len && chars[j] == '"' {
                for ch in &mut chars[i..=j] {
                    *ch = ' ';
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    let mut i = 0;
    while i < len {
        if i + 2 < len && chars[i] == '`' && chars[i + 1] == '`' && chars[i + 2] == '`' {
            let mut j = i + 3;
            while j < len {
                if j + 2 < len && chars[j] == '`' && chars[j + 1] == '`' && chars[j + 2] == '`' {
                    break;
                }
                j += 1;
            }
            let end = if j + 2 < len { j + 3 } else { len };
            for ch in &mut chars[i..end] {
                *ch = ' ';
            }
            i = end;
            continue;
        }
        i += 1;
    }

    let mut i = 0;
    while i < len {
        if chars[i] == '`' {
            let mut j = i + 1;
            while j < len && chars[j] != '`' && chars[j] != '\n' {
                j += 1;
            }
            if j < len && chars[j] == '`' {
                for ch in &mut chars[i..=j] {
                    *ch = ' ';
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    chars
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Mentions {
    pub(crate) attempted: bool,
    pub(crate) all: bool,
    pub(crate) resolved: Vec<usize>,
    pub(crate) unresolved: Vec<String>,
}

#[cfg(test)]
pub(crate) fn mentions(text: &str, members: &[TeamMember]) -> Mentions {
    parse_mentions(text, members)
}
