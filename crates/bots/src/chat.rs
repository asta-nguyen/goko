//! The bot chat runtime: one ACP session per chat, one turn at a time, a
//! persisted journal, permission cards, and the run-scoped capability.

use crate::acp_driver::{self, LiveSession, Permission, Update};
use crate::capability::{CallerScope, CapabilityRegistry};
use crate::error::BotError;
use crate::home::{truncate, BotsHome};
use crate::launch;
use crate::preamble;
use crate::project_runs::ProjectRuns;
use crate::project_skills::{self, NativeSkills, SkillContext};
use crate::request::{self, MarkerKind};
use crate::store::{BotRecord, BotRequestRecord, BotStore, NewBotRequest};
use crate::team_runs::TeamRuns;
use app_core::acp::{AcpError, PermissionRequest, PermissionResponder, TurnItem};
use protocol::bot::{
    BotChat, BotChatHistory, BotChatInfo, BotListEntry, BotMessage, BotPermission,
    BotPermissionOption, BotRequestPurpose, BotRequestReceipt, BotRequestStatus, BotSkillDelivery,
    BotTurn, BotUsage, MessageKind, MessageRole, TurnStatus,
};
use protocol::bot::{BotProjectRun, BotProjectRunStatus, ChatKind};
use protocol::message::Event;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, oneshot};

/// A message body is capped here; a larger one is stored with `truncated`.
pub const MESSAGE_CAP: usize = 1 << 19;
/// A user's turn text is capped here.
pub const TEXT_CAP: usize = 64 * 1024;
/// An idle chat closes its ACP session after this long without a turn.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(30 * 60);
/// A team chat member's agent stays open this long after its turn, so its
/// next turn in that thread gets only the new posts.
pub const TEAM_IDLE: Duration = Duration::from_secs(10 * 60);
/// A capability stays valid this long after its turn ends.
pub const DEFAULT_CAPABILITY_GRACE: Duration = Duration::from_secs(60);
/// A chat page is this many messages unless the caller asks for fewer.
pub const HISTORY_LIMIT: u32 = 100;
/// How many earlier text messages a new session rehydrates from.
const CONTEXT_MESSAGES: u32 = 10;
/// A running request fails with this when the daemon restarts.
const RESTART_ERROR: &str = "the daemon restarted before the bot answered";
/// A finished request turn with no final text answers with this.
const EMPTY_ANSWER: &str = "The bot finished without an answer.";

/// Tool kinds and command text the owner allowed for a worker's chat.
/// How long an agent gets to confirm a cancel before it is killed.
const CANCEL_GRACE: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(30)
};

/// Remembered allows per chat: (kind, title, rawInput).
type AllowanceRules = Mutex<HashMap<String, Vec<(String, String, Value)>>>;

#[derive(Clone, Debug)]
enum TurnOrigin {
    Owner,
    Project(Box<BotProjectRun>),
    Team(Box<TeamWorker>),
    Request(RequestTurn),
    Answer(AnswerTurn),
}

#[derive(Clone, Debug)]
struct TeamWorker {
    run_id: Option<String>,
    cwd: PathBuf,
    /// The capability scope for `gokoc`; `None` turns get no environment.
    scope: Option<CallerScope>,
    /// The thread's project skill index, when this is a chat turn.
    skills: Option<SkillContext>,
    /// A team chat member's turn keeps its agent open after it ends well, so
    /// the next turn of that member in that thread can reuse it.
    keep: bool,
    /// The shorter prompt sent instead of the full one when the kept session
    /// is reused: only what changed since that member's last turn.
    resume: Option<String>,
    outcome: Arc<Mutex<Option<oneshot::Sender<TeamTurnResult>>>>,
}

#[derive(Debug)]
pub(crate) struct TeamTurnResult {
    pub status: TurnStatus,
    pub text: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
struct RequestTurn {
    request_id: String,
    root_request_id: Option<String>,
    from_bot_name: String,
    to_bot_name: String,
    purpose: BotRequestPurpose,
    depth: u32,
    text: String,
}

impl RequestTurn {
    fn chain_root(&self) -> String {
        self.root_request_id
            .clone()
            .unwrap_or_else(|| self.request_id.clone())
    }
}

#[derive(Clone, Debug)]
struct AnswerTurn {
    chain_root: String,
    from_bot_name: String,
    to_bot_name: String,
    purpose: BotRequestPurpose,
    depth: u32,
    request_text: String,
    outcome: Result<String, String>,
}

/// Where an answer goes: the sender's chat, the names to show, and the
/// request's depth and chain root.
#[derive(Clone, Debug)]
struct AnswerRoute {
    request_id: String,
    from_bot_id: String,
    from_chat_id: String,
    from_bot_name: String,
    to_bot_name: String,
    purpose: BotRequestPurpose,
    depth: u32,
    request_text: String,
    chain_root: String,
}

impl AnswerRoute {
    fn new(row: &BotRequestRecord, from_bot_name: &str, to_bot_name: &str) -> Self {
        Self {
            request_id: row.id.clone(),
            from_bot_id: row.from_bot_id.clone(),
            from_chat_id: row.from_chat_id.clone(),
            from_bot_name: from_bot_name.to_owned(),
            to_bot_name: to_bot_name.to_owned(),
            purpose: row.purpose,
            depth: row.depth,
            request_text: row.text.clone(),
            chain_root: row
                .root_request_id
                .clone()
                .unwrap_or_else(|| row.id.clone()),
        }
    }

    fn from_turn(turn: &RequestTurn, row: &BotRequestRecord) -> Self {
        Self::new(row, &turn.from_bot_name, &turn.to_bot_name)
    }
}

struct RunningTurn {
    turn: BotTurn,
    cancel: mpsc::UnboundedSender<()>,
    origin: TurnOrigin,
}

struct PendingPermission {
    answer: oneshot::Sender<Option<String>>,
    card: BotPermission,
    team_only: bool,
}

struct QueuedTurn {
    text: String,
    turn_id: String,
    origin: TurnOrigin,
}

struct ChatSlot {
    bot_id: String,
    turn: Option<RunningTurn>,
    queued: VecDeque<QueuedTurn>,
    pending: HashMap<String, PendingPermission>,
    live: Option<LiveSession>,
    session_token: Option<String>,
    idle: Option<tokio::task::JoinHandle<()>>,
    restart: bool,
    shutting_down: bool,
    usage: Option<BotUsage>,
    /// The agent compacted its history since the last turn: it said so, or,
    /// for an agent that does not say, its context shrank. The next turn sends
    /// the full context and the skills index again.
    compacted: bool,
    /// A kept team member agent: the slot goes away with its idle close.
    team_member: bool,
}

impl ChatSlot {
    fn new(bot_id: String) -> Self {
        Self {
            bot_id,
            turn: None,
            queued: VecDeque::new(),
            pending: HashMap::new(),
            live: None,
            session_token: None,
            idle: None,
            restart: false,
            shutting_down: false,
            usage: None,
            compacted: false,
            team_member: false,
        }
    }
}

fn slot_mut<'a>(
    chats: &'a mut HashMap<String, ChatSlot>,
    bot_id: &str,
    chat_id: &str,
) -> &'a mut ChatSlot {
    chats
        .entry(chat_id.to_owned())
        .or_insert_with(|| ChatSlot::new(bot_id.to_owned()))
}

/// The daemon's chat runtime state, shared by the manager and each turn job.
#[derive(Clone)]
struct Runtime {
    store: Arc<BotStore>,
    chats: Arc<Mutex<HashMap<String, ChatSlot>>>,
    allowances: Arc<AllowanceRules>,
    events: broadcast::Sender<Event>,
    capabilities: Arc<CapabilityRegistry>,
    home: PathBuf,
    idle_timeout: Duration,
    capability_grace: Duration,
}

/// The daemon's chat runtime. Every store call is synchronous and no lock is
/// held across an await.
pub struct ChatManager {
    store: Arc<BotStore>,
    /// `GOKO_HOME`, passed to the agent as `GOKO_HOME`.
    home: PathBuf,
    events: broadcast::Sender<Event>,
    capabilities: Arc<CapabilityRegistry>,
    chats: Arc<Mutex<HashMap<String, ChatSlot>>>,
    /// Tool kinds and command text the owner allowed for a worker's chat.
    allowances: Arc<AllowanceRules>,
    idle_timeout: Duration,
    capability_grace: Duration,
}

impl ChatManager {
    pub fn new(
        store: Arc<BotStore>,
        home: PathBuf,
        events: broadcast::Sender<Event>,
        capabilities: Arc<CapabilityRegistry>,
    ) -> Self {
        Self {
            store,
            home,
            events,
            capabilities,
            chats: Arc::new(Mutex::new(HashMap::new())),
            allowances: Arc::new(Mutex::new(HashMap::new())),
            idle_timeout: DEFAULT_IDLE,
            capability_grace: DEFAULT_CAPABILITY_GRACE,
        }
    }

    /// Test hook: shorten the idle close and the capability grace.
    pub fn with_timings(mut self, idle_timeout: Duration, capability_grace: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self.capability_grace = capability_grace;
        self
    }

    pub fn store(&self) -> &Arc<BotStore> {
        &self.store
    }

    pub fn capabilities(&self) -> &Arc<CapabilityRegistry> {
        &self.capabilities
    }

    /// Mark every chat whose last turn was still running as `interrupted`.
    /// Called when the daemon opens, before it serves requests.
    pub fn mark_interrupted(&self) -> Result<(), BotError> {
        for chat in self.store.chats()? {
            let Some(last) = self.store.last_turn_message(&chat.id)? else {
                continue;
            };
            let status = last.body.get("status").and_then(Value::as_str);
            if matches!(status, Some("running") | Some("waiting_permission")) {
                self.store.append_message(
                    &chat.id,
                    MessageRole::System,
                    MessageKind::Turn,
                    &json!({
                        "turn_id": last.body.get("turn_id").cloned().unwrap_or(Value::Null),
                        "status": TurnStatus::Interrupted.as_str(),
                    }),
                )?;
            }
        }
        let runtime = self.runtime();
        for row in self.store.mark_running_requests_failed(RESTART_ERROR)? {
            let (Ok(Some(sender)), Ok(Some(target))) = (
                self.store.bot(&row.from_bot_id),
                self.store.bot(&row.to_bot_id),
            ) else {
                continue;
            };
            let route = AnswerRoute::new(&row, &sender.name, &target.name);
            runtime.post_answer(&route, &Err(RESTART_ERROR.to_owned()))?;
        }
        Ok(())
    }

    fn runtime(&self) -> Runtime {
        Runtime {
            store: Arc::clone(&self.store),
            chats: Arc::clone(&self.chats),
            allowances: Arc::clone(&self.allowances),
            events: self.events.clone(),
            capabilities: Arc::clone(&self.capabilities),
            home: self.home.clone(),
            idle_timeout: self.idle_timeout,
            capability_grace: self.capability_grace,
        }
    }

    fn chat_of(&self, bot: &BotRecord, chat_id: &str) -> Result<BotChatInfo, BotError> {
        let chat = self
            .store
            .chat(chat_id)?
            .ok_or_else(|| BotError::not_found(format!("chat {chat_id} not found")))?;
        if chat.bot_id != bot.id {
            return Err(BotError::invalid("the chat belongs to another bot"));
        }
        Ok(chat)
    }

    pub fn open_chat(&self, bot: &BotRecord) -> Result<BotChat, BotError> {
        let chat = self
            .store
            .home_chat(&bot.id)?
            .ok_or_else(|| BotError::not_found("the bot has no Home chat"))?;
        self.open_chat_at(bot, &chat.id)
    }

    pub(crate) fn open_chat_at(&self, bot: &BotRecord, chat_id: &str) -> Result<BotChat, BotError> {
        let chat = self.chat_of(bot, chat_id)?;
        let (messages, _) = self.store.messages(&chat.id, None, HISTORY_LIMIT)?;
        let stored = self.store.chat_context(&chat.id)?;
        let slots = self.chats.lock().unwrap();
        let slot = slots.get(&chat.id);
        Ok(BotChat {
            chat,
            messages,
            turn: slot.and_then(|slot| slot.turn.as_ref().map(|running| running.turn.clone())),
            usage: match slot.and_then(|slot| slot.usage.clone()) {
                Some(usage) => Some(usage),
                None => stored.map(|(used, size)| BotUsage {
                    used,
                    size,
                    cost: None,
                }),
            },
        })
    }

    pub fn history(
        &self,
        bot: &BotRecord,
        chat_id: &str,
        before_seq: Option<i64>,
        limit: Option<u32>,
    ) -> Result<BotChatHistory, BotError> {
        self.chat_of(bot, chat_id)?;
        let (messages, has_more) =
            self.store
                .messages(chat_id, before_seq, limit.unwrap_or(HISTORY_LIMIT))?;
        Ok(BotChatHistory { messages, has_more })
    }

    pub fn turn(&self, chat_id: &str) -> Option<BotTurn> {
        let chats = self.chats.lock().unwrap();
        chats
            .get(chat_id)
            .and_then(|slot| slot.turn.as_ref())
            .map(|turn| turn.turn.clone())
    }

    pub fn open_permission_count(&self, chat_id: &str) -> usize {
        self.chats
            .lock()
            .unwrap()
            .get(chat_id)
            .map(|slot| slot.pending.len())
            .unwrap_or(0)
    }

    pub(crate) fn team_permissions(&self, chat_id: &str) -> Vec<BotPermission> {
        self.chats
            .lock()
            .unwrap()
            .get(chat_id)
            .map_or_else(Vec::new, |slot| {
                slot.pending
                    .values()
                    .take(4)
                    .map(|pending| pending.card.clone())
                    .collect()
            })
    }

    pub(crate) fn start_project(
        &self,
        bot: BotRecord,
        run: BotProjectRun,
        text: String,
    ) -> Result<(), BotError> {
        self.chat_of(&bot, &run.chat_id)?;
        let chat_id = run.chat_id.clone();
        let mut slots = self.chats.lock().unwrap();
        self.runtime().start_turn(
            bot,
            chat_id,
            text,
            run.id.clone(),
            TurnOrigin::Project(Box::new(run)),
            &mut slots,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)] // the team turn's identity and scope are all required
    pub(crate) fn start_team(
        &self,
        bot: BotRecord,
        run_id: Option<String>,
        turn_id: String,
        chat_id: String,
        cwd: PathBuf,
        scope: Option<CallerScope>,
        skills: Option<SkillContext>,
        text: String,
    ) -> Result<oneshot::Receiver<TeamTurnResult>, BotError> {
        self.start_team_turn(
            bot, run_id, turn_id, chat_id, cwd, scope, skills, text, false, None,
        )
    }

    /// Start a team chat member's turn whose agent stays open afterwards for
    /// [`TEAM_IDLE`]. `resume` is sent instead of `text` when that open agent
    /// is reused.
    #[allow(clippy::too_many_arguments)] // the team turn's identity and scope are all required
    pub(crate) fn start_team_member(
        &self,
        bot: BotRecord,
        turn_id: String,
        chat_id: String,
        cwd: PathBuf,
        scope: Option<CallerScope>,
        skills: Option<SkillContext>,
        text: String,
        resume: Option<String>,
    ) -> Result<oneshot::Receiver<TeamTurnResult>, BotError> {
        self.start_team_turn(
            bot, None, turn_id, chat_id, cwd, scope, skills, text, true, resume,
        )
    }

    /// Close a kept team member agent that will not be reused. A running turn
    /// is left alone; it closes its own agent when it ends.
    pub(crate) fn close_team_member(&self, chat_id: &str) {
        let (live, token) = {
            let mut chats = self.chats.lock().unwrap();
            if chats.get(chat_id).is_none_or(|slot| slot.turn.is_some()) {
                return;
            }
            let mut slot = chats.remove(chat_id).expect("the slot exists");
            if let Some(idle) = slot.idle.take() {
                idle.abort();
            }
            (slot.live.take(), slot.session_token.take())
        };
        if let Some(token) = token {
            self.capabilities.revoke(&token);
        }
        if let Some(live) = live {
            tokio::spawn(live.close());
        }
    }

    #[allow(clippy::too_many_arguments)] // the team turn's identity and scope are all required
    fn start_team_turn(
        &self,
        bot: BotRecord,
        run_id: Option<String>,
        turn_id: String,
        chat_id: String,
        cwd: PathBuf,
        scope: Option<CallerScope>,
        skills: Option<SkillContext>,
        text: String,
        keep: bool,
        resume: Option<String>,
    ) -> Result<oneshot::Receiver<TeamTurnResult>, BotError> {
        if self.chat_of(&bot, &chat_id)?.kind != ChatKind::Worker {
            return Err(BotError::invalid("a team turn requires a worker chat"));
        }
        let (send, receive) = oneshot::channel();
        let mut slots = self.chats.lock().unwrap();
        if slots.get(&chat_id).is_some_and(|slot| slot.turn.is_some()) {
            return Err(BotError::invalid("the team turn is already running"));
        }
        self.runtime().start_turn(
            bot,
            chat_id,
            text,
            turn_id,
            TurnOrigin::Team(Box::new(TeamWorker {
                run_id,
                cwd,
                scope,
                skills,
                keep,
                resume,
                outcome: Arc::new(Mutex::new(Some(send))),
            })),
            &mut slots,
        );
        Ok(receive)
    }

    /// Start a turn, or queue one while a turn runs. A third send is refused.
    pub fn send(&self, bot: &BotRecord, chat_id: &str, text: &str) -> Result<String, BotError> {
        if bot.paused {
            return Err(BotError::invalid("the bot is paused"));
        }
        if text.trim().is_empty() {
            return Err(BotError::invalid("the message is empty"));
        }
        if text.len() > TEXT_CAP {
            return Err(BotError::invalid("the message is longer than 64 KiB"));
        }
        if self.chat_of(bot, chat_id)?.kind != ChatKind::Home {
            return Err(BotError::invalid("only Home chat accepts owner messages"));
        }
        let mut chats = self.chats.lock().unwrap();
        let slot = slot_mut(&mut chats, &bot.id, chat_id);
        if slot.bot_id != bot.id {
            return Err(BotError::invalid("the chat belongs to another bot"));
        }
        if slot.turn.is_some() {
            if slot
                .queued
                .iter()
                .any(|queued| matches!(queued.origin, TurnOrigin::Owner))
            {
                return Err(BotError::invalid(
                    "the chat is busy; only one message may wait",
                ));
            }
            let turn_id = uuid::Uuid::new_v4().to_string();
            slot.queued.push_back(QueuedTurn {
                text: text.to_owned(),
                turn_id: turn_id.clone(),
                origin: TurnOrigin::Owner,
            });
            return Ok(turn_id);
        }
        if let Some(idle) = slot.idle.take() {
            idle.abort();
        }
        let turn_id = uuid::Uuid::new_v4().to_string();
        self.runtime().start_turn(
            bot.clone(),
            chat_id.to_owned(),
            text.to_owned(),
            turn_id.clone(),
            TurnOrigin::Owner,
            &mut chats,
        );
        Ok(turn_id)
    }

    /// The depth and chain root of a chat's running turn, for a bot about to
    /// send a request from it.
    pub fn running_chain(
        &self,
        chat_id: &str,
        turn_id: &str,
    ) -> Result<(u32, Option<String>), BotError> {
        let chats = self.chats.lock().unwrap();
        let running = chats.get(chat_id).and_then(|slot| slot.turn.as_ref());
        match running {
            Some(running)
                if running.turn.turn_id == turn_id
                    && matches!(
                        running.turn.status,
                        TurnStatus::Running | TurnStatus::WaitingPermission
                    ) =>
            {
                match &running.origin {
                    TurnOrigin::Owner => Ok((0, None)),
                    TurnOrigin::Project(_) | TurnOrigin::Team(_) => Err(BotError::invalid(
                        "a project worker cannot send bot requests",
                    )),
                    TurnOrigin::Request(turn) => Ok((turn.depth, Some(turn.chain_root()))),
                    TurnOrigin::Answer(turn) => Ok((turn.depth, Some(turn.chain_root.clone()))),
                }
            }
            _ => Err(BotError::invalid("the sending bot's turn is not running")),
        }
    }

    /// Deliver a bot's request to another bot's Home chat and start its turn.
    pub fn send_request(
        &self,
        sender: &BotRecord,
        chat_id: &str,
        turn_id: &str,
        target: &BotRecord,
        purpose: BotRequestPurpose,
        text: &str,
    ) -> Result<BotRequestReceipt, BotError> {
        self.chat_of(sender, chat_id)?;
        let (depth, root_request_id) = self.running_chain(chat_id, turn_id)?;
        let queued = self.store.queued_requests(&target.chat_id)?.len();
        request::validate_send(sender, target, text, depth + 1, queued)?;
        let row = self.store.create_request(NewBotRequest {
            from_bot_id: sender.id.clone(),
            from_chat_id: chat_id.to_owned(),
            from_turn_id: turn_id.to_owned(),
            to_bot_id: target.id.clone(),
            to_chat_id: target.chat_id.clone(),
            purpose,
            text: text.to_owned(),
            depth: depth + 1,
            root_request_id,
            status: BotRequestStatus::Queued,
        })?;
        let runtime = self.runtime();
        runtime.persist(
            chat_id,
            MessageRole::System,
            MessageKind::Text,
            json!({
                "text": request::line_text(
                    MarkerKind::Sent,
                    &sender.name,
                    &target.name,
                    purpose,
                ),
                "bot_request": request::marker(
                    &row.id,
                    MarkerKind::Sent,
                    &sender.name,
                    &target.name,
                    purpose,
                    row.depth,
                ),
            }),
        )?;
        let origin = RequestTurn {
            request_id: row.id.clone(),
            root_request_id: row.root_request_id.clone(),
            from_bot_name: sender.name.clone(),
            to_bot_name: target.name.clone(),
            purpose,
            depth: row.depth,
            text: row.text.clone(),
        };
        let status = if purpose == BotRequestPurpose::Status {
            runtime.persist(
                &target.chat_id,
                MessageRole::User,
                MessageKind::Text,
                json!({
                    "text": text,
                    "bot_request": request::marker(
                        &row.id,
                        MarkerKind::Status,
                        &sender.name,
                        &target.name,
                        purpose,
                        row.depth,
                    ),
                }),
            )?;
            self.store.mark_request_delivered(&row.id)?;
            BotRequestStatus::Delivered
        } else {
            let turn_id = uuid::Uuid::new_v4().to_string();
            let mut chats = self.chats.lock().unwrap();
            let slot = slot_mut(&mut chats, &target.id, &target.chat_id);
            if slot.turn.is_none() {
                self.store.mark_request_running(&row.id)?;
                runtime.start_turn(
                    target.clone(),
                    target.chat_id.clone(),
                    row.text.clone(),
                    turn_id,
                    TurnOrigin::Request(origin),
                    &mut chats,
                );
                BotRequestStatus::Running
            } else {
                slot.queued.push_back(QueuedTurn {
                    text: row.text.clone(),
                    turn_id,
                    origin: TurnOrigin::Request(origin),
                });
                BotRequestStatus::Queued
            }
        };
        Ok(BotRequestReceipt {
            request_id: row.id,
            to: target.name.clone(),
            purpose,
            status,
        })
    }

    /// Fail every queued or running request to a bot and answer its sender.
    pub fn fail_requests_to(&self, bot_id: &str, reason: &str) -> Result<(), BotError> {
        let Some(target) = self.store.bot(bot_id)? else {
            return Ok(());
        };
        let runtime = self.runtime();
        for row in self.store.requests_to(bot_id)? {
            if !matches!(
                row.status,
                BotRequestStatus::Queued | BotRequestStatus::Running
            ) {
                continue;
            }
            let Some(sender) = self.store.bot(&row.from_bot_id)? else {
                continue;
            };
            let failed = self.store.mark_request_failed(&row.id, reason)?;
            let route = AnswerRoute::new(&failed, &sender.name, &target.name);
            runtime.deliver_answer(&route, Err(reason.to_owned()))?;
        }
        Ok(())
    }

    /// Start queued requests for every unpaused bot.
    pub fn resume_requests(&self) -> Result<(), BotError> {
        for bot in self.store.bots()? {
            self.resume_requests_for(&bot)?;
        }
        Ok(())
    }

    /// Start a bot's queued requests, oldest first.
    pub fn resume_requests_for(&self, bot: &BotRecord) -> Result<(), BotError> {
        if bot.paused {
            return Ok(());
        }
        let queued = self.store.queued_requests(&bot.chat_id)?;
        if queued.is_empty() {
            return Ok(());
        }
        let mut chats = self.chats.lock().unwrap();
        let mut in_memory: Vec<String> = slot_mut(&mut chats, &bot.id, &bot.chat_id)
            .queued
            .iter()
            .filter_map(|queued| match &queued.origin {
                TurnOrigin::Request(turn) => Some(turn.request_id.clone()),
                _ => None,
            })
            .collect();
        if let Some(TurnOrigin::Request(turn)) = chats
            .get(&bot.chat_id)
            .and_then(|slot| slot.turn.as_ref())
            .map(|running| &running.origin)
        {
            in_memory.push(turn.request_id.clone());
        }
        for row in queued {
            if in_memory.contains(&row.id) {
                continue;
            }
            let Some(sender) = self.store.bot(&row.from_bot_id)? else {
                continue;
            };
            let origin = TurnOrigin::Request(RequestTurn {
                request_id: row.id.clone(),
                root_request_id: row.root_request_id.clone(),
                from_bot_name: sender.name.clone(),
                to_bot_name: bot.name.clone(),
                purpose: row.purpose,
                depth: row.depth,
                text: row.text.clone(),
            });
            let turn_id = uuid::Uuid::new_v4().to_string();
            let idle = chats
                .get(&bot.chat_id)
                .is_none_or(|slot| slot.turn.is_none());
            if idle {
                self.store.mark_request_running(&row.id)?;
                self.runtime().start_turn(
                    bot.clone(),
                    bot.chat_id.clone(),
                    row.text.clone(),
                    turn_id,
                    origin,
                    &mut chats,
                );
            } else {
                slot_mut(&mut chats, &bot.id, &bot.chat_id)
                    .queued
                    .push_back(QueuedTurn {
                        text: row.text.clone(),
                        turn_id,
                        origin,
                    });
            }
        }
        Ok(())
    }

    pub fn cancel(&self, bot: &BotRecord, chat_id: &str) -> Result<(), BotError> {
        self.chat_of(bot, chat_id)?;
        self.cancel_chat(chat_id)
    }

    pub(crate) fn cancel_chat(&self, chat_id: &str) -> Result<(), BotError> {
        let cancel = self
            .chats
            .lock()
            .unwrap()
            .get(chat_id)
            .and_then(|slot| slot.turn.as_ref())
            .map(|turn| turn.cancel.clone());
        match cancel {
            Some(cancel) => {
                let _ = cancel.send(());
                Ok(())
            }
            None => Err(BotError::invalid("no turn is running")),
        }
    }

    /// Answer a pending permission card. The first answer wins; a second gets
    /// `not_found`.
    pub fn answer(
        &self,
        bot: &BotRecord,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
    ) -> Result<(), BotError> {
        self.answer_inner(bot, chat_id, request_id, option_id, false)
    }

    /// Answer a card and also allow the identical later request from this worker
    /// until it stops or Goko restarts.
    pub fn answer_for_worker(
        &self,
        bot: &BotRecord,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
    ) -> Result<(), BotError> {
        self.answer_inner(bot, chat_id, request_id, option_id, true)
    }

    fn answer_inner(
        &self,
        bot: &BotRecord,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
        for_worker: bool,
    ) -> Result<(), BotError> {
        self.chat_of(bot, chat_id)?;
        let pending = {
            let mut chats = self.chats.lock().unwrap();
            let slot = chats.get_mut(chat_id);
            let invalid = slot
                .as_ref()
                .and_then(|slot| slot.pending.get(request_id))
                .is_some_and(|pending| {
                    pending.team_only
                        && option_id.is_some_and(|id| {
                            !pending
                                .card
                                .options
                                .iter()
                                .any(|option| option.option_id == id)
                        })
                });
            if invalid {
                return Err(BotError::invalid(
                    "Team workers allow only per-request permission answers",
                ));
            }
            slot.and_then(|slot| slot.pending.remove(request_id))
        };
        match pending {
            Some(pending) => {
                if for_worker
                    && option_id.is_some_and(|id| {
                        pending.card.options.iter().any(|option| {
                            option.option_id == id && option.kind.starts_with("allow")
                        })
                    })
                {
                    Self::remember_allowance(&self.allowances, chat_id, &pending.card);
                }
                let _ = pending.answer.send(option_id.map(str::to_owned));
                Ok(())
            }
            None => Err(BotError::not_found(
                "the permission request is no longer pending",
            )),
        }
    }

    /// The card of a permission request still pending in `chat_id`.
    pub(crate) fn pending_card(&self, chat_id: &str, request_id: &str) -> Option<BotPermission> {
        self.chats
            .lock()
            .unwrap()
            .get(chat_id)
            .and_then(|slot| slot.pending.get(request_id))
            .map(|pending| pending.card.clone())
    }

    fn remember_allowance(allowances: &AllowanceRules, chat_id: &str, card: &BotPermission) {
        let kind = card.tool_call["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let title = card.tool_call["title"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if title.is_empty() {
            return;
        }
        let input = card.tool_call["rawInput"].clone();
        let mut allowances = allowances.lock().unwrap();
        let rules = allowances.entry(chat_id.to_owned()).or_default();
        if !rules.iter().any(|(known_kind, known_title, known_input)| {
            *known_kind == kind && *known_title == title && *known_input == input
        }) {
            rules.push((kind, title, input));
        }
    }

    /// The allow option an identical later request gets, if the owner allowed it.
    fn remembered_allow(
        allowances: &AllowanceRules,
        chat_id: &str,
        request: &PermissionRequest,
    ) -> Option<String> {
        let kind = request.tool_call["kind"].as_str().unwrap_or_default();
        let title = request.tool_call["title"].as_str().unwrap_or_default();
        if title.is_empty() {
            return None;
        }
        let allowances = allowances.lock().unwrap();
        let rules = allowances.get(chat_id)?;
        let input = &request.tool_call["rawInput"];
        if !rules.iter().any(|(known_kind, known_title, known_input)| {
            known_kind == kind && known_title == title && known_input == input
        }) {
            return None;
        }
        request
            .options
            .iter()
            .find(|option| option.kind.starts_with("allow"))
            .map(|option| option.option_id.clone())
    }

    /// Forget the owner's per-worker allowances for a chat, as a stop does.
    pub(crate) fn forget_allowances(&self, chat_id: &str) {
        self.allowances.lock().unwrap().remove(chat_id);
    }

    /// Cancel and kill every chat of `bot_id`, waiting up to `wait` for turns
    /// to end before the process tree is killed.
    pub async fn stop_bot(&self, bot_id: &str, wait: Duration) {
        let chat_ids: Vec<String> = self
            .store
            .chats()
            .map(|chats| {
                chats
                    .into_iter()
                    .filter(|chat| chat.bot_id == bot_id)
                    .map(|chat| chat.id)
                    .collect()
            })
            .unwrap_or_default();
        for chat_id in &chat_ids {
            let cancel = {
                let mut chats = self.chats.lock().unwrap();
                let Some(slot) = chats.get_mut(chat_id) else {
                    continue;
                };
                slot.queued.clear();
                slot.turn.as_ref().map(|turn| turn.cancel.clone())
            };
            if let Some(cancel) = cancel {
                let _ = cancel.send(());
            }
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            let running = {
                let chats = self.chats.lock().unwrap();
                chat_ids
                    .iter()
                    .any(|chat_id| chats.get(chat_id).is_some_and(|slot| slot.turn.is_some()))
            };
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for chat_id in &chat_ids {
            let (live, token) = {
                let mut chats = self.chats.lock().unwrap();
                chats.get_mut(chat_id).map_or((None, None), |slot| {
                    if let Some(idle) = slot.idle.take() {
                        idle.abort();
                    }
                    (slot.live.take(), slot.session_token.take())
                })
            };
            if let Some(token) = token {
                self.capabilities.revoke(&token);
            }
            if let Some(live) = live {
                live.session.close().await;
                live.connection.shutdown().await;
            }
        }
        let mut chats = self.chats.lock().unwrap();
        for chat_id in chat_ids {
            chats.remove(&chat_id);
        }
    }

    /// Invalidate the saved session as well as the process so a launch
    /// change cannot resume the old agent session on the next turn.
    pub fn restart_bot(&self, bot: &BotRecord) -> Result<(), BotError> {
        let mut chats = self.chats.lock().unwrap();
        self.store.set_chat_session(&bot.chat_id, None)?;
        if let Some(slot) = chats.get_mut(&bot.chat_id) {
            if slot.turn.is_some() {
                slot.restart = true;
            } else {
                if let Some(idle) = slot.idle.take() {
                    idle.abort();
                }
                if let Some(live) = slot.live.take() {
                    tokio::spawn(live.close());
                }
                if let Some(token) = slot.session_token.take() {
                    self.capabilities.revoke(&token);
                }
            }
        }
        Ok(())
    }

    /// Cancel every turn, close every session, and wait up to two seconds.
    pub async fn shutdown(&self) {
        let chat_ids: Vec<String> = {
            let mut chats = self.chats.lock().unwrap();
            // Queued bot requests stay `queued` in bot.db and resume on the next open;
            // queued owner messages live only here, so they are kept as interrupted turns.
            for (chat_id, slot) in chats.iter_mut() {
                for queued in slot.queued.drain(..) {
                    if matches!(queued.origin, TurnOrigin::Owner) {
                        let _ = self.runtime().persist(
                            chat_id,
                            MessageRole::User,
                            MessageKind::Text,
                            json!({ "text": queued.text }),
                        );
                        let _ = self.store.append_message(
                            chat_id,
                            MessageRole::System,
                            MessageKind::Turn,
                            &json!({
                                "turn_id": queued.turn_id,
                                "status": TurnStatus::Interrupted.as_str(),
                            }),
                        );
                    }
                }
                slot.shutting_down = true;
            }
            chats.keys().cloned().collect()
        };
        for chat_id in &chat_ids {
            let _ = self.cancel_chat(chat_id);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let running = self
                .chats
                .lock()
                .unwrap()
                .values()
                .any(|slot| slot.turn.is_some());
            if !running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (live, tokens): (Vec<LiveSession>, Vec<String>) = {
            let mut chats = self.chats.lock().unwrap();
            let mut live = Vec::new();
            let mut tokens = Vec::new();
            for slot in chats.values_mut() {
                if let Some(idle) = slot.idle.take() {
                    idle.abort();
                }
                if let Some(session) = slot.live.take() {
                    live.push(session);
                }
                if let Some(token) = slot.session_token.take() {
                    tokens.push(token);
                }
            }
            (live, tokens)
        };
        for token in &tokens {
            self.capabilities.revoke(token);
        }
        for session in live {
            session.session.close().await;
            session.connection.shutdown().await;
        }
    }

    /// The Needs-you count for one bot: `needs_you` items plus open cards.
    pub fn needs_you(&self, bot: &BotRecord) -> u32 {
        let items = self.store.needs_you_count(&bot.id).unwrap_or(0);
        items + self.open_permission_count(&bot.chat_id) as u32
    }

    /// Every bot with its turn state, Needs-you count, and last activity.
    pub fn list(&self, bots: Vec<BotRecord>) -> Vec<BotListEntry> {
        bots.into_iter()
            .map(|bot| {
                let needs_you = self.needs_you(&bot);
                let last_activity_at = self.store.last_activity_at(&bot).unwrap_or(bot.updated_at);
                BotListEntry {
                    turn: self.turn(&bot.chat_id),
                    bot: bot.info(),
                    needs_you,
                    last_activity_at,
                }
            })
            .collect()
    }
}

/// Take the chat's live session and its capability for a turn and stop its
/// idle timer.
fn take_live(
    chats: &Mutex<HashMap<String, ChatSlot>>,
    chat_id: &str,
) -> (Option<LiveSession>, Option<String>) {
    let mut chats = chats.lock().unwrap();
    let Some(slot) = chats.get_mut(chat_id) else {
        return (None, None);
    };
    if let Some(idle) = slot.idle.take() {
        idle.abort();
    }
    (slot.live.take(), slot.session_token.take())
}

impl Runtime {
    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn persist(
        &self,
        chat_id: &str,
        role: MessageRole,
        kind: MessageKind,
        body: Value,
    ) -> Result<BotMessage, BotError> {
        let message = self
            .store
            .append_message(chat_id, role, kind, &cap_body(body))?;
        self.emit(Event::BotChatMessage {
            chat_id: chat_id.to_owned(),
            message: message.clone(),
        });
        Ok(message)
    }

    /// Begin a turn on a free chat slot. The caller holds the `chats` lock.
    fn start_turn(
        &self,
        bot: BotRecord,
        chat_id: String,
        text: String,
        turn_id: String,
        origin: TurnOrigin,
        chats_guard: &mut std::sync::MutexGuard<'_, HashMap<String, ChatSlot>>,
    ) {
        let now = now_ms();
        let turn = BotTurn {
            turn_id: turn_id.clone(),
            status: TurnStatus::Running,
            message: None,
            started_at: now,
            ended_at: None,
        };
        let (cancel, cancel_rx) = mpsc::unbounded_channel();
        let slot = chats_guard
            .entry(chat_id.clone())
            .or_insert_with(|| ChatSlot::new(bot.id.clone()));
        if let Some(idle) = slot.idle.take() {
            idle.abort();
        }
        slot.turn = Some(RunningTurn {
            turn: turn.clone(),
            cancel,
            origin: origin.clone(),
        });
        let _ = self.events.send(Event::BotChatTurn {
            chat_id: chat_id.clone(),
            turn,
        });
        let job = TurnJob {
            store: Arc::clone(&self.store),
            chats: Arc::clone(&self.chats),
            allowances: Arc::clone(&self.allowances),
            events: self.events.clone(),
            capabilities: Arc::clone(&self.capabilities),
            home: self.home.clone(),
            bot,
            chat_id,
            turn_id,
            text,
            origin,
            cancel: Some(cancel_rx),
            idle_timeout: self.idle_timeout,
            capability_grace: self.capability_grace,
        };
        tokio::spawn(async move { run_turn(job).await });
    }

    /// Post the answer or error message in the sender's chat.
    fn post_answer(
        &self,
        route: &AnswerRoute,
        outcome: &Result<String, String>,
    ) -> Result<(), BotError> {
        let (kind, text) = match outcome {
            Ok(answer) => (MarkerKind::Answer, answer),
            Err(error) => (MarkerKind::Error, error),
        };
        self.persist(
            &route.from_chat_id,
            MessageRole::User,
            MessageKind::Text,
            json!({
                "text": text,
                "bot_request": request::marker(
                    &route.request_id,
                    kind,
                    &route.from_bot_name,
                    &route.to_bot_name,
                    route.purpose,
                    route.depth,
                ),
            }),
        )?;
        Ok(())
    }

    /// Post an answer and start its turn in the sender's chat, unless the
    /// sender is paused. The `chats` lock must not be held.
    fn deliver_answer(
        &self,
        route: &AnswerRoute,
        outcome: Result<String, String>,
    ) -> Result<(), BotError> {
        let Some(sender) = self.store.bot(&route.from_bot_id)? else {
            return Ok(());
        };
        self.post_answer(route, &outcome)?;
        if sender.paused {
            return Ok(());
        }
        let text = match &outcome {
            Ok(answer) => answer.clone(),
            Err(error) => error.clone(),
        };
        let turn = AnswerTurn {
            chain_root: route.chain_root.clone(),
            from_bot_name: route.from_bot_name.clone(),
            to_bot_name: route.to_bot_name.clone(),
            purpose: route.purpose,
            depth: route.depth.saturating_sub(1),
            request_text: route.request_text.clone(),
            outcome,
        };
        let turn_id = uuid::Uuid::new_v4().to_string();
        let mut chats = self.chats.lock().unwrap();
        let slot = slot_mut(&mut chats, &sender.id, &sender.chat_id);
        if slot.turn.is_some() {
            slot.queued.push_back(QueuedTurn {
                text,
                turn_id,
                origin: TurnOrigin::Answer(turn),
            });
        } else {
            self.start_turn(
                sender.clone(),
                sender.chat_id.clone(),
                text,
                turn_id,
                TurnOrigin::Answer(turn),
                &mut chats,
            );
        }
        Ok(())
    }

    /// Start the next queued turn that can run. The `chats` lock must not be
    /// held.
    fn start_next(&self, bot: &BotRecord, chat_id: &str) {
        let mut failures: Vec<(AnswerRoute, String)> = Vec::new();
        {
            let mut chats = self.chats.lock().unwrap();
            while chats.get(chat_id).is_some_and(|slot| slot.turn.is_none()) {
                let Some(queued) = chats
                    .get_mut(chat_id)
                    .and_then(|slot| slot.queued.pop_front())
                else {
                    break;
                };
                match queued.origin {
                    TurnOrigin::Owner => {
                        self.start_turn(
                            bot.clone(),
                            chat_id.to_owned(),
                            queued.text,
                            queued.turn_id,
                            TurnOrigin::Owner,
                            &mut chats,
                        );
                        break;
                    }
                    TurnOrigin::Project(_) | TurnOrigin::Team(_) => {
                        unreachable!("workers are never queued")
                    }
                    TurnOrigin::Answer(turn) => {
                        if bot.paused {
                            continue;
                        }
                        self.start_turn(
                            bot.clone(),
                            chat_id.to_owned(),
                            queued.text,
                            queued.turn_id,
                            TurnOrigin::Answer(turn),
                            &mut chats,
                        );
                        break;
                    }
                    TurnOrigin::Request(turn) => {
                        let row = match self.store.request(&turn.request_id) {
                            Ok(Some(row)) if row.status == BotRequestStatus::Queued => row,
                            _ => continue,
                        };
                        let Ok(Some(target)) = self.store.bot(&row.to_bot_id) else {
                            continue;
                        };
                        if target.paused {
                            let reason = format!("{} is paused", target.name);
                            if self.store.mark_request_failed(&row.id, &reason).is_ok() {
                                failures.push((AnswerRoute::from_turn(&turn, &row), reason));
                            }
                            continue;
                        }
                        if self.store.mark_request_running(&row.id).is_err() {
                            continue;
                        }
                        self.start_turn(
                            target.clone(),
                            chat_id.to_owned(),
                            queued.text,
                            queued.turn_id,
                            TurnOrigin::Request(turn),
                            &mut chats,
                        );
                        break;
                    }
                }
            }
        }
        for (route, reason) in failures {
            let _ = self.deliver_answer(&route, Err(reason));
        }
    }
}

struct TurnJob {
    store: Arc<BotStore>,
    chats: Arc<Mutex<HashMap<String, ChatSlot>>>,
    allowances: Arc<AllowanceRules>,
    events: broadcast::Sender<Event>,
    capabilities: Arc<CapabilityRegistry>,
    home: PathBuf,
    bot: BotRecord,
    chat_id: String,
    turn_id: String,
    text: String,
    origin: TurnOrigin,
    cancel: Option<mpsc::UnboundedReceiver<()>>,
    idle_timeout: Duration,
    capability_grace: Duration,
}

impl TurnJob {
    fn runtime(&self) -> Runtime {
        Runtime {
            store: Arc::clone(&self.store),
            chats: Arc::clone(&self.chats),
            allowances: Arc::clone(&self.allowances),
            events: self.events.clone(),
            capabilities: Arc::clone(&self.capabilities),
            home: self.home.clone(),
            idle_timeout: self.idle_timeout,
            capability_grace: self.capability_grace,
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// Persist a message and announce it to connected clients.
    fn persist(
        &self,
        role: MessageRole,
        kind: MessageKind,
        body: Value,
    ) -> Result<BotMessage, BotError> {
        let body = if matches!(self.origin, TurnOrigin::Team(_))
            && serde_json::to_vec(&body).is_ok_and(|data| data.len() > 96 * 1024)
        {
            json!({"text": "Team journal entry exceeded 96 KiB.", "truncated": true})
        } else {
            body
        };
        self.runtime().persist(&self.chat_id, role, kind, body)
    }
}

enum TurnFailure {
    Error(BotError),
    Cancelled,
}

impl From<BotError> for TurnFailure {
    fn from(error: BotError) -> Self {
        Self::Error(error)
    }
}

impl From<AcpError> for TurnFailure {
    fn from(error: AcpError) -> Self {
        Self::Error(acp_driver::acp_error(error))
    }
}

async fn run_turn(mut job: TurnJob) {
    let cancel = job.cancel.take().expect("the turn has a cancel channel");
    let (mut live, session_token) = take_live(&job.chats, &job.chat_id);
    let mut capability: Option<String> = None;
    let mut assistant: Option<(String, String)> = None;
    let execution = execute_turn(
        &job,
        cancel,
        &mut live,
        session_token,
        &mut capability,
        &mut assistant,
    );
    // A worker turn is bounded by its active-time monitor, which does not
    // count time spent waiting for the lead, a gate or a permission answer.
    let outcome = execution.await;
    let (status, message) = match outcome {
        Ok(()) => (TurnStatus::Done, None),
        Err(TurnFailure::Cancelled) => (TurnStatus::Cancelled, None),
        Err(TurnFailure::Error(error)) => (TurnStatus::Error, Some(error.message)),
    };
    finish_turn(job, live, status, message, assistant, capability).await;
}

async fn execute_turn(
    job: &TurnJob,
    mut cancel: mpsc::UnboundedReceiver<()>,
    live: &mut Option<LiveSession>,
    session_token: Option<String>,
    capability: &mut Option<String>,
    assistant: &mut Option<(String, String)>,
) -> Result<(), TurnFailure> {
    // The earlier conversation, read before this turn's user message lands.
    let recent = job
        .store
        .recent_texts(&job.chat_id, CONTEXT_MESSAGES)
        .unwrap_or_default();
    let (user_message, block) = match &job.origin {
        TurnOrigin::Owner => (Some(json!({ "text": job.text })), None),
        TurnOrigin::Project(_) => (None, None),
        TurnOrigin::Team(_) => (Some(json!({ "text": job.text })), None),
        TurnOrigin::Request(turn) => (
            Some(json!({
                "text": turn.text,
                "bot_request": request::marker(
                    &turn.request_id,
                    MarkerKind::Request,
                    &turn.from_bot_name,
                    &turn.to_bot_name,
                    turn.purpose,
                    turn.depth,
                ),
            })),
            Some(request::request_context(
                &turn.from_bot_name,
                &turn.to_bot_name,
                turn.purpose,
                turn.depth,
                &turn.text,
            )),
        ),
        TurnOrigin::Answer(turn) => (
            None,
            Some(request::answer_context(
                &turn.from_bot_name,
                &turn.to_bot_name,
                turn.purpose,
                &turn.request_text,
                turn.outcome
                    .as_ref()
                    .map(String::as_str)
                    .map_err(String::as_str),
            )),
        ),
    };
    if let Some(body) = user_message {
        job.persist(MessageRole::User, MessageKind::Text, body)?;
    }
    job.store.append_message(
        &job.chat_id,
        MessageRole::System,
        MessageKind::Turn,
        &json!({ "turn_id": job.turn_id, "status": TurnStatus::Running.as_str() }),
    )?;
    if let Some((text, truncated)) = &block {
        let mut body = json!({ "text": text });
        if *truncated {
            body["truncated"] = Value::Bool(true);
        }
        job.store.append_message(
            &job.chat_id,
            MessageRole::System,
            MessageKind::Context,
            &body,
        )?;
    }

    let home = BotsHome::at(PathBuf::from(&job.bot.home_path))?;
    if !home.root().is_dir() {
        return Err(BotError::internal(format!(
            "the bot home {} is missing",
            home.root().display()
        ))
        .into());
    }
    let project_worker = match &job.origin {
        TurnOrigin::Project(run) => Some(run.as_ref()),
        _ => None,
    };
    let team_worker = match &job.origin {
        TurnOrigin::Team(worker) => Some(worker.as_ref()),
        _ => None,
    };
    let worker = project_worker.is_some() || team_worker.is_some();
    let cwd = match (project_worker, team_worker) {
        (Some(run), _) => std::path::Path::new(&run.path),
        (_, Some(team)) => team.cwd.as_path(),
        _ => home.root(),
    };
    if !worker {
        let preamble_text = preamble::compose(
            &job.bot.name,
            &home.read_purpose()?,
            job.bot.permission_mode,
        );
        home.write_agent_files(&preamble_text)?;
    }
    // Home Chat gets only the bot's personal links; a team chat turn gets its
    // thread project's index; a project or worker turn gets its own checkout.
    let skill_context = match &job.origin {
        TurnOrigin::Team(team) => team.skills.clone(),
        TurnOrigin::Project(_) => None,
        _ => Some(project_skills::linked_context(
            &job.store,
            &job.home,
            &job.bot.id,
        )?),
    };
    let checkout_skills =
        project_worker.map(|run| project_skills::checkout_context(std::path::Path::new(&run.path)));
    let native_wanted = skill_context
        .as_ref()
        .filter(|_| project_skills::delivery(&job.bot) == BotSkillDelivery::Claude)
        .filter(|context| NativeSkills::necessary(context))
        .map(NativeSkills::fingerprint);

    let launch = launch::resolve(&job.bot)?;
    if live
        .as_ref()
        .is_some_and(|current| !current.matches(&job.bot.agent_id, &launch.spec))
    {
        job.store.set_chat_session(&job.chat_id, None)?;
        live.take().unwrap().close().await;
    } else if live
        .as_ref()
        .is_some_and(|current| !current.connection.is_alive())
    {
        *live = None;
    }
    // A changed skill set refreshes the Claude launch through the existing
    // session-resume path; the turn itself is never interrupted or replayed.
    if live
        .as_ref()
        .is_some_and(|current| current.native_fingerprint() != native_wanted)
    {
        live.take().unwrap().close().await;
    }
    let mut reused = false;
    if live.is_some() {
        // A kept team member without a scope was launched with no capability.
        let unscoped_member = team_worker.is_some_and(|team| team.keep && team.scope.is_none());
        match session_token.as_deref() {
            Some(token) if job.capabilities.rearm(token, &job.turn_id) => {
                *capability = Some(token.to_owned());
                reused = true;
            }
            None if unscoped_member => reused = true,
            _ => {
                job.store.set_chat_session(&job.chat_id, None)?;
                live.take().unwrap().close().await;
            }
        }
    }
    let mut fresh = false;
    if !reused {
        if let Some(token) = &session_token {
            job.capabilities.revoke(token);
        }
        let native = if native_wanted.is_some() {
            skill_context
                .as_ref()
                .map(|context| NativeSkills::prepare(&job.home, context))
        } else {
            None
        };
        let scope = match &job.origin {
            TurnOrigin::Team(team) => team.scope.clone(),
            TurnOrigin::Project(_) => None,
            _ => Some(CallerScope::Home),
        };
        let env = scope.map(|scope| {
            let token =
                job.capabilities
                    .issue_scoped(&job.bot.id, &job.chat_id, &job.turn_id, scope);
            *capability = Some(token.clone());
            [
                ("GOKO_HOME".into(), job.home.display().to_string()),
                ("GOKO_CLI".into(), cli_path().display().to_string()),
                ("GOKO_BOT_ID".into(), job.bot.id.clone()),
                ("GOKO_BOT_CHAT_ID".into(), job.chat_id.clone()),
                ("GOKO_BOT_TURN_ID".into(), job.turn_id.clone()),
                ("GOKO_BOT_CAPABILITY".into(), token),
            ]
        });
        let stored = if team_worker.is_some() {
            None
        } else {
            job.store.chat_session(&job.chat_id)?
        };
        let startup = acp_driver::start(
            &job.bot.agent_id,
            &launch,
            cwd,
            stored.as_deref(),
            env,
            native,
        );
        let (started, is_fresh) = tokio::select! {
            _ = cancel.recv() => return Err(TurnFailure::Cancelled),
            started = tokio::time::timeout(Duration::from_secs(90), startup) => {
                started.map_err(|_| BotError::internal("Agent setup timed out."))??
            },
        };
        job.store
            .set_chat_session(&job.chat_id, Some(started.session.session_id()))?;
        let reload_failed = started.reload_failed.clone();
        *live = Some(started);
        fresh = is_fresh;
        if let Some(error) = reload_failed {
            job.persist(
                MessageRole::System,
                MessageKind::Error,
                json!({ "text": format!(
                    "The agent could not reopen its earlier session ({error}), so this turn \
                     starts a new one with the bot's context and recent conversation."
                ) }),
            )?;
        }
    }
    let compacted = job
        .chats
        .lock()
        .unwrap()
        .get_mut(&job.chat_id)
        .is_some_and(|slot| std::mem::take(&mut slot.compacted));
    let current = live.as_mut().expect("a live session exists");
    let configure = acp_driver::apply_options(current, &job.bot, launch.mode_value, cwd, |text| {
        if team_worker.is_some() {
            let reason = text.trim_end_matches("; the agent's default is used.");
            return Err(BotError::invalid(format!(
                "{reason}. No team prompt was sent."
            )));
        }
        job.persist(
            MessageRole::System,
            MessageKind::Error,
            json!({ "text": text }),
        )?;
        Ok(())
    });
    tokio::select! {
        _ = cancel.recv() => return Err(TurnFailure::Cancelled),
        result = tokio::time::timeout(Duration::from_secs(30), configure) => {
            result.map_err(|_| BotError::internal("Agent configuration timed out."))??;
        }
    }
    // A live session already holds the skills index it was given; it is sent
    // again only when it changed, the session is new, or the agent compacted.
    let skills_index = skill_context
        .as_ref()
        .map(|skills| skills.index.as_str())
        .unwrap_or_default();
    let skills_hash = text_hash(skills_index);
    let send_skills = fresh || compacted || current.sent_skills != Some(skills_hash);
    if team_worker.is_none() && project_worker.is_none() {
        current.sent_skills = Some(skills_hash);
    }
    let session = &mut current.session;

    let body = block
        .as_ref()
        .map(|(text, _)| text.as_str())
        .unwrap_or(&job.text);
    let prompt = if let Some(team) = team_worker {
        match &team.resume {
            // After the agent compacted, its own copy of the thread is gone,
            // so it gets the full prompt again.
            Some(resume) if reused && !compacted => resume.clone(),
            _ => body.to_owned(),
        }
    } else if project_worker.is_some() {
        let context = format!("You are {}, a Goko project worker. Purpose: {}\nWork only in the assigned checkout. Do not commit, push, merge, or write outside this checkout. Report the changes and checks performed.", job.bot.name, home.read_purpose()?);
        job.store.append_message(
            &job.chat_id,
            MessageRole::System,
            MessageKind::Context,
            &json!({"text": context}),
        )?;
        let skills = checkout_skills
            .as_ref()
            .map(|skills| skills.index.as_str())
            .unwrap_or_default();
        format!("{context}\n\n{skills}\n\n{body}")
    } else {
        let skills = skills_index;
        // After the agent compacted, its summary may have lost the soul, the
        // memory and the recent talk, so they go again with the skills index.
        if fresh || compacted {
            let soul = home.read_soul()?;
            let memory = home.read_memory()?;
            let context = preamble::compose_context(&soul, &memory, &recent);
            job.store.append_message(
                &job.chat_id,
                MessageRole::System,
                MessageKind::Context,
                &json!({ "text": context }),
            )?;
            format!("{context}\n\n{skills}\n\n{body}")
        } else if send_skills {
            format!("{skills}\n\n{body}")
        } else {
            body.to_owned()
        }
    };

    let responder = session.responder();
    let assistant_id = uuid::Uuid::new_v4().to_string();
    let mut text = String::new();
    if cancel.try_recv().is_ok() {
        return Err(TurnFailure::Cancelled);
    }
    let mut cancel_open = true;
    // After a cancel, a non-team agent gets this long to finish before it is killed.
    let mut cancelling = false;
    let grace = tokio::time::sleep(Duration::MAX);
    tokio::pin!(grace);
    let mut turn = session.prompt(&prompt)?;
    let mut awaiting_worker = project_worker;
    let mut awaiting_team = team_worker;
    // A team reply over the cap keeps its first part and a note; the rest of
    // the stream is dropped and the turn ends as usual.
    let mut reply_cut = false;
    let stop_reason = loop {
        tokio::select! {
            item = turn.next() => {
              if let Some(run) = awaiting_worker.take().filter(|_| !matches!(&item, TurnItem::Finished(Err(_)))) {
                  let run = ProjectRuns::transition(&job.store, run, BotProjectRunStatus::Running, None)?;
                  job.emit(Event::BotProjectRunChanged { run });
              }
              if let Some(team) = awaiting_team.take().filter(|_| !matches!(&item, TurnItem::Finished(Err(_)))) {
                  if let Some(run_id) = &team.run_id {
                      if let Some(run) = TeamRuns::mark_running(&job.store, run_id, &job.turn_id)? {
                          job.emit(Event::BotTeamRunChanged { run_id: run.id, revision: run.revision });
                      }
                  }
              }
              match item {
                TurnItem::Update(update) => {
                    match acp_driver::translate(&job.bot.agent_id, &update) {
                        Update::Config => turn.track_config_update(&update),
                        Update::Usage(usage) => publish_usage(job, usage),
                        Update::Compacted => mark_compacted(job),
                        Update::Text(_) if reply_cut => {}
                        Update::Text(chunk) => {
                            let chunk = match team_worker {
                                Some(_) => cap_team_reply(&text, chunk, &mut reply_cut),
                                None => chunk,
                            };
                            text.push_str(&chunk);
                            job.emit(Event::BotChatDelta {
                                chat_id: job.chat_id.clone(),
                                message_id: assistant_id.clone(),
                                text: chunk,
                            });
                        }
                        Update::Message(kind, body) => {
                            job.persist(MessageRole::Assistant, kind, body)?;
                        }
                        Update::Ignore => {}
                    }
                }
                TurnItem::Permission(request) => {
                    handle_permission(job, &request, &responder)?;
                }
                TurnItem::Finished(result) => break result?.stop_reason,
              }
            }
            signal = cancel.recv(), if cancel_open => {
                if signal.is_none() {
                    cancel_open = false;
                } else {
                    turn.cancel();
                    if team_worker.is_some() {
                        return Err(TurnFailure::Cancelled);
                    }
                    if !cancelling {
                        cancelling = true;
                        grace.as_mut().reset(tokio::time::Instant::now() + CANCEL_GRACE);
                    }
                }
            }
            _ = &mut grace, if cancelling => {
                // The agent never confirmed the cancel; killing it keeps the session out of reuse.
                current.connection.shutdown().await;
                *assistant = Some((assistant_id, text));
                return Err(TurnFailure::Cancelled);
            }
        }
    };
    *assistant = Some((assistant_id, text));
    if stop_reason == "cancelled" {
        return Err(TurnFailure::Cancelled);
    }
    if stop_reason != "end_turn" {
        return Err(
            BotError::internal(format!("the agent returned stop reason '{stop_reason}'")).into(),
        );
    }
    Ok(())
}

/// FNV-1a over `text`, to notice a changed skills index without keeping it.
pub(crate) fn text_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// Marks a team reply cut at [`TEXT_CAP`].
pub(crate) const TEAM_REPLY_CUT: &str = "\n\n(reply cut at 64 KiB)";

/// The part of `chunk` that keeps a team reply within [`TEXT_CAP`]. Room for
/// [`TEAM_REPLY_CUT`] is always kept, so the chunk that would pass it is cut at
/// a character boundary and ends with the note; `cut` is set so later chunks
/// are dropped.
fn cap_team_reply(text: &str, chunk: String, cut: &mut bool) -> String {
    let room = TEXT_CAP.saturating_sub(TEAM_REPLY_CUT.len());
    if text.len().saturating_add(chunk.len()) <= room {
        return chunk;
    }
    *cut = true;
    let kept = crate::home::truncate(&chunk, room.saturating_sub(text.len()));
    format!("{kept}{TEAM_REPLY_CUT}")
}

/// The agent said it compacted, so the next turn sends the full context again.
fn mark_compacted(job: &TurnJob) {
    if let Some(slot) = job.chats.lock().unwrap().get_mut(&job.chat_id) {
        slot.compacted = true;
    }
}

fn publish_usage(job: &TurnJob, usage: BotUsage) {
    // An agent that does not say when it compacts is taken to have compacted
    // when its context shrinks.
    let guess = !acp_driver::reports_compaction(&job.bot.agent_id);
    let mut chats = job.chats.lock().unwrap();
    if let Some(slot) = chats.get_mut(&job.chat_id) {
        if slot.usage.as_ref() != Some(&usage) {
            if guess && slot.usage.as_ref().is_some_and(|old| usage.used < old.used) {
                slot.compacted = true;
            }
            slot.usage = Some(usage.clone());
            let _ = job
                .store
                .set_chat_context(&job.chat_id, usage.used, usage.size);
            job.emit(Event::BotChatUsage {
                chat_id: job.chat_id.clone(),
                usage,
            });
        }
    }
}

fn handle_permission(
    job: &TurnJob,
    request: &PermissionRequest,
    responder: &PermissionResponder,
) -> Result<(), TurnFailure> {
    if request.options.is_empty() {
        // The agent offered no choice: cancel it and record why, as the
        // design specifies, rather than showing an unanswerable card.
        responder.respond(&request.request_id, None);
        job.persist(
            MessageRole::System,
            MessageKind::Error,
            json!({
                "text": "the agent asked for permission with no options; the request was cancelled",
            }),
        )?;
        return Ok(());
    }
    if matches!(job.origin, TurnOrigin::Team(_)) {
        if let Some(option) = ChatManager::remembered_allow(&job.allowances, &job.chat_id, request)
        {
            responder.respond(&request.request_id, Some(&option));
            job.persist(
                MessageRole::System,
                MessageKind::Permission,
                json!({
                    "request_id": request_id_text(&request.request_id),
                    "option_id": option,
                    "state": "auto_allowed",
                }),
            )?;
            return Ok(());
        }
    }
    match acp_driver::answer_mode(job.bot.permission_mode, request) {
        Permission::Answer(option) => responder.respond(&request.request_id, option),
        Permission::AskOwner => {
            let team_only = matches!(job.origin, TurnOrigin::Team(_));
            if team_only
                && (request.options.len() > 32
                    || request.tool_call.to_string().len() > 24 * 1024
                    || request.options.iter().any(|option| {
                        option.name.len() + option.option_id.len() + option.kind.len() > 1024
                    })
                    || job
                        .chats
                        .lock()
                        .unwrap()
                        .get(&job.chat_id)
                        .is_some_and(|slot| slot.pending.len() >= 4))
            {
                responder.respond(&request.request_id, None);
                return Err(BotError::invalid(
                    "Team tool permission request exceeds the supported limit",
                )
                .into());
            }
            let request_id = request_id_text(&request.request_id);
            let options: Vec<BotPermissionOption> = request
                .options
                .iter()
                .filter(|option| {
                    !team_only || matches!(option.kind.as_str(), "allow_once" | "reject_once")
                })
                .map(|option| BotPermissionOption {
                    option_id: option.option_id.clone(),
                    name: option.name.clone(),
                    kind: option.kind.clone(),
                })
                .collect();
            job.persist(
                MessageRole::System,
                MessageKind::Permission,
                json!({
                    "request_id": request_id,
                    "tool_call": request.tool_call,
                    "options": options,
                    "state": "pending",
                }),
            )?;
            let card = BotPermission {
                request_id: request_id.clone(),
                chat_id: job.chat_id.clone(),
                tool_call: request.tool_call.clone(),
                options,
            };
            let (answer, answer_rx) = oneshot::channel();
            {
                let mut chats = job.chats.lock().unwrap();
                if let Some(slot) = chats.get_mut(&job.chat_id) {
                    slot.pending.insert(
                        request_id.clone(),
                        PendingPermission {
                            answer,
                            card: card.clone(),
                            team_only,
                        },
                    );
                    if let Some(running) = slot.turn.as_mut() {
                        if running.turn.turn_id == job.turn_id {
                            running.turn.status = TurnStatus::WaitingPermission;
                            let turn = running.turn.clone();
                            let chat_id = job.chat_id.clone();
                            let events = job.events.clone();
                            drop(chats);
                            let _ = events.send(Event::BotChatTurn { chat_id, turn });
                        }
                    }
                }
            }
            job.emit(Event::BotPermissionRequest {
                chat_id: job.chat_id.clone(),
                request: card,
            });
            let store = Arc::clone(&job.store);
            let chats = Arc::clone(&job.chats);
            let events = job.events.clone();
            let chat_id = job.chat_id.clone();
            let turn_id = job.turn_id.clone();
            let responder = responder.clone();
            let request_id_value = request.request_id.clone();
            tokio::spawn(async move {
                let option = answer_rx.await.ok().flatten();
                responder.respond(&request_id_value, option.as_deref());
                let pending_left = {
                    let mut chats = chats.lock().unwrap();
                    if let Some(slot) = chats.get_mut(&chat_id) {
                        slot.pending.remove(&request_id);
                        if slot.pending.is_empty() {
                            if let Some(running) = slot.turn.as_mut() {
                                if running.turn.turn_id == turn_id {
                                    running.turn.status = TurnStatus::Running;
                                    let turn = running.turn.clone();
                                    let _ = events.send(Event::BotChatTurn {
                                        chat_id: chat_id.clone(),
                                        turn,
                                    });
                                }
                            }
                        }
                        slot.pending.len()
                    } else {
                        0
                    }
                };
                let _ = pending_left;
                let body = json!({
                    "request_id": request_id,
                    "option_id": option,
                    "state": if option.is_some() { "answered" } else { "cancelled" },
                });
                if let Ok(message) = store.append_message(
                    &chat_id,
                    MessageRole::System,
                    MessageKind::Permission,
                    &body,
                ) {
                    let _ = events.send(Event::BotChatMessage {
                        chat_id: chat_id.clone(),
                        message,
                    });
                }
                let _ = events.send(Event::BotPermissionClosed {
                    chat_id,
                    request_id,
                });
            });
        }
    }
    Ok(())
}

fn request_id_text(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

async fn finish_turn(
    job: TurnJob,
    mut live: Option<LiveSession>,
    status: TurnStatus,
    message: Option<String>,
    assistant: Option<(String, String)>,
    capability: Option<String>,
) {
    let worker = matches!(job.origin, TurnOrigin::Project(_) | TurnOrigin::Team(_));
    let status = if worker
        && status == TurnStatus::Cancelled
        && job
            .chats
            .lock()
            .unwrap()
            .get(&job.chat_id)
            .is_some_and(|slot| slot.shutting_down)
    {
        TurnStatus::Interrupted
    } else {
        status
    };
    let final_text = assistant
        .as_ref()
        .map(|(_, text)| text.clone())
        .unwrap_or_default();
    let error_text = message.clone().unwrap_or_default();
    let answer = match &job.origin {
        TurnOrigin::Request(turn) => {
            let outcome = match status {
                TurnStatus::Done if final_text.is_empty() => Ok(EMPTY_ANSWER.to_owned()),
                TurnStatus::Done => Ok(final_text.clone()),
                TurnStatus::Cancelled => Err("the turn was cancelled".to_owned()),
                TurnStatus::Error => Err(error_text.clone()),
                _ => Err("the turn ended before an answer".to_owned()),
            };
            match job.store.request(&turn.request_id) {
                Ok(Some(row)) if row.status == BotRequestStatus::Running => {
                    let marked = match &outcome {
                        Ok(text) => job.store.mark_request_answered(&turn.request_id, text),
                        Err(error) => job.store.mark_request_failed(&turn.request_id, error),
                    };
                    marked
                        .ok()
                        .map(|row| (AnswerRoute::from_turn(turn, &row), outcome))
                }
                _ => None,
            }
        }
        _ => None,
    };
    if let Some((id, text)) = assistant {
        if !text.is_empty() {
            if let Ok(message) = job.store.append_message_with_id(
                &id,
                &job.chat_id,
                MessageRole::Assistant,
                MessageKind::Text,
                &cap_body(json!({ "text": text })),
            ) {
                job.emit(Event::BotChatMessage {
                    chat_id: job.chat_id.clone(),
                    message,
                });
            }
        }
    }
    if let Some(text) = message {
        let _ = job.persist(
            MessageRole::Assistant,
            MessageKind::Error,
            json!({ "text": text }),
        );
    }
    close_permissions(&job);
    let mut terminal = json!({ "turn_id": job.turn_id, "status": status.as_str() });
    if worker && !error_text.is_empty() {
        terminal["error"] = json!(error_text);
    }
    let written = job.store.append_message(
        &job.chat_id,
        MessageRole::System,
        MessageKind::Turn,
        &terminal,
    );

    let kept = {
        let mut chats = job.chats.lock().unwrap();
        let mut kept = false;
        if let Some(slot) = chats.get_mut(&job.chat_id) {
            let keep_member = status == TurnStatus::Done
                && matches!(&job.origin, TurnOrigin::Team(team) if team.keep)
                && !slot.shutting_down;
            if std::mem::take(&mut slot.restart) {
                let _ = job.store.set_chat_session(&job.chat_id, None);
            } else if (!worker || keep_member)
                && live.as_ref().is_some_and(|live| live.connection.is_alive())
            {
                slot.live = live.take();
                slot.session_token = capability.clone();
                slot.team_member = keep_member;
                kept = true;
            }
            if let Some(mut running) = slot.turn.take() {
                running.turn.status = status;
                running.turn.ended_at = Some(now_ms());
                job.emit(Event::BotChatTurn {
                    chat_id: job.chat_id.clone(),
                    turn: running.turn,
                });
            }
        }
        kept
    };

    if let Some(token) = capability {
        if kept {
            job.capabilities.expire_after(&token, job.capability_grace);
        } else {
            job.capabilities.revoke(&token);
        }
    }

    let runtime = job.runtime();
    if let Some((route, outcome)) = answer {
        let _ = runtime.deliver_answer(&route, outcome);
    }
    if let Ok(Some(bot)) = job.store.bot(&job.bot.id) {
        runtime.start_next(&bot, &job.chat_id);
    }

    if let Some(live) = live {
        if matches!(job.origin, TurnOrigin::Team(_)) {
            live.connection.shutdown().await;
        } else {
            live.close().await;
        }
    }

    if let TurnOrigin::Team(team) = &job.origin {
        if kept {
            schedule_idle(&job);
        } else {
            job.chats.lock().unwrap().remove(&job.chat_id);
        }
        if let Some(sender) = team.outcome.lock().unwrap().take() {
            let (status, error) = match written {
                Ok(_) => (status, (!error_text.is_empty()).then_some(error_text)),
                Err(error) => (TurnStatus::Interrupted, Some(error.to_string())),
            };
            let _ = sender.send(TeamTurnResult {
                status,
                text: final_text,
                error,
            });
        }
        return;
    }

    if let TurnOrigin::Project(run) = &job.origin {
        let (outcome, error) = match written {
            Ok(_) => (
                ProjectRuns::outcome(status),
                (!error_text.is_empty()).then_some(error_text),
            ),
            Err(error) => (
                BotProjectRunStatus::Failed,
                Some(format!("Could not persist the worker outcome: {error}")),
            ),
        };
        if let Ok(run) = ProjectRuns::transition(&job.store, run, outcome, error) {
            job.emit(Event::BotProjectRunChanged { run });
        }
        job.chats.lock().unwrap().remove(&job.chat_id);
        return;
    }

    schedule_idle(&job);
}

/// Close every card still open when the turn ends.
fn close_permissions(job: &TurnJob) {
    let drained: Vec<String> = {
        let mut chats = job.chats.lock().unwrap();
        match chats.get_mut(&job.chat_id) {
            Some(slot) => slot.pending.drain().map(|(id, _)| id).collect(),
            None => Vec::new(),
        }
    };
    for request_id in drained {
        let _ = job.store.append_message(
            &job.chat_id,
            MessageRole::System,
            MessageKind::Permission,
            &json!({ "request_id": request_id, "state": "closed" }),
        );
        let _ = job.events.send(Event::BotPermissionClosed {
            chat_id: job.chat_id.clone(),
            request_id,
        });
    }
}

/// Close the chat's ACP session once it has been idle for the timeout.
fn schedule_idle(job: &TurnJob) {
    let mut chats = job.chats.lock().unwrap();
    let Some(slot) = chats.get_mut(&job.chat_id) else {
        return;
    };
    if slot.turn.is_some() || !slot.pending.is_empty() || slot.live.is_none() {
        return;
    }
    if let Some(idle) = slot.idle.take() {
        idle.abort();
    }
    let idle_timeout = if slot.team_member {
        job.idle_timeout.min(TEAM_IDLE)
    } else {
        job.idle_timeout
    };
    let chats = Arc::clone(&job.chats);
    let capabilities = Arc::clone(&job.capabilities);
    let chat_id = job.chat_id.clone();
    slot.idle = Some(tokio::spawn(async move {
        tokio::time::sleep(idle_timeout).await;
        let (live, token) = {
            let mut chats = chats.lock().unwrap();
            let Some(slot) = chats.get_mut(&chat_id) else {
                return;
            };
            if slot.turn.is_some() || !slot.pending.is_empty() {
                return;
            }
            let taken = (slot.live.take(), slot.session_token.take());
            if slot.team_member && slot.queued.is_empty() {
                chats.remove(&chat_id);
            }
            taken
        };
        if let Some(token) = token {
            capabilities.revoke(&token);
        }
        if let Some(live) = live {
            live.session.close().await;
            live.connection.shutdown().await;
        }
    }));
}

/// Cap a message body at [`MESSAGE_CAP`], marking a truncated one.
fn cap_body(value: Value) -> Value {
    let serialized = serde_json::to_string(&value).unwrap_or_default();
    if serialized.len() <= MESSAGE_CAP {
        return value;
    }
    match value {
        Value::Object(mut map) => {
            for key in ["text", "content"] {
                if let Some(Value::String(text)) = map.get_mut(key) {
                    *text = truncate(text, MESSAGE_CAP / 2).to_owned();
                    map.insert("truncated".to_owned(), Value::Bool(true));
                    return Value::Object(map);
                }
            }
            json!({
                "truncated": true,
                "body": truncate(&serialized, MESSAGE_CAP / 2),
            })
        }
        other => json!({
            "truncated": true,
            "body": truncate(&serde_json::to_string(&other).unwrap_or_default(), MESSAGE_CAP / 2),
        }),
    }
}

/// `gokoc` sits beside the running daemon binary.
fn cli_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()))
        .map(|dir| dir.join(if cfg!(windows) { "gokoc.exe" } else { "gokoc" }))
        .unwrap_or_else(|| PathBuf::from("gokoc"))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        cap_team_reply, AnswerTurn, ChatManager, RequestTurn, TurnOrigin, MESSAGE_CAP,
        TEAM_REPLY_CUT, TEXT_CAP,
    };
    use crate::capability::CapabilityRegistry;
    use crate::error::BotError;
    use crate::home::BotsHome;
    use crate::store::{BotChanges, BotRecord, BotRequestRecord, BotStore, NewBot, NewBotRequest};
    use app_core::acp::PermissionRequest;
    use app_core::test_support::TempDir;
    use protocol::bot::{
        BotMessage, BotPermission, BotPermissionOption, BotRequestPurpose, BotRequestReceipt,
        BotRequestStatus, MessageKind, MessageRole, PermissionMode, TurnStatus,
    };
    use protocol::message::Event;
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::sync::broadcast;

    struct Harness {
        _temp: TempDir,
        store: Arc<BotStore>,
        manager: ChatManager,
        bot: BotRecord,
        log: PathBuf,
        pid: PathBuf,
        gate: PathBuf,
    }

    impl Harness {
        fn new(case: &str, mode: PermissionMode, idle: Duration, grace: Duration) -> Self {
            let temp = TempDir::new("bot-chat");
            let home = temp.path().to_path_buf();
            let store = Arc::new(BotStore::open(&home).unwrap());
            let root = home.join("bots/scout");
            BotsHome::create(&root, "Scout", "Watch the repo").unwrap();
            let log = home.join("agent.log");
            let pid = home.join("agent.pid");
            let gate = home.join("agent.gate");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../app-core/tests/fixtures/fake_acp_agent.py");
            let command = format!(
                "FAKE_ACP_CASE={case} FAKE_ACP_LOG={} FAKE_ACP_PIDFILE={} FAKE_ACP_GATE={} python3 {}",
                log.display(),
                pid.display(),
                gate.display(),
                fixture.display()
            );
            let bot = store
                .create_bot(NewBot {
                    name: "Scout".into(),
                    slug: "scout".into(),
                    agent_id: if mode == PermissionMode::ReadOnly {
                        "claude"
                    } else {
                        "codex"
                    }
                    .into(),
                    agent_label: "Fake".into(),
                    agent_command: command,
                    extra_args: Vec::new(),
                    permission_mode: mode,
                    model: None,
                    effort: None,
                    home_path: root.display().to_string(),
                    created_at: 0,
                })
                .unwrap();
            let (events, _rx) = broadcast::channel::<Event>(256);
            let manager = ChatManager::new(
                Arc::clone(&store),
                home.clone(),
                events,
                Arc::new(CapabilityRegistry::new()),
            )
            .with_timings(idle, grace);
            Self {
                _temp: temp,
                store,
                manager,
                bot,
                log,
                pid,
                gate,
            }
        }

        fn chat(&self) -> String {
            self.bot.chat_id.clone()
        }

        fn open_gate(&self) {
            std::fs::write(&self.gate, b"").unwrap();
        }

        fn send(&self, text: &str) -> String {
            self.manager.send(&self.bot, &self.chat(), text).unwrap()
        }

        async fn turn(&self, text: &str) -> TurnStatus {
            wait_status(&self.store, &self.chat(), &self.send(text)).await
        }

        fn config(&self) -> Vec<(String, String)> {
            log_events(&self.log)
                .iter()
                .filter(|line| line["event"] == "set_config_option")
                .map(|line| {
                    (
                        line["configId"].as_str().unwrap().to_owned(),
                        line["value"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        }

        fn apply(&mut self, changes: BotChanges) {
            self.bot = self.store.update_bot(&self.bot.id, changes).unwrap();
        }
    }

    fn configured(case: &str, mode: PermissionMode) -> Harness {
        let mut h = Harness::new(case, mode, Duration::from_secs(60), Duration::from_secs(1));
        h.apply(BotChanges {
            agent_id: Some("claude".into()),
            ..Default::default()
        });
        h
    }

    #[tokio::test]
    async fn options_are_set_only_when_different() {
        let mut h = configured("config", PermissionMode::ReadOnly);
        h.apply(BotChanges {
            model: Some("fast".into()),
            effort: Some("high".into()),
            ..Default::default()
        });
        assert_eq!(h.turn("first").await, TurnStatus::Done);
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        assert_eq!(
            h.config(),
            [
                ("engine".into(), "fast".into()),
                ("reasoning".into(), "high".into()),
                ("access".into(), "plan".into()),
            ]
        );
    }

    #[tokio::test]
    async fn an_unlisted_model_adds_an_error_message_and_continues() {
        let mut h = configured("config", PermissionMode::Ask);
        h.apply(BotChanges {
            model: Some("unknown".into()),
            ..Default::default()
        });
        assert_eq!(h.turn("message").await, TurnStatus::Done);
        let errors: Vec<_> = messages(&h.store, &h.chat())
            .into_iter()
            .filter(|msg| msg.kind == MessageKind::Error)
            .collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].body["text"],
            "Fake does not offer model unknown; the agent's default is used."
        );
    }

    #[tokio::test]
    async fn an_unlisted_mode_fails_closed_without_prompting() {
        let h = configured("config", PermissionMode::AcceptEdits);
        assert_eq!(h.turn("message").await, TurnStatus::Error);
        assert!(log_events(&h.log)
            .iter()
            .all(|line| line["event"] != "prompt"));
        assert!(
            messages(&h.store, &h.chat())
                .iter()
                .any(|msg| msg.body["text"]
                    == "Could not set Fake to accept-edits; nothing was sent.")
        );
    }

    #[tokio::test]
    async fn saved_codex_read_only_is_not_downgraded() {
        let mut h = configured("config", PermissionMode::ReadOnly);
        h.apply(BotChanges {
            agent_id: Some("codex".into()),
            ..Default::default()
        });
        assert_eq!(h.turn("message").await, TurnStatus::Error);
        assert!(!h.log.exists(), "no Codex process should start");
        assert_eq!(
            h.store.bot(&h.bot.id).unwrap().unwrap().permission_mode,
            PermissionMode::ReadOnly
        );
    }

    #[tokio::test]
    async fn full_access_skips_the_mode_check() {
        let h = configured("config", PermissionMode::FullAccess);
        assert_eq!(h.turn("message").await, TurnStatus::Done);
    }

    #[tokio::test]
    async fn read_only_rejects_switch_mode_and_unkinded_requests() {
        let h = configured("perm_kinds", PermissionMode::ReadOnly);
        assert_eq!(h.turn("message").await, TurnStatus::Done);
        let events = log_events(&h.log);
        let answers = events
            .iter()
            .find(|line| line["event"] == "perm_kinds")
            .unwrap();
        assert_eq!(
            answers["answers"],
            serde_json::json!(["allow", "deny", "deny"])
        );
    }

    #[tokio::test]
    async fn config_option_update_is_tracked_not_persisted() {
        let h = configured("config", PermissionMode::ReadOnly);
        assert_eq!(h.turn("change mode").await, TurnStatus::Done);
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        assert_eq!(
            h.config(),
            [
                ("access".into(), "plan".into()),
                ("access".into(), "plan".into())
            ]
        );
        assert!(messages(&h.store, &h.chat())
            .iter()
            .all(|msg| msg.kind != MessageKind::Unknown));
    }

    #[tokio::test]
    async fn load_without_options_sends_every_set_value() {
        let mut h = configured("config_noload", PermissionMode::ReadOnly);
        h.apply(BotChanges {
            model: Some("fast".into()),
            effort: Some("low".into()),
            ..Default::default()
        });
        h.store.set_chat_session(&h.chat(), Some("saved")).unwrap();
        assert_eq!(h.turn("message").await, TurnStatus::Done);
        assert_eq!(
            h.config(),
            [
                ("engine".into(), "fast".into()),
                ("reasoning".into(), "low".into()),
                ("access".into(), "plan".into())
            ]
        );
        assert!(log_events(&h.log)
            .iter()
            .any(|line| line["event"] == "prompt" && line["sessionId"] == "saved"));
    }

    #[tokio::test]
    async fn usage_is_emitted_and_returned_by_open_chat() {
        let h = configured("config", PermissionMode::Ask);
        let mut events = h.manager.events.subscribe();
        for text in ["first", "second"] {
            assert_eq!(h.turn(text).await, TurnStatus::Done);
        }
        let usage = h.manager.open_chat(&h.bot).unwrap().usage.unwrap();
        assert_eq!((usage.used, usage.size), (15022, 200000));
        assert_eq!(usage.cost.as_ref().unwrap().currency, "USD");
        let mut reported = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Event::BotChatUsage { chat_id, usage } = event {
                assert_eq!(chat_id, h.chat());
                reported.push(usage);
            }
        }
        assert_eq!(reported.len(), 2, "duplicate updates are not emitted");
        assert!(reported[0].cost.is_none());
        assert_eq!(reported[1], usage);
        // The size is kept in bot.db, so it outlives the agent and a restart.
        assert_eq!(
            h.manager.store.chat_context(&h.chat()).unwrap(),
            Some((15022, 200000))
        );
    }

    #[tokio::test]
    async fn a_model_change_keeps_the_process() {
        let mut h = configured("config", PermissionMode::Ask);
        assert_eq!(h.turn("first").await, TurnStatus::Done);
        let pid = std::fs::read_to_string(&h.pid).unwrap();
        h.apply(BotChanges {
            model: Some("accurate".into()),
            ..Default::default()
        });
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        assert_eq!(std::fs::read_to_string(&h.pid).unwrap(), pid);
        assert_eq!(h.config(), [("engine".into(), "accurate".into())]);
    }

    #[tokio::test]
    async fn clearing_an_override_restores_the_session_default() {
        let mut h = configured("config", PermissionMode::Ask);
        h.apply(BotChanges {
            model: Some("fast".into()),
            effort: Some("high".into()),
            ..Default::default()
        });
        assert_eq!(h.turn("first").await, TurnStatus::Done);
        let pid = std::fs::read_to_string(&h.pid).unwrap();
        h.apply(BotChanges {
            model: Some(String::new()),
            effort: Some(String::new()),
            ..Default::default()
        });
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        assert_eq!(std::fs::read_to_string(&h.pid).unwrap(), pid);
        assert_eq!(
            h.config()[2..],
            [
                ("engine".into(), "default-model".into()),
                ("reasoning".into(), "low".into()),
            ]
        );
    }

    #[tokio::test]
    async fn a_command_change_starts_a_new_process() {
        let mut h = configured("config", PermissionMode::Ask);
        assert_eq!(h.turn("first").await, TurnStatus::Done);
        let pid = std::fs::read_to_string(&h.pid).unwrap();
        h.apply(BotChanges {
            agent_command: Some(format!("UPDATED=1 {}", h.bot.agent_command)),
            ..Default::default()
        });
        h.manager.restart_bot(&h.bot).unwrap();
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        assert_ne!(std::fs::read_to_string(&h.pid).unwrap(), pid);
        assert!(log_events(&h.log)
            .iter()
            .all(|line| line["event"] != "session_load"));
    }

    #[tokio::test]
    async fn a_running_turn_restarts_after_it_ends() {
        let mut h = Harness::new(
            "perm_options",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(1),
        );
        let first = h.send("first");
        wait_pending(&h.manager, &h.chat()).await;
        let pid = std::fs::read_to_string(&h.pid).unwrap();
        let request = pending_request(&h.store, &h.chat());
        let queued = h.send("queued");
        let command = h.bot.agent_command.replace("CASE=perm_options", "CASE=ok");
        h.apply(BotChanges {
            agent_command: Some(command),
            ..Default::default()
        });
        h.manager.restart_bot(&h.bot).unwrap();
        assert_eq!(std::fs::read_to_string(&h.pid).unwrap(), pid);
        h.manager
            .answer(&h.bot, &h.chat(), &request, Some("allow"))
            .unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        assert_eq!(
            wait_status(&h.store, &h.chat(), &queued).await,
            TurnStatus::Done
        );
        assert_ne!(std::fs::read_to_string(&h.pid).unwrap(), pid);
    }

    async fn wait_status(store: &BotStore, chat_id: &str, turn_id: &str) -> TurnStatus {
        let result = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (messages, _) = store.messages(chat_id, None, 500).unwrap_or_default();
                if let Some(message) = messages.iter().rev().find(|message| {
                    message.kind == MessageKind::Turn
                        && message.body.get("turn_id").and_then(Value::as_str) == Some(turn_id)
                }) {
                    if let Some(status) = message
                        .body
                        .get("status")
                        .and_then(Value::as_str)
                        .and_then(TurnStatus::parse)
                    {
                        if matches!(
                            status,
                            TurnStatus::Done
                                | TurnStatus::Cancelled
                                | TurnStatus::Error
                                | TurnStatus::Interrupted
                        ) {
                            return status;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        match result {
            Ok(status) => status,
            Err(_) => {
                let (messages, _) = store.messages(chat_id, None, 500).unwrap_or_default();
                panic!(
                    "the turn {turn_id} should finish; messages: {:#?}",
                    messages
                        .iter()
                        .map(|message| (&message.kind, &message.body))
                        .collect::<Vec<_>>()
                )
            }
        }
    }

    async fn wait_pending(manager: &ChatManager, chat_id: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while manager.open_permission_count(chat_id) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a permission card should open");
    }

    fn pending_request(store: &BotStore, chat_id: &str) -> String {
        let (messages, _) = store.messages(chat_id, None, 500).unwrap();
        messages
            .iter()
            .rev()
            .find(|message| {
                message.kind == MessageKind::Permission
                    && message.body.get("state").and_then(Value::as_str) == Some("pending")
            })
            .and_then(|message| message.body.get("request_id").and_then(Value::as_str))
            .expect("a pending permission message")
            .to_owned()
    }

    fn messages(store: &BotStore, chat_id: &str) -> Vec<protocol::bot::BotMessage> {
        let (mut all, mut more) = store.messages(chat_id, None, 500).unwrap();
        while more {
            let (older, next) = store.messages(chat_id, Some(all[0].seq), 500).unwrap();
            all.splice(0..0, older);
            more = next;
        }
        all
    }

    fn log_events(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    async fn wait_log(path: &Path, event: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if log_events(path)
                    .iter()
                    .any(|entry| entry["event"].as_str() == Some(event))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the agent never logged {event}"));
    }

    #[tokio::test]
    async fn a_turn_streams_text_and_persists_the_final_message() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("hello");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        let all = messages(&h.store, &h.chat());
        assert!(all.iter().any(|message| {
            message.role == MessageRole::User
                && message.kind == MessageKind::Text
                && message.body["text"] == "hello"
        }));
        let context = all
            .iter()
            .find(|message| message.kind == MessageKind::Context)
            .expect("a new session carries the context block");
        assert!(context.body["text"].as_str().unwrap().contains("# Scout"));
        let assistant: Vec<_> = all
            .iter()
            .filter(|message| {
                message.role == MessageRole::Assistant && message.kind == MessageKind::Text
            })
            .collect();
        assert_eq!(assistant.len(), 1);
        assert_eq!(assistant[0].body["text"], "feat: demo");
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_tool_call_becomes_a_persisted_message() {
        let h = Harness::new(
            "tool",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("read it");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        let tool = messages(&h.store, &h.chat())
            .into_iter()
            .find(|message| message.kind == MessageKind::ToolCall)
            .expect("a tool_call message");
        assert_eq!(tool.body["sessionUpdate"], "tool_call");
        assert_eq!(tool.body["title"], "Read README.md");
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_tool_body_over_one_mib_is_stored_truncated() {
        let h = Harness::new(
            "big_tool",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("read the big file");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        let tool = messages(&h.store, &h.chat())
            .into_iter()
            .find(|message| message.kind == MessageKind::ToolCall)
            .expect("a tool_call message");
        assert_eq!(tool.body["truncated"], true);
        assert!(serde_json::to_string(&tool.body).unwrap().len() <= MESSAGE_CAP);
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_permission_card_waits_for_allow() {
        let h = Harness::new(
            "perm_options",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("edit it");
        wait_pending(&h.manager, &h.chat()).await;
        assert_eq!(
            h.manager.turn(&h.chat()).unwrap().status,
            TurnStatus::WaitingPermission
        );
        let request_id = pending_request(&h.store, &h.chat());
        h.manager
            .answer(&h.bot, &h.chat(), &request_id, Some("allow"))
            .unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        assert_eq!(h.manager.open_permission_count(&h.chat()), 0);
        let responses: Vec<Value> = log_events(&h.log)
            .into_iter()
            .filter_map(|entry| entry.get("response").cloned())
            .collect();
        assert!(responses.iter().any(|response| {
            response
                .pointer("/result/outcome/optionId")
                .and_then(Value::as_str)
                == Some("allow")
        }));
        // A second answer gets not_found.
        assert_eq!(
            h.manager
                .answer(&h.bot, &h.chat(), &request_id, Some("allow"))
                .unwrap_err()
                .code,
            protocol::message::ErrorCode::NotFound
        );
        h.manager.shutdown().await;
    }

    #[test]
    fn a_team_reply_over_the_cap_keeps_its_start_and_a_note() {
        let mut cut = false;
        let head = "a".repeat(TEXT_CAP - 100);
        assert_eq!(cap_team_reply("", head.clone(), &mut cut), head);
        assert!(!cut);
        // A multi-byte character straddling the cut is dropped whole.
        let chunk = format!(
            "{}é{}",
            "b".repeat(100 - TEAM_REPLY_CUT.len() - 1),
            "c".repeat(500)
        );
        let kept = cap_team_reply(&head, chunk, &mut cut);
        assert!(cut);
        assert!(kept.ends_with(TEAM_REPLY_CUT), "{kept}");
        assert!(!kept.contains('é'));
        assert!(head.len() + kept.len() <= TEXT_CAP);
    }

    #[test]
    fn cap_body_bounds_an_object_with_a_non_string_content() {
        let big = "x".repeat(MESSAGE_CAP + 10);
        let capped = super::cap_body(json!({"content": [{"text": big}], "kind": "execute"}));
        assert_eq!(capped["truncated"], true);
        assert!(serde_json::to_string(&capped).unwrap().len() <= MESSAGE_CAP);
    }

    #[test]
    fn a_remembered_allowance_matches_only_the_identical_request() {
        let allowances = Mutex::new(HashMap::new());
        let card = BotPermission {
            request_id: "p1".into(),
            chat_id: "c1".into(),
            tool_call: json!({"kind": "edit", "title": "Edit src/main.rs", "rawInput": {"c": 1}}),
            options: vec![BotPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        };
        ChatManager::remember_allowance(&allowances, "c1", &card);
        let request_with = |kind: &str, title: &str, input: i32| PermissionRequest {
            session_id: "s1".into(),
            request_id: json!(1),
            tool_call: json!({"kind": kind, "title": title, "rawInput": {"c": input}}),
            options: vec![app_core::acp::PermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        };
        let request = |kind: &str, title: &str| request_with(kind, title, 1);
        assert_eq!(
            ChatManager::remembered_allow(&allowances, "c1", &request("edit", "Edit src/main.rs")),
            Some("allow".into())
        );
        assert_eq!(
            ChatManager::remembered_allow(
                &allowances,
                "c1",
                &request_with("edit", "Edit src/main.rs", 2)
            ),
            None
        );
        assert_eq!(
            ChatManager::remembered_allow(&allowances, "c1", &request("edit", "Edit src/lib.rs")),
            None
        );
        assert_eq!(
            ChatManager::remembered_allow(&allowances, "c1", &request("read", "Edit src/main.rs")),
            None
        );
        assert_eq!(
            ChatManager::remembered_allow(&allowances, "c2", &request("edit", "Edit src/main.rs")),
            None
        );
    }

    #[tokio::test]
    async fn a_permission_request_with_no_options_is_cancelled() {
        let h = Harness::new(
            "perm",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("do it");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        let all = messages(&h.store, &h.chat());
        assert!(!all
            .iter()
            .any(|message| message.kind == MessageKind::Permission));
        assert!(all.iter().any(|message| {
            message.kind == MessageKind::Error
                && message.body["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("no options"))
        }));
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_denied_permission_ends_the_turn_cancelled() {
        let h = Harness::new(
            "perm_options",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("edit it");
        wait_pending(&h.manager, &h.chat()).await;
        let request_id = pending_request(&h.store, &h.chat());
        h.manager
            .answer(&h.bot, &h.chat(), &request_id, Some("deny"))
            .unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Cancelled
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_ends_the_turn_cancelled() {
        let h = Harness::new(
            "cancel_once",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = h.send("one");
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.manager.cancel(&h.bot, &h.chat()).unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Cancelled
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn empty_long_and_paused_sends_are_refused() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        assert!(h.manager.send(&h.bot, &h.chat(), "").is_err());
        assert!(h
            .manager
            .send(&h.bot, &h.chat(), &"x".repeat(TEXT_CAP + 1))
            .is_err());
        let paused = h
            .store
            .update_bot(
                &h.bot.id,
                BotChanges {
                    paused: Some(true),
                    ..BotChanges::default()
                },
            )
            .unwrap();
        assert!(h.manager.send(&paused, &h.chat(), "hello").is_err());
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn one_turn_queues_and_a_third_send_is_busy() {
        let h = Harness::new(
            "cancel_once",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        wait_log(&h.log, "prompt").await;
        let second = h.send("two");
        assert_ne!(first, second);
        let busy = h.manager.send(&h.bot, &h.chat(), "three").unwrap_err();
        assert!(busy.message.contains("busy"));
        h.manager.cancel(&h.bot, &h.chat()).unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Cancelled
        );
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn shutdown_keeps_a_queued_owner_message_as_an_interrupted_turn() {
        let h = Harness::new(
            "hang_prompt",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        h.send("one");
        wait_log(&h.log, "prompt").await;
        let second = h.send("two");
        h.manager.shutdown().await;
        let messages = messages(&h.store, &h.chat());
        assert!(messages.iter().any(|m| m.body["text"] == "two"));
        assert!(messages
            .iter()
            .any(|m| m.body["turn_id"] == second.as_str() && m.body["status"] == "interrupted"));
    }

    #[tokio::test]
    async fn a_home_turn_cancel_ends_even_if_the_agent_never_answers() {
        let h = Harness::new(
            "hang_prompt",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        wait_log(&h.log, "prompt").await;
        h.manager.cancel(&h.bot, &h.chat()).unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Cancelled
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn an_idle_chat_closes_its_session() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        let turn_id = h.send("hello");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        wait_log(&h.log, "session_close").await;
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn an_open_permission_request_prevents_the_idle_close() {
        let h = Harness::new(
            "perm_second",
            PermissionMode::Ask,
            Duration::from_secs(1),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        let second = h.send("two");
        wait_pending(&h.manager, &h.chat()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !log_events(&h.log)
                .iter()
                .any(|entry| entry["event"].as_str() == Some("session_close")),
            "the session must stay open while a card waits"
        );
        let request_id = pending_request(&h.store, &h.chat());
        h.manager
            .answer(&h.bot, &h.chat(), &request_id, Some("allow"))
            .unwrap();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_restart_marks_the_open_turn_interrupted() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        h.store
            .append_message(
                &h.chat(),
                MessageRole::System,
                MessageKind::Turn,
                &serde_json::json!({"turn_id": "lost", "status": "running"}),
            )
            .unwrap();
        h.manager.mark_interrupted().unwrap();
        let last = h.store.last_turn_message(&h.chat()).unwrap().unwrap();
        assert_eq!(last.body["status"], "interrupted");
        assert_eq!(last.body["turn_id"], "lost");
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn the_turn_environment_carries_the_capability_and_the_bot_ids() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_millis(100),
        );
        let turn_id = h.send("hello");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        let env = log_events(&h.log)
            .into_iter()
            .find(|entry| entry["event"].as_str() == Some("env"))
            .expect("the agent logs its environment");
        let token = env["GOKO_BOT_CAPABILITY"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(env["GOKO_BOT_ID"], h.bot.id.as_str());
        assert_eq!(env["GOKO_BOT_CHAT_ID"], h.chat().as_str());
        assert_eq!(env["GOKO_BOT_TURN_ID"], turn_id.as_str());
        assert!(env["GOKO_CLI"].as_str().unwrap().ends_with("gokoc"));
        assert_eq!(
            env["GOKO_HOME"],
            h.store.path().parent().unwrap().to_str().unwrap()
        );
        assert!(h.manager.capabilities().authenticate(token).is_some());
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(h.manager.capabilities().authenticate(token).is_none());
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_later_turn_of_the_same_session_rearms_the_capability() {
        let h = Harness::new(
            "gate",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_millis(200),
        );
        h.open_gate();
        let first = h.send("one");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        let token = log_events(&h.log)
            .into_iter()
            .find(|entry| entry["event"].as_str() == Some("env"))
            .expect("the agent logs its environment")["GOKO_BOT_CAPABILITY"]
            .as_str()
            .unwrap()
            .to_owned();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(h.manager.capabilities().authenticate(&token).is_none());

        std::fs::remove_file(&h.gate).unwrap();
        let second = h.send("two");
        wait_prompt(&h.log, "two").await;
        let caller = h.manager.capabilities().authenticate(&token).unwrap();
        assert_eq!(caller.bot_id, h.bot.id);
        assert_eq!(caller.chat_id, h.chat());
        assert_eq!(caller.turn_id, second);
        h.open_gate();
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        assert_eq!(
            log_events(&h.log)
                .iter()
                .filter(|entry| entry["event"].as_str() == Some("env"))
                .count(),
            1,
            "the second turn reuses the one process"
        );
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn an_idle_close_forgets_the_capability() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_millis(50),
            Duration::from_millis(200),
        );
        let turn_id = h.send("hello");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &turn_id).await,
            TurnStatus::Done
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(h.manager.capabilities().len(), 0);
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_launch_change_issues_a_new_capability() {
        let mut h = configured("config", PermissionMode::Ask);
        assert_eq!(h.turn("first").await, TurnStatus::Done);
        h.apply(BotChanges {
            agent_command: Some(format!("UPDATED=1 {}", h.bot.agent_command)),
            ..Default::default()
        });
        h.manager.restart_bot(&h.bot).unwrap();
        assert_eq!(h.turn("second").await, TurnStatus::Done);
        let tokens: Vec<String> = log_events(&h.log)
            .into_iter()
            .filter(|entry| entry["event"].as_str() == Some("env"))
            .map(|entry| entry["GOKO_BOT_CAPABILITY"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(tokens.len(), 2, "the second turn starts a new process");
        assert_ne!(tokens[0], tokens[1]);
        assert!(h.manager.capabilities().authenticate(&tokens[0]).is_none());
        assert_eq!(h.manager.capabilities().len(), 1);
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn auto_answers_without_a_card_and_read_only_denies_an_edit() {
        let auto = Harness::new(
            "perm_options",
            PermissionMode::FullAccess,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = auto.send("edit it");
        assert_eq!(
            wait_status(&auto.store, &auto.chat(), &turn_id).await,
            TurnStatus::Done
        );
        assert!(
            !messages(&auto.store, &auto.chat())
                .iter()
                .any(|message| message.kind == MessageKind::Permission),
            "auto opens no card"
        );
        auto.manager.shutdown().await;

        let read_only = Harness::new(
            "perm_options",
            PermissionMode::ReadOnly,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let turn_id = read_only.send("edit it");
        assert_eq!(
            wait_status(&read_only.store, &read_only.chat(), &turn_id).await,
            TurnStatus::Cancelled
        );
        let responses: Vec<Value> = log_events(&read_only.log)
            .into_iter()
            .filter_map(|entry| entry.get("response").cloned())
            .collect();
        assert!(responses.iter().any(|response| {
            response
                .pointer("/result/outcome/optionId")
                .and_then(Value::as_str)
                == Some("deny")
        }));
        read_only.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_reload_says_so_and_rehydrates_the_context() {
        let h = Harness::new(
            "load FAKE_ACP_LOAD_FAIL=1",
            PermissionMode::Ask,
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        wait_log(&h.log, "session_close").await;
        let second = h.send("two");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        let events = log_events(&h.log);
        assert!(events
            .iter()
            .any(|entry| entry["event"].as_str() == Some("session_load")));
        let prompts: Vec<String> = events
            .iter()
            .filter(|entry| entry["event"].as_str() == Some("prompt"))
            .map(|entry| entry["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert!(prompts[1].contains("<bot-context>"), "{}", prompts[1]);
        assert!(prompts[1].contains("one"), "{}", prompts[1]);
        let (messages, _) = h.store.messages(&h.chat(), None, 50).unwrap();
        assert!(messages.iter().any(|message| {
            message.kind == MessageKind::Error
                && message.body["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("could not reopen its earlier session"))
        }));
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_load_capable_agent_resumes_instead_of_rehydrating() {
        let h = Harness::new(
            "load",
            PermissionMode::Ask,
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        wait_log(&h.log, "session_close").await;
        let second = h.send("two");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        let events = log_events(&h.log);
        assert_eq!(
            events
                .iter()
                .filter(|entry| entry["event"].as_str() == Some("session_load"))
                .count(),
            1
        );
        let prompts: Vec<String> = events
            .iter()
            .filter(|entry| entry["event"].as_str() == Some("prompt"))
            .map(|entry| entry["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert!(prompts[0].contains("<bot-context>"));
        assert!(!prompts[1].contains("<bot-context>"));
        assert!(prompts[1].contains("No available project skills."));
        assert!(prompts[1].ends_with("\n\ntwo"), "{}", prompts[1]);
        h.manager.shutdown().await;
    }

    #[tokio::test]
    async fn a_live_session_gets_its_context_again_only_after_it_compacts() {
        let h = Harness::new(
            "ok FAKE_ACP_USED=900,1000,400,500",
            PermissionMode::Ask,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        for text in ["one", "two", "three", "four"] {
            assert_eq!(h.turn(text).await, TurnStatus::Done);
        }
        let prompts = prompts(&h.log);
        assert_eq!(prompts.len(), 4, "{prompts:?}");
        let index = "No available project skills.";
        assert!(prompts[0].contains(index));
        // The same session already holds the index.
        assert_eq!(prompts[1], "two");
        assert_eq!(prompts[2], "three");
        // Its context shrank during the third turn, so the fourth resends the
        // index, the soul, the memory and the recent talk.
        assert!(prompts[3].contains(index), "{}", prompts[3]);
        assert!(prompts[3].contains("<bot-context>"), "{}", prompts[3]);
        assert!(prompts[3].contains("three"), "{}", prompts[3]);
        assert!(prompts[3].contains("feat: demo"), "{}", prompts[3]);
        assert!(prompts[3].ends_with("\n\nfour"), "{}", prompts[3]);
        h.manager.shutdown().await;
    }

    /// The four prompts of a bot on `agent` that says, during its third turn,
    /// that it compacted; `case` sets the fake agent's report and usage.
    async fn compaction_prompts(agent: &str, case: &str) -> (Vec<String>, Vec<String>) {
        let mut h = Harness::new(
            case,
            PermissionMode::FullAccess,
            Duration::from_secs(60),
            Duration::from_secs(60),
        );
        h.apply(BotChanges {
            agent_id: Some(agent.into()),
            ..Default::default()
        });
        for text in ["one", "two", "three", "four"] {
            assert_eq!(h.turn(text).await, TurnStatus::Done);
        }
        let replies = messages(&h.store, &h.chat())
            .into_iter()
            .filter(|m| m.role == MessageRole::Assistant && m.kind == MessageKind::Text)
            .map(|m| m.body["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        let prompts = prompts(&h.log);
        h.manager.shutdown().await;
        (prompts, replies)
    }

    fn resends_everything(prompt: &str) -> bool {
        prompt.contains("No available project skills.")
            && prompt.contains("<bot-context>")
            && prompt.contains("three")
            && prompt.ends_with("\n\nfour")
    }

    #[tokio::test]
    async fn claude_saying_it_compacted_sends_the_full_context_again() {
        let (prompts, replies) = compaction_prompts("claude", "ok FAKE_ACP_COMPACT=3").await;
        assert_eq!(prompts.len(), 4, "{prompts:?}");
        assert_eq!(prompts[2], "three");
        assert!(resends_everything(&prompts[3]), "{}", prompts[3]);
        // The adapter's notes about compacting are not part of the reply.
        assert!(
            replies.iter().all(|reply| !reply.contains("Compacting")),
            "{replies:?}"
        );
    }

    #[tokio::test]
    async fn claude_whose_context_only_shrinks_has_not_compacted() {
        // Claude says when it compacts, so a smaller context alone (a
        // subagent's usage, say) does not resend everything.
        let (prompts, _) = compaction_prompts("claude", "ok FAKE_ACP_USED=900,1000,400,500").await;
        assert_eq!(prompts.len(), 4, "{prompts:?}");
        assert_eq!(prompts[3], "four");
    }

    #[tokio::test]
    async fn codex_saying_it_compacted_sends_the_full_context_again() {
        let (prompts, replies) = compaction_prompts(
            "codex",
            "ok FAKE_ACP_COMPACT=3 FAKE_ACP_COMPACT_STYLE=codex",
        )
        .await;
        assert_eq!(prompts.len(), 4, "{prompts:?}");
        assert!(resends_everything(&prompts[3]), "{}", prompts[3]);
        assert!(
            replies
                .iter()
                .all(|reply| !reply.contains("Context compacted")),
            "{replies:?}"
        );
    }

    #[tokio::test]
    async fn a_plain_agent_rehydrates_the_context_from_history() {
        let h = Harness::new(
            "ok",
            PermissionMode::Ask,
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        let first = h.send("one");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &first).await,
            TurnStatus::Done
        );
        wait_log(&h.log, "session_close").await;
        let second = h.send("two");
        assert_eq!(
            wait_status(&h.store, &h.chat(), &second).await,
            TurnStatus::Done
        );
        let prompts: Vec<String> = log_events(&h.log)
            .into_iter()
            .filter(|entry| entry["event"].as_str() == Some("prompt"))
            .map(|entry| entry["text"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert!(prompts[1].contains("<bot-context>"));
        assert!(prompts[1].contains("one"));
        assert!(prompts[1].contains("feat: demo"));
        h.manager.shutdown().await;
    }

    struct TwoBots {
        _temp: TempDir,
        home: PathBuf,
        store: Arc<BotStore>,
        manager: ChatManager,
        pm: BotRecord,
        coder: BotRecord,
        pm_log: PathBuf,
        coder_log: PathBuf,
        pm_gate: PathBuf,
        coder_gate: PathBuf,
    }

    impl TwoBots {
        fn new(pm_case: &str, coder_case: &str) -> Self {
            let temp = TempDir::new("bot-requests");
            let home = temp.path().to_path_buf();
            let store = Arc::new(BotStore::open(&home).unwrap());
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../app-core/tests/fixtures/fake_acp_agent.py");
            let (pm, pm_log, pm_gate) = create_bot(&store, &home, "PM", "pm", pm_case, &fixture);
            let (coder, coder_log, coder_gate) =
                create_bot(&store, &home, "Coder 1", "coder-1", coder_case, &fixture);
            let (events, _rx) = broadcast::channel::<Event>(256);
            let manager = ChatManager::new(
                Arc::clone(&store),
                home.clone(),
                events,
                Arc::new(CapabilityRegistry::new()),
            )
            .with_timings(Duration::from_secs(60), Duration::from_secs(1));
            Self {
                _temp: temp,
                home,
                store,
                manager,
                pm,
                coder,
                pm_log,
                coder_log,
                pm_gate,
                coder_gate,
            }
        }

        fn pm_chat(&self) -> String {
            self.pm.chat_id.clone()
        }

        fn coder_chat(&self) -> String {
            self.coder.chat_id.clone()
        }

        fn pm_turn(&self, text: &str) -> String {
            self.manager.send(&self.pm, &self.pm_chat(), text).unwrap()
        }

        fn coder_turn(&self, text: &str) -> String {
            self.manager
                .send(&self.coder, &self.coder_chat(), text)
                .unwrap()
        }

        fn request(
            &self,
            turn_id: &str,
            purpose: BotRequestPurpose,
            text: &str,
        ) -> Result<BotRequestReceipt, BotError> {
            self.manager.send_request(
                &self.pm,
                &self.pm_chat(),
                turn_id,
                &self.coder,
                purpose,
                text,
            )
        }

        fn open(&self, gate: &Path) {
            std::fs::write(gate, b"").unwrap();
        }
    }

    fn create_bot(
        store: &BotStore,
        home: &Path,
        name: &str,
        slug: &str,
        case: &str,
        fixture: &Path,
    ) -> (BotRecord, PathBuf, PathBuf) {
        let root = home.join("bots").join(slug);
        BotsHome::create(&root, name, "Watch the repo").unwrap();
        let log = home.join(format!("{slug}.log"));
        let pid = home.join(format!("{slug}.pid"));
        let gate = home.join(format!("{slug}.gate"));
        let command = format!(
            "FAKE_ACP_CASE={case} FAKE_ACP_LOG={} FAKE_ACP_PIDFILE={} FAKE_ACP_GATE={} python3 {}",
            log.display(),
            pid.display(),
            gate.display(),
            fixture.display()
        );
        let bot = store
            .create_bot(NewBot {
                name: name.into(),
                slug: slug.into(),
                agent_id: "codex".into(),
                agent_label: "Fake".into(),
                agent_command: command,
                extra_args: Vec::new(),
                permission_mode: PermissionMode::Ask,
                model: None,
                effort: None,
                home_path: root.display().to_string(),
                created_at: 0,
            })
            .unwrap();
        (bot, log, gate)
    }

    async fn wait_request(store: &BotStore, id: &str) -> BotRequestRecord {
        let result = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(row) = store.request(id).unwrap() {
                    if matches!(
                        row.status,
                        BotRequestStatus::Answered
                            | BotRequestStatus::Failed
                            | BotRequestStatus::Delivered
                    ) {
                        return row;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        match result {
            Ok(row) => row,
            Err(_) => {
                let row = store.request(id).unwrap();
                panic!("the request {id} should finish; the row is {row:?}")
            }
        }
    }

    async fn wait_marked(store: &BotStore, chat_id: &str, kind: &str) -> BotMessage {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(message) = messages(store, chat_id)
                    .into_iter()
                    .find(|message| message.body["bot_request"]["kind"] == kind)
                {
                    return message;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the {kind} message should arrive"))
    }

    async fn wait_prompt(path: &Path, needle: &str) {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if prompts(path).iter().any(|text| text.contains(needle)) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the agent should log a prompt containing {needle}"))
    }

    fn prompts(path: &Path) -> Vec<String> {
        log_events(path)
            .into_iter()
            .filter(|entry| entry["event"].as_str() == Some("prompt"))
            .map(|entry| entry["text"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    fn marked(store: &BotStore, chat_id: &str, kind: &str) -> Vec<BotMessage> {
        messages(store, chat_id)
            .into_iter()
            .filter(|message| {
                message.role == MessageRole::User
                    && message.kind == MessageKind::Text
                    && message.body["bot_request"]["kind"] == kind
            })
            .collect()
    }

    #[tokio::test]
    async fn a_handoff_runs_the_target_and_answers_the_sender() {
        let h = TwoBots::new("gate", "ok");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Handoff, "Fix it")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Running);
        assert_eq!(receipt.to, "Coder 1");
        assert_eq!(receipt.purpose, BotRequestPurpose::Handoff);

        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Answered);
        assert_eq!(row.answer.as_deref(), Some("feat: demo"));

        let coder = messages(&h.store, &h.coder_chat());
        let users: Vec<_> = coder
            .iter()
            .filter(|message| {
                message.role == MessageRole::User && message.kind == MessageKind::Text
            })
            .collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].body["text"], "Fix it");
        assert_eq!(users[0].body["bot_request"]["kind"], "request");
        assert_eq!(users[0].body["bot_request"]["from"], "PM");
        assert!(coder.iter().any(|message| {
            message.kind == MessageKind::Context
                && message.body["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("<bot-request>"))
        }));
        assert!(prompts(&h.coder_log)
            .iter()
            .any(|text| text.contains("From: PM") && text.contains("Fix it")));

        let pm = messages(&h.store, &h.pm_chat());
        assert!(pm.iter().any(|message| {
            message.role == MessageRole::System
                && message.kind == MessageKind::Text
                && message.body["text"] == "PM asked Coder 1 (handoff)"
        }));
        let answer = wait_marked(&h.store, &h.pm_chat(), "answer").await;
        assert_eq!(answer.body["text"], "feat: demo");
        assert_eq!(marked(&h.store, &h.pm_chat(), "answer").len(), 1);

        h.open(&h.pm_gate);
        wait_prompt(&h.pm_log, "<bot-request-answer>").await;
        assert_eq!(marked(&h.store, &h.pm_chat(), "answer").len(), 1);

        h.store
            .update_bot(
                &h.pm.id,
                BotChanges {
                    name: Some("PM Two".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let answers = marked(&h.store, &h.pm_chat(), "answer");
        assert_eq!(answers[0].body["bot_request"]["from"], "PM");
    }

    #[tokio::test]
    async fn an_empty_answer_gets_the_placeholder() {
        let h = TwoBots::new("gate", "empty");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Anything?")
            .unwrap();
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Answered);
        assert_eq!(
            row.answer.as_deref(),
            Some("The bot finished without an answer.")
        );
    }

    #[tokio::test]
    async fn a_status_is_delivered_without_a_turn() {
        let h = TwoBots::new("gate", "ok");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Status, "Heads up")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Delivered);
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Delivered);
        let status = wait_marked(&h.store, &h.coder_chat(), "status").await;
        assert_eq!(status.body["text"], "Heads up");
        assert!(prompts(&h.coder_log).is_empty());

        let busy = TwoBots::new("gate", "gate");
        let turn = busy.pm_turn("do it");
        busy.coder_turn("busy");
        let receipt = busy
            .request(&turn, BotRequestPurpose::Status, "Heads up")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Delivered);
        let row = wait_request(&busy.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Delivered);
    }

    #[tokio::test]
    async fn requests_queue_in_order_and_the_seventeenth_is_refused() {
        let h = TwoBots::new("gate", "gate");
        let turn = h.pm_turn("do it");
        h.coder_turn("busy");
        let mut receipts = Vec::new();
        for index in 0..16 {
            receipts.push(
                h.request(
                    &turn,
                    BotRequestPurpose::Question,
                    &format!("question {index}"),
                )
                .unwrap(),
            );
        }
        for receipt in &receipts {
            assert_eq!(receipt.status, BotRequestStatus::Queued);
        }
        let refused = h
            .request(&turn, BotRequestPurpose::Question, "one too many")
            .unwrap_err();
        assert_eq!(refused.message, "Coder 1 already has 16 requests waiting");
        h.manager
            .send(&h.coder, &h.coder_chat(), "owner message")
            .unwrap();
        assert!(h
            .manager
            .send(&h.coder, &h.coder_chat(), "another owner message")
            .is_err());

        h.open(&h.coder_gate);
        let mut answered = Vec::new();
        for receipt in &receipts {
            answered.push(wait_request(&h.store, &receipt.request_id).await);
        }
        for row in &answered {
            assert_eq!(row.status, BotRequestStatus::Answered);
        }
        let times: Vec<i64> = answered
            .iter()
            .map(|row| row.answered_at.unwrap())
            .collect();
        assert!(
            times.windows(2).all(|pair| pair[0] <= pair[1]),
            "answered in send order: {times:?}"
        );
        let asked: Vec<String> = prompts(&h.coder_log)
            .into_iter()
            .filter(|text| text.contains("Request:\nquestion "))
            .collect();
        assert_eq!(asked.len(), 16);
        for (index, text) in asked.iter().enumerate() {
            assert!(
                text.contains(&format!("Request:\nquestion {index}\n</bot-request>")),
                "prompt {index}: {text}"
            );
        }
    }

    #[tokio::test]
    async fn the_depth_limit_refuses_a_send() {
        let h = TwoBots::new("gate", "gate");
        let runtime = h.manager.runtime();
        let turn_id = uuid::Uuid::new_v4().to_string();
        let origin = TurnOrigin::Request(RequestTurn {
            request_id: "req-deep".into(),
            root_request_id: Some("root-1".into()),
            from_bot_name: "PM".into(),
            to_bot_name: "PM".into(),
            purpose: BotRequestPurpose::Question,
            depth: 3,
            text: "deep".into(),
        });
        {
            let mut chats = h.manager.chats.lock().unwrap();
            runtime.start_turn(
                h.pm.clone(),
                h.pm_chat(),
                "deep".into(),
                turn_id.clone(),
                origin,
                &mut chats,
            );
        }
        assert_eq!(
            h.manager.running_chain(&h.pm_chat(), &turn_id).unwrap(),
            (3, Some("root-1".to_owned()))
        );
        let refused = h
            .request(&turn_id, BotRequestPurpose::Question, "more")
            .unwrap_err();
        assert_eq!(
            refused.message,
            "the request chain reached its depth limit of 3"
        );

        let answer_id = uuid::Uuid::new_v4().to_string();
        let origin = TurnOrigin::Answer(AnswerTurn {
            chain_root: "root-2".into(),
            from_bot_name: "PM".into(),
            to_bot_name: "Coder 1".into(),
            purpose: BotRequestPurpose::Question,
            depth: 1,
            request_text: "the request".into(),
            outcome: Ok("the answer".into()),
        });
        {
            let mut chats = h.manager.chats.lock().unwrap();
            runtime.start_turn(
                h.coder.clone(),
                h.coder_chat(),
                "the answer".into(),
                answer_id.clone(),
                origin,
                &mut chats,
            );
        }
        assert_eq!(
            h.manager
                .running_chain(&h.coder_chat(), &answer_id)
                .unwrap(),
            (1, Some("root-2".to_owned()))
        );
    }

    #[tokio::test]
    async fn a_turn_that_is_not_running_cannot_send() {
        let h = TwoBots::new("ok", "ok");
        let turn = h.pm_turn("do it");
        assert_eq!(
            wait_status(&h.store, &h.pm_chat(), &turn).await,
            TurnStatus::Done
        );
        let error = h
            .request(&turn, BotRequestPurpose::Question, "more")
            .unwrap_err();
        assert_eq!(error.message, "the sending bot's turn is not running");
        let error = h
            .request("no-such-turn", BotRequestPurpose::Question, "more")
            .unwrap_err();
        assert_eq!(error.message, "the sending bot's turn is not running");
    }

    #[tokio::test]
    async fn a_target_paused_before_its_turn_fails_the_request() {
        let h = TwoBots::new("gate", "gate");
        let turn = h.pm_turn("do it");
        h.coder_turn("busy");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Can you?")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Queued);
        h.store
            .update_bot(
                &h.coder.id,
                BotChanges {
                    paused: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        h.open(&h.coder_gate);
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Failed);
        assert_eq!(row.error.as_deref(), Some("Coder 1 is paused"));
        let error = wait_marked(&h.store, &h.pm_chat(), "error").await;
        assert_eq!(error.body["text"], "Coder 1 is paused");
        assert_eq!(marked(&h.store, &h.pm_chat(), "error").len(), 1);
    }

    #[tokio::test]
    async fn deleting_the_target_answers_its_senders() {
        let h = TwoBots::new("gate", "cancel_once");
        let turn = h.pm_turn("do it");
        let running = h
            .request(&turn, BotRequestPurpose::Question, "first")
            .unwrap();
        assert_eq!(running.status, BotRequestStatus::Running);
        let queued = h
            .request(&turn, BotRequestPurpose::Question, "second")
            .unwrap();
        assert_eq!(queued.status, BotRequestStatus::Queued);
        h.manager
            .fail_requests_to(&h.coder.id, "the bot was deleted")
            .unwrap();
        h.manager
            .stop_bot(&h.coder.id, Duration::from_secs(2))
            .await;
        for id in [&running.request_id, &queued.request_id] {
            let row = h.store.request(id).unwrap().unwrap();
            assert_eq!(row.status, BotRequestStatus::Failed);
            assert_eq!(row.error.as_deref(), Some("the bot was deleted"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(marked(&h.store, &h.pm_chat(), "error").len(), 2);
    }

    #[tokio::test]
    async fn a_deleted_sender_skips_its_queued_request() {
        let h = TwoBots::new("gate", "gate");
        let turn = h.pm_turn("do it");
        let coder_turn = h.coder_turn("busy");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Can you?")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Queued);
        h.store.delete_bot(&h.pm.id).unwrap();
        h.open(&h.coder_gate);
        assert_eq!(
            wait_status(&h.store, &h.coder_chat(), &coder_turn).await,
            TurnStatus::Done
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(prompts(&h.coder_log)
            .iter()
            .all(|text| !text.contains("<bot-request>")));
    }

    #[tokio::test]
    async fn a_paused_sender_gets_the_answer_without_a_turn() {
        let h = TwoBots::new("gate", "ok");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Can you?")
            .unwrap();
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Answered);
        wait_marked(&h.store, &h.pm_chat(), "answer").await;
        h.store
            .update_bot(
                &h.pm.id,
                BotChanges {
                    paused: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        h.open(&h.pm_gate);
        assert_eq!(
            wait_status(&h.store, &h.pm_chat(), &turn).await,
            TurnStatus::Done
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(prompts(&h.pm_log)
            .iter()
            .all(|text| !text.contains("<bot-request-answer>")));
        assert_eq!(marked(&h.store, &h.pm_chat(), "answer").len(), 1);
    }

    #[tokio::test]
    async fn a_cancelled_target_turn_fails_the_request() {
        let h = TwoBots::new("gate", "cancel_once");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Can you?")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Running);
        wait_prompt(&h.coder_log, "Can you?").await;
        h.open(&h.pm_gate);
        assert_eq!(
            wait_status(&h.store, &h.pm_chat(), &turn).await,
            TurnStatus::Done
        );
        h.manager.cancel(&h.coder, &h.coder_chat()).unwrap();
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Failed);
        assert_eq!(row.error.as_deref(), Some("the turn was cancelled"));
        wait_prompt(&h.pm_log, "Error:").await;
    }

    #[tokio::test]
    async fn a_permission_card_inside_a_request_turn() {
        let h = TwoBots::new("gate", "perm_options");
        let turn = h.pm_turn("do it");
        let receipt = h
            .request(&turn, BotRequestPurpose::Question, "Edit it")
            .unwrap();
        assert_eq!(receipt.status, BotRequestStatus::Running);
        wait_pending(&h.manager, &h.coder_chat()).await;
        assert_eq!(
            h.store
                .request(&receipt.request_id)
                .unwrap()
                .unwrap()
                .status,
            BotRequestStatus::Running
        );
        let request = pending_request(&h.store, &h.coder_chat());
        h.manager
            .answer(&h.coder, &h.coder_chat(), &request, Some("allow"))
            .unwrap();
        let row = wait_request(&h.store, &receipt.request_id).await;
        assert_eq!(row.status, BotRequestStatus::Answered);
        assert_eq!(row.answer.as_deref(), Some("feat: demo"));
    }

    #[tokio::test]
    async fn restart_fails_running_and_resumes_queued() {
        let h = TwoBots::new("ok", "ok");
        let running = h
            .store
            .create_request(NewBotRequest {
                from_bot_id: h.pm.id.clone(),
                from_chat_id: h.pm_chat(),
                from_turn_id: "turn-1".into(),
                to_bot_id: h.coder.id.clone(),
                to_chat_id: h.coder_chat(),
                purpose: BotRequestPurpose::Question,
                text: "first".into(),
                depth: 1,
                root_request_id: None,
                status: BotRequestStatus::Running,
            })
            .unwrap();
        let queued = h
            .store
            .create_request(NewBotRequest {
                from_bot_id: h.pm.id.clone(),
                from_chat_id: h.pm_chat(),
                from_turn_id: "turn-1".into(),
                to_bot_id: h.coder.id.clone(),
                to_chat_id: h.coder_chat(),
                purpose: BotRequestPurpose::Question,
                text: "second".into(),
                depth: 1,
                root_request_id: None,
                status: BotRequestStatus::Queued,
            })
            .unwrap();
        let (events, _rx) = broadcast::channel::<Event>(256);
        let manager = ChatManager::new(
            Arc::clone(&h.store),
            h.home.clone(),
            events,
            Arc::new(CapabilityRegistry::new()),
        )
        .with_timings(Duration::from_secs(60), Duration::from_secs(1));
        manager.mark_interrupted().unwrap();
        let failed = h.store.request(&running.id).unwrap().unwrap();
        assert_eq!(failed.status, BotRequestStatus::Failed);
        assert_eq!(
            failed.error.as_deref(),
            Some("the daemon restarted before the bot answered")
        );
        assert_eq!(marked(&h.store, &h.pm_chat(), "error").len(), 1);
        assert_eq!(
            h.store.request(&queued.id).unwrap().unwrap().status,
            BotRequestStatus::Queued
        );
        manager.resume_requests().unwrap();
        let row = wait_request(&h.store, &queued.id).await;
        assert_eq!(row.status, BotRequestStatus::Answered);
        assert!(prompts(&h.coder_log)
            .iter()
            .any(|text| text.contains("<bot-request>")));
    }
}
