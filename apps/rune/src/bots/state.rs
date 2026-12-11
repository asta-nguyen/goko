//! The Bots view's state: the list, the selected bot, Home items, the open
//! chat, drafts, and the pending daemon replies.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};

use app_core::error::{BridgeError, Code};
use protocol::bot::{
    BotAgent, BotAgentOptions, BotChat, BotChatHistory, BotInfo, BotItem, BotItemDetail,
    BotListEntry, BotMessage, BotSkillProjectsView, BotTurn, BotUsage, MessageKind, MessageRole,
    PermissionMode,
};
use protocol::message::Request;
use serde_json::Value;

use crate::State;
use crate::editor::backend::{self, Job, Req};

/// The setting that remembers the selected bot across restarts.
pub const SELECTED_KEY: &str = "goko.bots.selected";
/// A chat message is capped at 64 KiB, like the daemon.
pub const TEXT_CAP: usize = 64 * 1024;

pub type Reply = Receiver<Result<Value, BridgeError>>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum BotTab {
    #[default]
    Home,
    Chat,
    ProjectRuns,
    Settings,
}

#[derive(Clone, Debug)]
pub enum PendingKind {
    List,
    Create,
    Update,
    FollowAgent,
    AgentOptions(String),
    Delete(String),
    OpenChat(String),
    History(String),
    SkillsList(String),
    SkillsSet(String),
    ProjectRunStart(String),
    ProjectRunList(String),
    ProjectRunOpen(String),
    Teams(super::team_runs::Pending),
    Send,
    Cancel,
    Answer,
    Items(String),
    ItemDetail,
    AddItem,
    SetItem,
    Comment,
}

impl PendingKind {
    fn is_project_run(&self) -> bool {
        matches!(
            self,
            Self::ProjectRunStart(_) | Self::ProjectRunList(_) | Self::ProjectRunOpen(_)
        )
    }
}

pub struct ChatState {
    pub chat_id: String,
    pub messages: Vec<BotMessage>,
    pub turn: Option<BotTurn>,
    /// The assistant text streaming under `message_id`.
    pub streaming: Option<(String, String)>,
    pub permissions: Vec<protocol::bot::BotPermission>,
    pub has_more: bool,
    pub sending: bool,
    pub queued: bool,
    /// Tool rows and thoughts the user opened, by their first message id.
    pub expanded: std::collections::HashSet<String>,
    /// Open tool rows the user asked to show in full ("Show more").
    pub full: std::collections::HashSet<String>,
}

impl ChatState {
    pub(super) fn new(chat: &BotChat) -> Self {
        Self {
            chat_id: chat.chat.id.clone(),
            messages: chat.messages.clone(),
            turn: chat.turn.clone(),
            streaming: None,
            permissions: permissions_from(&chat.messages, &chat.chat.id),
            has_more: chat.messages.len() >= 100,
            sending: false,
            queued: false,
            expanded: std::collections::HashSet::new(),
            full: std::collections::HashSet::new(),
        }
    }

    fn push(&mut self, message: BotMessage) {
        match self
            .messages
            .iter()
            .position(|known| known.id == message.id)
        {
            Some(index) => self.messages[index] = message,
            None => self.messages.push(message),
        }
    }
}

pub(super) fn permissions_from(
    messages: &[BotMessage],
    chat_id: &str,
) -> Vec<protocol::bot::BotPermission> {
    let mut pending: HashMap<String, protocol::bot::BotPermission> = HashMap::new();
    for message in messages {
        if message.kind != MessageKind::Permission {
            continue;
        }
        let Some(request_id) = message.body.get("request_id").and_then(Value::as_str) else {
            continue;
        };
        if message.body.get("state").and_then(Value::as_str) == Some("pending") {
            let options = message
                .body
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| {
                            Some(protocol::bot::BotPermissionOption {
                                option_id: option.get("option_id")?.as_str()?.to_owned(),
                                name: option
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                kind: option
                                    .get("kind")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            pending.insert(
                request_id.to_owned(),
                protocol::bot::BotPermission {
                    request_id: request_id.to_owned(),
                    chat_id: chat_id.to_owned(),
                    tool_call: message
                        .body
                        .get("tool_call")
                        .cloned()
                        .unwrap_or(Value::Null),
                    options,
                },
            );
        } else {
            pending.remove(request_id);
        }
    }
    pending.into_values().collect()
}

pub struct BotForm {
    pub name: rune::edit::TextEdit,
    pub purpose: rune::edit::TextEdit,
    pub extra_args: rune::edit::TextEdit,
    pub agent_id: Option<String>,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub model_picker: rune_kit::ComboboxState,
    pub effort_picker: rune_kit::ComboboxState,
    use_offered_default: bool,
    pending_mode: Option<PermissionMode>,
    pub paused: bool,
    /// Whether the Advanced section (extra arguments) is open.
    pub advanced_open: bool,
    /// The saved bot an edit form started from.
    original: Option<BotInfo>,
}

impl BotForm {
    pub fn new(agent_id: Option<String>) -> Self {
        Self {
            name: rune::edit::TextEdit::new(""),
            purpose: rune::edit::TextEdit::new(""),
            extra_args: rune::edit::TextEdit::new(""),
            permission_mode: initial_permission(agent_id.as_deref()),
            agent_id,
            model: None,
            effort: None,
            model_picker: Default::default(),
            effort_picker: Default::default(),
            use_offered_default: true,
            pending_mode: None,
            paused: false,
            advanced_open: false,
            original: None,
        }
    }

    pub fn from_bot(bot: &BotInfo) -> Self {
        Self {
            name: rune::edit::TextEdit::new(&bot.name),
            purpose: rune::edit::TextEdit::new(&bot.purpose),
            extra_args: rune::edit::TextEdit::new(bot.extra_args.join(" ")),
            agent_id: Some(bot.agent_id.clone()),
            permission_mode: bot.permission_mode,
            model: bot.model.clone(),
            effort: bot.effort.clone(),
            model_picker: Default::default(),
            effort_picker: Default::default(),
            use_offered_default: false,
            pending_mode: None,
            paused: bot.paused,
            advanced_open: !bot.extra_args.is_empty(),
            original: Some(bot.clone()),
        }
    }

    /// Whether saving an edit form would change the saved bot; a new form
    /// always counts as changed.
    pub fn changed(&self) -> bool {
        let Some(bot) = &self.original else {
            return true;
        };
        self.name.text.trim() != bot.name
            || self.purpose.text.trim() != bot.purpose
            || self.extra_args.text.trim() != bot.extra_args.join(" ")
            || self.agent_id.as_deref() != Some(bot.agent_id.as_str())
            || self.permission_mode != bot.permission_mode
            || self.model != bot.model
            || self.effort != bot.effort
            || self.paused != bot.paused
    }
}

fn initial_permission(_agent_id: Option<&str>) -> PermissionMode {
    PermissionMode::FullAccess
}

pub enum AgentOptionsState {
    Loading,
    Ready(BotAgentOptions),
    Failed(BotAgentOptions),
}

impl AgentOptionsState {
    pub fn options(&self) -> Option<&BotAgentOptions> {
        match self {
            Self::Loading => None,
            Self::Ready(options) | Self::Failed(options) => Some(options),
        }
    }
}

pub enum Dialog {
    Create(BotForm),
    Edit { bot_id: String, form: BotForm },
    Delete { bot_id: String, delete_home: bool },
}

pub struct ItemForm {
    pub title: rune::edit::TextEdit,
    pub description: rune::edit::TextEdit,
    pub done_means: rune::edit::TextEdit,
}

impl Default for ItemForm {
    fn default() -> Self {
        Self {
            title: rune::edit::TextEdit::new(""),
            description: rune::edit::TextEdit::new(""),
            done_means: rune::edit::TextEdit::new(""),
        }
    }
}

#[derive(Default)]
pub struct BotsState {
    pub list: Vec<BotListEntry>,
    pub selected: Option<String>,
    /// The saved selection, applied once the list arrives.
    pub saved_selection: Option<String>,
    pub tab: BotTab,
    pub drafts: HashMap<String, rune::edit::TextEdit>,
    pub chat: Option<ChatState>,
    pub project_runs: super::project_runs::ProjectRunsState,
    pub teams: super::team_runs::TeamsState,
    pub skills: super::project_skills::SkillsState,
    pub options: HashMap<String, AgentOptionsState>,
    pub usage: HashMap<String, BotUsage>,
    pub items: Vec<BotItem>,
    pub item_detail: Option<BotItemDetail>,
    pub selected_item: Option<i64>,
    pub item_form: Option<ItemForm>,
    pub item_comment: rune::edit::TextEdit,
    pub pending: Vec<(PendingKind, Reply)>,
    pub error: Option<String>,
    pub dialog_error: Option<String>,
    pub loaded: bool,
    pub dialog: Option<Dialog>,
    /// The requests the view built, for the tests.
    #[cfg(test)]
    pub sent: Vec<Request>,
}

impl BotsState {
    pub(super) fn visible_chat(&self) -> Option<&ChatState> {
        if self.teams.open {
            self.teams.chat.as_ref()
        } else if self.tab == BotTab::ProjectRuns {
            self.project_runs.chat.as_ref()
        } else {
            self.chat.as_ref()
        }
    }

    fn visible_chat_mut(&mut self) -> Option<&mut ChatState> {
        if self.teams.open {
            self.teams.chat.as_mut()
        } else if self.tab == BotTab::ProjectRuns {
            self.project_runs.chat.as_mut()
        } else {
            self.chat.as_mut()
        }
    }

    fn chat_mut(&mut self, id: &str) -> Option<&mut ChatState> {
        if self
            .teams
            .chat
            .as_ref()
            .is_some_and(|chat| chat.chat_id == id)
        {
            self.teams.chat.as_mut()
        } else if self.chat.as_ref().is_some_and(|chat| chat.chat_id == id) {
            self.chat.as_mut()
        } else {
            self.project_runs
                .chat
                .as_mut()
                .filter(|chat| chat.chat_id == id)
        }
    }
    pub fn entry(&self, bot_id: &str) -> Option<&BotListEntry> {
        self.list.iter().find(|entry| entry.bot.id == bot_id)
    }

    pub fn selected_entry(&self) -> Option<&BotListEntry> {
        self.selected.as_deref().and_then(|id| self.entry(id))
    }

    pub fn draft(&mut self, bot_id: &str) -> &mut rune::edit::TextEdit {
        self.drafts
            .entry(bot_id.to_owned())
            .or_insert_with(|| rune::edit::TextEdit::new(""))
    }

    /// The draft for display, without creating one.
    pub fn draft_ref(&self, bot_id: &str) -> &rune::edit::TextEdit {
        static EMPTY: std::sync::OnceLock<rune::edit::TextEdit> = std::sync::OnceLock::new();
        self.drafts
            .get(bot_id)
            .unwrap_or_else(|| EMPTY.get_or_init(|| rune::edit::TextEdit::new("")))
    }

    /// The create or edit form currently open.
    pub fn form_mut(&mut self) -> Option<&mut BotForm> {
        match &mut self.dialog {
            Some(Dialog::Create(form)) | Some(Dialog::Edit { form, .. }) => Some(form),
            _ => None,
        }
    }

    fn form_agent(&self) -> Option<&str> {
        match &self.dialog {
            Some(Dialog::Create(form)) | Some(Dialog::Edit { form, .. }) => {
                form.agent_id.as_deref()
            }
            _ => None,
        }
    }

    /// Flip the delete dialog's "remove the home folder too" choice.
    pub fn toggle_delete_home(&mut self) {
        if let Some(Dialog::Delete { delete_home, .. }) = &mut self.dialog {
            *delete_home = !*delete_home;
        }
    }

    /// Open or close one tool row or thought.
    pub fn toggle_expanded(&mut self, message_id: &str) {
        if let Some(chat) = self.visible_chat_mut()
            && !chat.expanded.remove(message_id)
        {
            chat.expanded.insert(message_id.to_owned());
        }
    }

    /// Show an open tool row in full, or truncate it again.
    pub fn toggle_full(&mut self, message_id: &str) {
        if let Some(chat) = self.visible_chat_mut()
            && !chat.full.remove(message_id)
        {
            chat.full.insert(message_id.to_owned());
        }
    }

    pub fn restore_selection(&mut self, value: &str) {
        if !value.is_empty() {
            self.saved_selection = Some(value.to_owned());
            if self.selected.is_none() {
                self.selected = Some(value.to_owned());
            }
        }
    }

    pub fn ensure_selection(&mut self) {
        if self.teams.open {
            return;
        }
        let valid = self
            .selected
            .as_deref()
            .is_some_and(|id| self.list.iter().any(|entry| entry.bot.id == id));
        if valid {
            return;
        }
        let saved = self
            .saved_selection
            .as_deref()
            .filter(|id| self.list.iter().any(|entry| entry.bot.id == *id));
        self.selected = saved
            .map(str::to_owned)
            .or_else(|| self.list.first().map(|entry| entry.bot.id.clone()));
    }
}

pub(super) fn call(
    s: &mut State,
    kind: PendingKind,
    build: impl Fn(u64) -> Request + Send + 'static,
) {
    #[cfg(test)]
    let record = build(0);
    let Some(reply) = s.daemon.call_json::<Value>(build) else {
        if let PendingKind::AgentOptions(agent_id) = kind {
            finish_options(
                s,
                agent_id,
                Err(BridgeError::new(
                    Code::Disconnected,
                    "The daemon is not reachable.",
                )),
            );
            return;
        }
        if kind.is_project_run() {
            super::project_runs::apply_reply(
                s,
                kind,
                Err(BridgeError::new(
                    Code::Disconnected,
                    "The daemon is not reachable.",
                )),
            );
            return;
        }
        if let PendingKind::Teams(kind) = kind {
            super::team_runs::reply(
                s,
                kind,
                Err(BridgeError::new(
                    Code::Disconnected,
                    "The daemon is not reachable.",
                )),
            );
            return;
        }
        if let PendingKind::SkillsList(bot_id) | PendingKind::SkillsSet(bot_id) = kind {
            finish_skills(
                s,
                bot_id,
                false,
                Err(BridgeError::new(
                    Code::Disconnected,
                    "The daemon is not reachable.",
                )),
            );
            return;
        }
        s.bots.error = Some("the daemon is not reachable".into());
        return;
    };
    #[cfg(test)]
    s.bots.sent.push(record);
    s.bots.pending.push((kind, reply));
}

/// New bot: the form with the first enabled ACP agent chosen.
pub fn open_new(s: &mut State) {
    let agent = default_agent(&s.editor.acp.agents);
    open_create(s, agent);
}

/// The agent a new bot starts on: the first enabled agent that is installed,
/// so the form doesn't open on an error, else the first enabled one.
pub(crate) fn default_agent(agents: &[app_core::acp::AcpAgent]) -> Option<String> {
    let enabled = || agents.iter().filter(|agent| agent.enabled);
    enabled()
        .find(|agent| agent.available)
        .or_else(|| enabled().next())
        .map(|agent| agent.id.clone())
}

pub fn open_create(s: &mut State, agent: Option<String>) {
    s.bots.dialog = Some(Dialog::Create(BotForm::new(agent)));
    s.bots.dialog_error = None;
    request_agent_options(s, false);
}

pub fn open_edit(s: &mut State, bot: &BotInfo) {
    s.bots.dialog = Some(Dialog::Edit {
        bot_id: bot.id.clone(),
        form: BotForm::from_bot(bot),
    });
    s.bots.dialog_error = None;
    request_agent_options(s, false);
    if s.daemon.supports_bot_skills() {
        s.bots.skills = Default::default();
        request_skill_projects(s, &bot.id, None, PendingKind::SkillsList(bot.id.clone()));
    }
}

/// Reload the selected bot's linked projects after a Settings change.
pub fn refresh_skill_projects(s: &mut State) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    request_skill_projects(s, &bot_id, None, PendingKind::SkillsList(bot_id.clone()));
}

/// Show the project picker without saving anything.
pub fn open_skill_picker(s: &mut State) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    s.bots.skills.picking = true;
    s.bots.skills.error = None;
    request_skill_projects(s, &bot_id, None, PendingKind::SkillsList(bot_id.clone()));
}

/// Close the picker and drop any preview.
pub fn close_skill_picker(s: &mut State) {
    s.bots.skills.picking = false;
    refresh_skill_projects(s);
}

/// Ask for one registered project's skill metadata without linking it.
pub fn preview_skill_project(s: &mut State, project_id: &str) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    request_skill_projects(
        s,
        &bot_id,
        Some(project_id),
        PendingKind::SkillsList(bot_id.clone()),
    );
}

/// Link or unlink one project; the reply carries the updated list.
pub fn set_skill_project(s: &mut State, project_id: &str, linked: bool) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    if s.bots.skills.pending {
        return;
    }
    s.bots.skills.pending = true;
    s.bots.skills.error = None;
    let project_id = project_id.to_owned();
    call(s, PendingKind::SkillsSet(bot_id.clone()), move |id| {
        Request::BotSkillProjectsSet {
            id,
            bot_id: bot_id.clone(),
            project_id: project_id.clone(),
            linked,
        }
    });
}

fn request_skill_projects(s: &mut State, bot_id: &str, preview: Option<&str>, kind: PendingKind) {
    if s.bots.skills.pending {
        return;
    }
    s.bots.skills.pending = true;
    s.bots.skills.error = None;
    let bot_id = bot_id.to_owned();
    let preview = preview.map(str::to_owned);
    call(s, kind, move |id| Request::BotSkillProjectsList {
        id,
        bot_id: bot_id.clone(),
        project_id: preview.clone(),
    });
}

fn finish_skills(
    s: &mut State,
    bot_id: String,
    close_picker: bool,
    reply: Result<Value, BridgeError>,
) {
    if s.bots.selected.as_deref() != Some(bot_id.as_str()) {
        return;
    }
    s.bots.skills.pending = false;
    match reply.and_then(|value| {
        serde_json::from_value::<BotSkillProjectsView>(value)
            .map_err(|_| BridgeError::new(Code::Disconnected, malformed()))
    }) {
        Ok(view) => {
            s.bots.skills.loaded = Some(view);
            s.bots.skills.error = None;
            if close_picker {
                s.bots.skills.picking = false;
            }
        }
        Err(error) => s.bots.skills.error = Some(error.message),
    }
}

/// Switch the selected bot's tab: Chat opens the chat, Settings loads the
/// bot into the edit form, and leaving Settings drops the unsaved form.
pub fn set_tab(s: &mut State, tab: BotTab) {
    s.bots.tab = tab;
    if tab != BotTab::Settings
        && matches!(
            s.bots.dialog,
            Some(Dialog::Edit { .. } | Dialog::Delete { .. })
        )
    {
        s.bots.dialog = None;
        s.bots.dialog_error = None;
    }
    if tab == BotTab::ProjectRuns {
        super::project_runs::refresh(s);
    }
    if tab == BotTab::Chat
        && s.bots.chat.is_none()
        && let Some(bot_id) = s.bots.selected.clone()
    {
        request_open_chat(s, &bot_id);
    }
    sync_settings(s);
}

/// With the Settings tab showing and no form open, load the selected bot.
pub fn sync_settings(s: &mut State) {
    if s.bots.teams.open {
        return;
    }
    if s.bots.tab == BotTab::Settings
        && s.bots.dialog.is_none()
        && let Some(bot) = s.bots.selected_entry().map(|entry| entry.bot.clone())
    {
        open_edit(s, &bot);
    }
}

/// Cancel the open form or delete confirmation.
pub fn close_dialog(s: &mut State) {
    let created = matches!(s.bots.dialog, Some(Dialog::Create(_)));
    s.bots.dialog = None;
    s.bots.dialog_error = None;
    if created {
        super::team_form::cancel_create(s);
    }
    sync_settings(s);
}

pub fn open_delete(s: &mut State, bot_id: &str) {
    super::project_runs::refresh_list(s);
    s.bots.dialog = Some(Dialog::Delete {
        bot_id: bot_id.to_owned(),
        delete_home: false,
    });
    s.bots.dialog_error = None;
}

pub fn switch_agent(s: &mut State, agent: &str) {
    let ready = matches!(s.bots.options.get(agent), Some(AgentOptionsState::Ready(_)));
    if let Some(form) = s.bots.form_mut()
        && form.agent_id.as_deref() != Some(agent)
    {
        form.agent_id = Some(agent.to_owned());
        form.model = None;
        form.effort = None;
        form.model_picker.close();
        form.effort_picker.close();
        form.use_offered_default = true;
        if !ready {
            // While options are pending, saving uses the new agent's default.
            form.pending_mode = Some(form.permission_mode);
            form.permission_mode = initial_permission(Some(agent));
        }
        request_agent_options(s, false);
    }
}

pub fn request_agent_options(s: &mut State, refresh: bool) {
    let Some(agent_id) = s.bots.form_agent().map(str::to_owned) else {
        return;
    };
    request_options(s, &agent_id, refresh);
}

/// Probes an agent's models, efforts and permission modes; the team form uses this too.
pub fn request_options(s: &mut State, agent_id: &str, refresh: bool) {
    let Some(agent) = selected_agent(s, Some(agent_id)) else {
        return;
    };
    if !refresh {
        match s.bots.options.get(&agent.id) {
            Some(AgentOptionsState::Ready(_)) => {
                select_offered_default(&mut s.bots, &agent.id);
                return;
            }
            Some(AgentOptionsState::Loading) => return,
            _ => {}
        }
    }
    let agent_id = agent.id.clone();
    s.bots
        .options
        .insert(agent_id.clone(), AgentOptionsState::Loading);
    call(s, PendingKind::AgentOptions(agent_id), move |id| {
        Request::BotAgentOptions {
            id,
            agent: agent.clone(),
            refresh,
        }
    });
}

fn select_offered_default(bots: &mut BotsState, id: &str) {
    let Some(options) = bots.options.get(id).and_then(AgentOptionsState::options) else {
        return;
    };
    let default = options.default_permission_mode;
    if !options.permission_modes.contains(&default) {
        return;
    }
    if let Some(form) = match &mut bots.dialog {
        Some(Dialog::Create(form)) | Some(Dialog::Edit { form, .. }) => Some(form),
        _ => None,
    } && form.use_offered_default
        && form.agent_id.as_deref() == Some(id)
    {
        let preferred = form.pending_mode.take().unwrap_or(form.permission_mode);
        form.permission_mode = if options.permission_modes.contains(&preferred) {
            preferred
        } else {
            default
        };
    }
}

fn finish_options(s: &mut State, agent_id: String, reply: Result<Value, BridgeError>) {
    let result = reply.and_then(|value| {
        serde_json::from_value::<BotAgentOptions>(value)
            .map_err(|_| BridgeError::new(Code::Disconnected, malformed()))
    });
    let options = result.unwrap_or_else(|error| BotAgentOptions {
        agent_id: agent_id.clone(),
        models: Vec::new(),
        current_model: None,
        efforts: Vec::new(),
        current_effort: None,
        permission_modes: Vec::new(),
        default_permission_mode: initial_permission(Some(&agent_id)),
        error: Some(error.message),
        hint: error.hint,
    });
    let state = if options.error.is_some() {
        AgentOptionsState::Failed(options)
    } else {
        AgentOptionsState::Ready(options)
    };
    s.bots.options.insert(agent_id.clone(), state);
    select_offered_default(&mut s.bots, &agent_id);
}

pub fn request_list(s: &mut State) {
    call(s, PendingKind::List, |id| Request::BotList { id });
}

pub fn request_items(s: &mut State, bot_id: &str) {
    let bot_id = bot_id.to_owned();
    call(s, PendingKind::Items(bot_id.clone()), move |id| {
        Request::BotItemList {
            id,
            bot_id: bot_id.clone(),
            include_closed: true,
        }
    });
}

pub fn request_open_chat(s: &mut State, bot_id: &str) {
    let bot_id = bot_id.to_owned();
    call(s, PendingKind::OpenChat(bot_id.clone()), move |id| {
        Request::BotChatOpen {
            id,
            bot_id: bot_id.clone(),
        }
    });
}

/// On a (re)connect: reload the list and the open chat, as the design asks.
pub fn on_connected(s: &mut State) {
    if !s.daemon.supports_bots() {
        return;
    }
    request_list(s);
    if s.daemon.supports_teams() {
        super::team_runs::refresh(s);
    }
    if let Some(bot_id) = s.bots.selected.clone() {
        request_open_chat(s, &bot_id);
        request_items(s, &bot_id);
    }
    if s.bots.tab == BotTab::ProjectRuns {
        super::project_runs::refresh(s);
    }
}

pub fn select_bot(s: &mut State, bot_id: &str) {
    let leaving_team = s.bots.teams.open;
    s.bots.teams.open = false;
    s.bots.teams.selected_team = None;
    s.bots.teams.form = None;
    s.bots.teams.pane = super::team_runs::TeamPane::Chat;
    s.bots.teams.thread = Default::default();
    if !leaving_team && s.bots.selected.as_deref() == Some(bot_id) {
        return;
    }
    s.bots.selected = Some(bot_id.to_owned());
    s.bots.chat = None;
    s.bots.project_runs.select_other_bot();
    s.bots.items.clear();
    s.bots.item_detail = None;
    s.bots.selected_item = None;
    s.bots.item_form = None;
    s.bots.dialog = None;
    let _ = backend::enqueue(
        &mut s.editor.backend,
        Job::project(Req::SetSetting {
            key: SELECTED_KEY.to_string(),
            value: bot_id.to_owned(),
        }),
    );
    request_open_chat(s, bot_id);
    request_items(s, bot_id);
    if s.bots.tab == BotTab::ProjectRuns {
        super::project_runs::refresh(s);
    }
    sync_settings(s);
}

/// Test hook: apply one Teams reply without a live daemon.
#[cfg(test)]
pub(crate) fn feed_teams(s: &mut State, kind: super::team_runs::Pending, value: Value) {
    super::team_runs::reply(s, kind, Ok(value));
}

/// Test hook: apply one team chat reply without a live daemon.
#[cfg(test)]
pub(crate) fn feed_chat(s: &mut State, kind: super::team_chat::Pending, value: Value) {
    super::team_runs::reply(s, super::team_runs::Pending::Chat(kind), Ok(value));
}

/// Test hook: apply one team chat error without a live daemon.
#[cfg(test)]
pub(crate) fn feed_chat_error(s: &mut State, kind: super::team_chat::Pending, error: BridgeError) {
    super::team_runs::reply(s, super::team_runs::Pending::Chat(kind), Err(error));
}

/// Test hook: apply one Start sheet reply without a live daemon.
#[cfg(test)]
pub(crate) fn feed_start(s: &mut State, kind: super::team_chat_start::Pending, value: Value) {
    super::team_runs::reply(s, super::team_runs::Pending::Start(kind), Ok(value));
}

/// Poll the pending bot replies. Returns whether anything changed.
pub fn poll(s: &mut State) -> bool {
    super::team_presets::ensure_loaded(s);
    if s.bots.pending.is_empty() {
        return false;
    }
    let mut done = Vec::new();
    for (index, (kind, reply)) in s.bots.pending.iter().enumerate() {
        match reply.try_recv() {
            Ok(result) => done.push((index, kind.clone(), result)),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => done.push((
                index,
                kind.clone(),
                Err(BridgeError::new(
                    Code::Disconnected,
                    "the connection to gokod was lost",
                )),
            )),
        }
    }
    let mut indices: Vec<usize> = done.iter().map(|(index, _, _)| *index).collect();
    indices.sort_unstable();
    for index in indices.into_iter().rev() {
        s.bots.pending.remove(index);
    }
    let changed = !done.is_empty();
    for (_, kind, result) in done {
        apply_reply(s, kind, result);
    }
    changed
}

fn apply_reply(s: &mut State, kind: PendingKind, result: Result<Value, BridgeError>) {
    if let PendingKind::Teams(kind) = kind {
        super::team_runs::reply(s, kind, result);
        return;
    }
    if let PendingKind::SkillsList(bot_id) = kind {
        finish_skills(s, bot_id, false, result);
        return;
    }
    if let PendingKind::SkillsSet(bot_id) = kind {
        finish_skills(s, bot_id, true, result);
        return;
    }
    if kind.is_project_run() {
        super::project_runs::apply_reply(s, kind, result);
        return;
    }
    if let PendingKind::AgentOptions(agent_id) = kind {
        finish_options(s, agent_id, result);
        return;
    }
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            s.bots.error = Some(error.message.clone());
            s.bots.dialog_error = Some(error.message);
            return;
        }
    };
    match kind {
        PendingKind::List => match parse::<protocol::bot::BotList>(value) {
            Some(list) => {
                s.bots.list = list.bots;
                s.bots.loaded = true;
                s.bots.ensure_selection();
                s.bots.error = None;
            }
            None => s.bots.error = Some(malformed()),
        },
        PendingKind::Create => match parse::<BotInfo>(value) {
            Some(bot) => {
                if super::team_form::take_created_bot(s, &bot) {
                    request_list(s);
                } else {
                    s.bots.dialog = None;
                    s.bots.dialog_error = None;
                    s.bots.selected = Some(bot.id.clone());
                    s.bots.saved_selection = Some(bot.id.clone());
                    s.bots.tab = BotTab::Chat;
                    s.bots.chat = None;
                    request_list(s);
                    request_open_chat(s, &bot.id);
                    request_items(s, &bot.id);
                }
            }
            None => s.bots.dialog_error = Some(malformed()),
        },
        PendingKind::AgentOptions(_) => unreachable!("handled before generic replies"),
        PendingKind::Update | PendingKind::FollowAgent => match parse::<BotInfo>(value) {
            Some(bot) => {
                if matches!(kind, PendingKind::Update) {
                    s.bots.dialog = None;
                    s.bots.dialog_error = None;
                    if s.bots.tab == BotTab::Settings
                        && s.bots.selected.as_deref() == Some(bot.id.as_str())
                    {
                        open_edit(s, &bot);
                    }
                }
                request_list(s);
                if s.bots.selected.as_deref() == Some(bot.id.as_str()) {
                    request_open_chat(s, &bot.id);
                    request_items(s, &bot.id);
                }
            }
            None => s.bots.dialog_error = Some(malformed()),
        },
        PendingKind::Delete(bot_id) => {
            s.bots.dialog = None;
            s.bots.dialog_error = None;
            if s.bots.selected.as_deref() == Some(bot_id.as_str()) {
                s.bots.selected = None;
                s.bots.saved_selection = None;
                s.bots.tab = BotTab::Home;
                s.bots.chat = None;
                s.bots.items.clear();
                s.bots.item_detail = None;
            }
            request_list(s);
            super::team_presets::refresh(s);
        }
        PendingKind::OpenChat(bot_id) => match parse::<BotChat>(value) {
            Some(chat) => {
                if let Some(usage) = &chat.usage {
                    s.bots.usage.insert(chat.chat.id.clone(), usage.clone());
                } else {
                    s.bots.usage.remove(&chat.chat.id);
                }
                if s.bots.selected.as_deref() == Some(bot_id.as_str()) {
                    s.bots.chat = Some(ChatState::new(&chat));
                }
            }
            None => s.bots.error = Some(malformed()),
        },
        PendingKind::History(chat_id) => match parse::<BotChatHistory>(value) {
            Some(history) => {
                if let Some(chat) = s.bots.chat_mut(&chat_id) {
                    let mut older = history.messages;
                    older.extend(std::mem::take(&mut chat.messages));
                    let mut seen = std::collections::HashSet::new();
                    chat.messages = older
                        .into_iter()
                        .filter(|message| seen.insert(message.id.clone()))
                        .collect();
                    chat.has_more = history.has_more;
                }
            }
            None => s.bots.error = Some(malformed()),
        },
        PendingKind::Send => {
            let reply = parse::<protocol::bot::BotSendReply>(value);
            if let Some(chat) = &mut s.bots.chat {
                chat.sending = false;
                if let Some(reply) = reply {
                    chat.queued = chat
                        .turn
                        .as_ref()
                        .is_some_and(|turn| turn.turn_id != reply.turn_id);
                }
            }
        }
        PendingKind::Cancel | PendingKind::Answer => {}
        PendingKind::ProjectRunStart(_)
        | PendingKind::ProjectRunList(_)
        | PendingKind::ProjectRunOpen(_) => unreachable!("project run replies handled above"),
        PendingKind::SkillsList(_) | PendingKind::SkillsSet(_) => {
            unreachable!("skill replies handled above")
        }
        PendingKind::Teams(_) => unreachable!("team replies handled above"),
        PendingKind::Items(bot_id) => {
            #[derive(serde::Deserialize)]
            struct Items {
                items: Vec<BotItem>,
            }
            match parse::<Items>(value) {
                Some(mut items) => {
                    if s.bots.selected.as_deref() == Some(bot_id.as_str()) {
                        sort_items(&mut items.items);
                        s.bots.items = items.items;
                    }
                }
                None => s.bots.error = Some(malformed()),
            }
        }
        PendingKind::ItemDetail => match parse::<BotItemDetail>(value) {
            Some(detail) => {
                s.bots.selected_item = Some(detail.item.number);
                s.bots.item_detail = Some(detail);
            }
            None => s.bots.error = Some(malformed()),
        },
        PendingKind::AddItem => match parse::<BotItem>(value) {
            Some(item) => {
                s.bots.item_form = None;
                if let Some(bot_id) = s.bots.selected.clone() {
                    request_items(s, &bot_id);
                    request_item(s, &bot_id, item.number);
                }
            }
            None => s.bots.error = Some(malformed()),
        },
        PendingKind::SetItem | PendingKind::Comment => match parse::<BotItem>(value) {
            Some(item) => {
                if let Some(bot_id) = s.bots.selected.clone() {
                    request_items(s, &bot_id);
                    request_item(s, &bot_id, item.number);
                }
            }
            None => s.bots.error = Some(malformed()),
        },
    }
}

fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Option<T> {
    serde_json::from_value(value).ok()
}

fn status_rank(status: protocol::bot::ItemStatus) -> u8 {
    match status {
        protocol::bot::ItemStatus::NeedsYou => 0,
        protocol::bot::ItemStatus::InProgress => 1,
        protocol::bot::ItemStatus::Planned => 2,
        protocol::bot::ItemStatus::Waiting => 3,
        protocol::bot::ItemStatus::Done | protocol::bot::ItemStatus::Cancelled => 4,
    }
}

fn sort_items(items: &mut [protocol::bot::BotItem]) {
    items.sort_by_key(|item| (status_rank(item.status), item.number));
}

fn malformed() -> String {
    "the daemon's answer did not fit the expected shape".to_owned()
}

/// Apply one bot event to the view.
pub fn apply_event(s: &mut State, event: protocol::message::Event) {
    use protocol::message::Event;
    match event {
        Event::BotTeamRunChanged { run_id, revision } => {
            super::team_runs::event(s, &run_id, revision)
        }
        Event::BotTeamThreadChanged {
            thread_id,
            team_id,
            seq: _,
        } => super::team_chat::thread_event(s, &thread_id, &team_id),
        Event::BotProjectRunChanged { run } => super::project_runs::apply_event(s, run),
        Event::BotChatUsage { chat_id, usage } => {
            s.bots.usage.insert(chat_id, usage);
        }
        Event::BotUpdated { bot } => {
            match s.bots.list.iter_mut().find(|entry| entry.bot.id == bot.id) {
                Some(entry) => entry.bot = bot,
                None => s.bots.list.push(BotListEntry {
                    last_activity_at: bot.updated_at,
                    bot,
                    turn: None,
                    needs_you: 0,
                }),
            }
            s.bots.ensure_selection();
            super::team_presets::refresh(s);
        }
        Event::BotChatMessage { chat_id, message } => {
            let Some(chat) = s.bots.chat_mut(&chat_id) else {
                return;
            };
            if chat.chat_id != chat_id {
                return;
            }
            if message.kind == MessageKind::Permission {
                let request_id = message
                    .body
                    .get("request_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let state = message.body.get("state").and_then(Value::as_str);
                if state == Some("pending") {
                    if let Some(request) =
                        permissions_from(std::slice::from_ref(&message), &chat_id)
                            .into_iter()
                            .next()
                    {
                        chat.permissions.push(request);
                    }
                } else {
                    chat.permissions
                        .retain(|request| request.request_id != request_id);
                }
            }
            if message.kind == MessageKind::Text
                && message.role == MessageRole::Assistant
                && chat
                    .streaming
                    .as_ref()
                    .is_some_and(|(id, _)| *id == message.id)
            {
                chat.streaming = None;
            }
            chat.push(message);
        }
        Event::BotChatDelta {
            chat_id,
            message_id,
            text,
        } => {
            let Some(chat) = s.bots.chat_mut(&chat_id) else {
                return;
            };
            if chat.chat_id != chat_id {
                return;
            }
            match &mut chat.streaming {
                Some((id, body)) if *id == message_id => body.push_str(&text),
                _ => chat.streaming = Some((message_id, text)),
            }
        }
        Event::BotChatTurn { chat_id, turn } => {
            let ended = matches!(
                turn.status,
                protocol::bot::TurnStatus::Done
                    | protocol::bot::TurnStatus::Cancelled
                    | protocol::bot::TurnStatus::Error
                    | protocol::bot::TurnStatus::Interrupted
            );
            if let Some(entry) = s
                .bots
                .list
                .iter_mut()
                .find(|entry| entry.bot.chat_id == chat_id)
            {
                entry.turn = Some(turn.clone());
            }
            let Some(chat) = s.bots.chat_mut(&chat_id) else {
                return;
            };
            chat.turn = Some(turn);
            if ended {
                chat.streaming = None;
                chat.queued = false;
            }
        }
        Event::BotPermissionRequest { chat_id, request } => {
            super::team_chat::permission_requested(s, &chat_id, &request);
            if let Some(chat) = s.bots.chat_mut(&chat_id)
                && chat.chat_id == chat_id
                && !chat
                    .permissions
                    .iter()
                    .any(|known| known.request_id == request.request_id)
            {
                chat.permissions.push(request);
            }
            // The list's Needs-you badge counts open cards.
            request_list(s);
        }
        Event::BotPermissionClosed {
            chat_id,
            request_id,
        } => {
            super::team_chat::permission_closed(s, &chat_id, &request_id);
            if let Some(chat) = s.bots.chat_mut(&chat_id)
                && chat.chat_id == chat_id
            {
                chat.permissions
                    .retain(|request| request.request_id != request_id);
            }
            request_list(s);
        }
        Event::BotItemUpdated { item } => {
            if let Some(known) = s.bots.items.iter_mut().find(|known| known.id == item.id) {
                *known = item.clone();
            } else {
                s.bots.items.push(item.clone());
            }
            sort_items(&mut s.bots.items);
            if let Some(detail) = &mut s.bots.item_detail
                && detail.item.id == item.id
            {
                detail.item = item;
            }
            // The list's Needs-you badge counts `needs_you` items.
            request_list(s);
        }
        _ => {}
    }
}

pub fn request_item(s: &mut State, bot_id: &str, number: i64) {
    let bot_id = bot_id.to_owned();
    call(s, PendingKind::ItemDetail, move |id| Request::BotItemGet {
        id,
        bot_id: bot_id.clone(),
        number,
    });
}

pub fn open_item(s: &mut State, number: i64) {
    if let Some(bot_id) = s.bots.selected.clone() {
        request_item(s, &bot_id, number);
    }
}

pub fn load_history(s: &mut State) {
    let (Some(bot_id), Some(chat)) = (s.bots.selected.clone(), s.bots.visible_chat()) else {
        return;
    };
    let Some(first) = chat.messages.first() else {
        return;
    };
    let chat_id = chat.chat_id.clone();
    let before_seq = first.seq;
    call(s, PendingKind::History(chat_id.clone()), move |id| {
        Request::BotChatHistory {
            id,
            bot_id: bot_id.clone(),
            chat_id: chat_id.clone(),
            before_seq: Some(before_seq),
            limit: Some(100),
        }
    });
}

pub fn send_draft(s: &mut State) {
    let (Some(bot_id), Some(chat)) = (s.bots.selected.clone(), &s.bots.chat) else {
        return;
    };
    let chat_id = chat.chat_id.clone();
    let text = s.bots.draft(&bot_id).text.clone();
    if text.trim().is_empty() {
        return;
    }
    if text.len() > TEXT_CAP {
        s.bots.error = Some("the message is longer than 64 KiB".into());
        return;
    }
    s.bots.draft(&bot_id).text.clear();
    if let Some(chat) = &mut s.bots.chat {
        chat.sending = true;
        chat.queued = chat.turn.is_some();
    }
    call(s, PendingKind::Send, move |id| Request::BotChatSend {
        id,
        bot_id: bot_id.clone(),
        chat_id: chat_id.clone(),
        text: text.clone(),
    });
}

/// The composer's Enter: send; Shift+Enter inserts a newline.
pub fn composer_key(s: &mut State, bot_id: &str, key: &rune::KeyEvent) -> bool {
    if key.key != rune::Key::Enter {
        return false;
    }
    if key.mods.shift {
        s.bots.draft(bot_id).insert("\n");
    } else {
        send_draft(s);
    }
    true
}

pub fn cancel_turn(s: &mut State) {
    let (Some(bot_id), Some(chat)) = (s.bots.selected.clone(), s.bots.visible_chat()) else {
        return;
    };
    let chat_id = chat.chat_id.clone();
    call(s, PendingKind::Cancel, move |id| Request::BotChatCancel {
        id,
        bot_id: bot_id.clone(),
        chat_id: chat_id.clone(),
    });
}

pub fn answer_permission(s: &mut State, request_id: &str, option_id: Option<&str>) {
    let bot_id = if s.bots.teams.open {
        s.bots.teams.chat_bot.clone()
    } else {
        s.bots.selected.clone()
    };
    let (Some(bot_id), Some(chat)) = (bot_id, s.bots.visible_chat()) else {
        return;
    };
    let chat_id = chat.chat_id.clone();
    answer_permission_for(s, &bot_id, &chat_id, request_id, option_id);
}

/// Answer a permission card in `chat_id`, whichever view renders it.
pub fn answer_permission_for(
    s: &mut State,
    bot_id: &str,
    chat_id: &str,
    request_id: &str,
    option_id: Option<&str>,
) {
    answer_permission_for_inner(s, bot_id, chat_id, request_id, option_id, false);
}

/// Answer a card and also allow the identical later request from this worker.
pub fn answer_permission_for_worker(
    s: &mut State,
    bot_id: &str,
    chat_id: &str,
    request_id: &str,
    option_id: Option<&str>,
) {
    answer_permission_for_inner(s, bot_id, chat_id, request_id, option_id, true);
}

fn answer_permission_for_inner(
    s: &mut State,
    bot_id: &str,
    chat_id: &str,
    request_id: &str,
    option_id: Option<&str>,
    for_worker: bool,
) {
    let bot_id = bot_id.to_owned();
    let chat_id = chat_id.to_owned();
    let request_id = request_id.to_owned();
    let option_id = option_id.map(str::to_owned);
    call(s, PendingKind::Answer, move |id| {
        Request::BotPermissionAnswer {
            id,
            bot_id: bot_id.clone(),
            chat_id: chat_id.clone(),
            request_id: request_id.clone(),
            option_id: option_id.clone(),
            for_worker,
        }
    });
}

pub fn create_bot(s: &mut State) {
    let Some(Dialog::Create(form)) = &s.bots.dialog else {
        return;
    };
    let Some(agent) = selected_agent(s, form.agent_id.as_deref()) else {
        s.bots.dialog_error = Some("choose an ACP agent".into());
        return;
    };
    let extra_args = match app_core::acp::split_words(&form.extra_args.text) {
        Ok(args) => args,
        Err(error) => {
            s.bots.dialog_error = Some(error);
            return;
        }
    };
    let create = protocol::bot::BotCreate {
        name: form.name.text.trim().to_owned(),
        purpose: form.purpose.text.trim().to_owned(),
        agent,
        extra_args,
        permission_mode: form.permission_mode,
        model: form.model.clone(),
        effort: form.effort.clone(),
    };
    call(s, PendingKind::Create, move |id| Request::BotCreate {
        id,
        name: create.name.clone(),
        purpose: create.purpose.clone(),
        agent: create.agent.clone(),
        extra_args: create.extra_args.clone(),
        permission_mode: create.permission_mode,
        model: create.model.clone(),
        effort: create.effort.clone(),
    });
}

pub fn update_bot(s: &mut State) {
    let Some(Dialog::Edit { bot_id, form }) = &s.bots.dialog else {
        return;
    };
    let bot_id = bot_id.clone();
    let Some(agent) = selected_agent(s, form.agent_id.as_deref()) else {
        s.bots.dialog_error = Some("choose an ACP agent".into());
        return;
    };
    let extra_args = match app_core::acp::split_words(&form.extra_args.text) {
        Ok(args) => args,
        Err(error) => {
            s.bots.dialog_error = Some(error);
            return;
        }
    };
    let update = protocol::bot::BotUpdate {
        bot_id,
        name: Some(form.name.text.trim().to_owned()),
        purpose: Some(form.purpose.text.trim().to_owned()),
        agent: Some(agent),
        extra_args: Some(extra_args),
        permission_mode: Some(form.permission_mode),
        paused: Some(form.paused),
        model: Some(form.model.clone().unwrap_or_default()),
        effort: Some(form.effort.clone().unwrap_or_default()),
    };
    call(s, PendingKind::Update, move |id| Request::BotUpdate {
        id,
        bot_id: update.bot_id.clone(),
        name: update.name.clone(),
        purpose: update.purpose.clone(),
        agent: update.agent.clone(),
        extra_args: update.extra_args.clone(),
        permission_mode: update.permission_mode,
        paused: update.paused,
        model: update.model.clone(),
        effort: update.effort.clone(),
    });
}

fn selected_agent(s: &State, agent_id: Option<&str>) -> Option<BotAgent> {
    let agent = s
        .editor
        .acp
        .agents
        .iter()
        .find(|agent| Some(agent.id.as_str()) == agent_id)?;
    Some(BotAgent {
        id: agent.id.clone(),
        label: agent.label.clone(),
        command: bot_command(&agent.id, &agent.command),
    })
}

fn bot_command(id: &str, command: &str) -> String {
    if app_core::acp::preset_command(id) == Some(command) {
        String::new()
    } else {
        command.to_owned()
    }
}

pub fn delete_bot(s: &mut State, delete_home: bool) {
    let Some(Dialog::Delete { bot_id, .. }) = &s.bots.dialog else {
        return;
    };
    let bot_id = bot_id.clone();
    call(s, PendingKind::Delete(bot_id.clone()), move |id| {
        Request::BotDelete {
            id,
            bot_id: bot_id.clone(),
            delete_home,
        }
    });
}

pub fn add_item(s: &mut State) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    let Some(form) = &s.bots.item_form else {
        return;
    };
    let title = form.title.text.trim().to_owned();
    if title.is_empty() {
        return;
    }
    let description = form.description.text.trim().to_owned();
    let done_means = form.done_means.text.trim().to_owned();
    call(s, PendingKind::AddItem, move |id| Request::BotItemAdd {
        id,
        bot_id: bot_id.clone(),
        title: title.clone(),
        description: (!description.is_empty()).then_some(description.clone()),
        done_means: (!done_means.is_empty()).then_some(done_means.clone()),
    });
}

pub fn set_item_status(s: &mut State, number: i64, status: protocol::bot::ItemStatus) {
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    call(s, PendingKind::SetItem, move |id| Request::BotItemSet {
        id,
        bot_id: bot_id.clone(),
        number,
        status: Some(status),
        comment: None,
    });
}

pub fn comment_item(s: &mut State, number: i64) {
    let text = s.bots.item_comment.text.trim().to_owned();
    if text.is_empty() {
        return;
    }
    s.bots.item_comment.text.clear();
    let Some(bot_id) = s.bots.selected.clone() else {
        return;
    };
    call(s, PendingKind::Comment, move |id| Request::BotItemComment {
        id,
        bot_id: bot_id.clone(),
        number,
        text: text.clone(),
    });
}

/// When an ACP agent's effective command changes in Settings, each bot on
/// that agent follows it through `bot.update`.
pub fn follow_agent_changes(s: &mut State, overrides: &[app_core::acp::AcpOverride]) {
    for row in overrides {
        if s.editor
            .acp
            .agents
            .iter()
            .any(|agent| agent.id == row.id && agent.command != row.command)
        {
            s.bots.options.remove(&row.id);
            s.bots.pending.retain(
                |(kind, _)| !matches!(kind, PendingKind::AgentOptions(id) if id == &row.id),
            );
        }
    }
    let bots: Vec<BotInfo> = s.bots.list.iter().map(|entry| entry.bot.clone()).collect();
    for bot in bots {
        let Some(row) = overrides.iter().find(|row| row.id == bot.agent_id) else {
            continue;
        };
        let Some(agent) = s
            .editor
            .acp
            .agents
            .iter()
            .find(|agent| agent.id == bot.agent_id)
        else {
            continue;
        };
        if row.command == agent.command {
            continue;
        }
        let update = protocol::bot::BotUpdate {
            bot_id: bot.id.clone(),
            agent: Some(protocol::bot::BotAgent {
                id: agent.id.clone(),
                label: agent.label.clone(),
                command: bot_command(&agent.id, &row.command),
            }),
            ..protocol::bot::BotUpdate::default()
        };
        call(s, PendingKind::FollowAgent, move |id| Request::BotUpdate {
            id,
            bot_id: update.bot_id.clone(),
            name: update.name.clone(),
            purpose: update.purpose.clone(),
            agent: update.agent.clone(),
            extra_args: update.extra_args.clone(),
            permission_mode: update.permission_mode,
            paused: update.paused,
            model: update.model.clone(),
            effort: update.effort.clone(),
        });
    }
}
