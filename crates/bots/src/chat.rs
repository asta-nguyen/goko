//! The bot chat runtime: one ACP session per chat, one turn at a time, a
//! persisted journal, permission cards, and the run-scoped capability.

use crate::capability::CapabilityRegistry;
use crate::error::BotError;
use crate::home::{truncate, BotsHome};
use crate::preamble;
use crate::store::{BotRecord, BotStore};
use app_core::acp::{
    AcpError, Connection, PermissionRequest, PermissionResponder, SessionHandle, TurnItem,
};
use app_core::error::Code;
use protocol::bot::{
    BotChat, BotChatHistory, BotChatInfo, BotListEntry, BotMessage, BotPermission,
    BotPermissionOption, BotTurn, MessageKind, MessageRole, PermissionMode, TurnStatus,
};
use protocol::message::{ErrorCode, Event};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, mpsc, oneshot};

/// A message body is capped here; a larger one is stored with `truncated`.
pub const MESSAGE_CAP: usize = 1 << 20;
/// A user's turn text is capped here.
pub const TEXT_CAP: usize = 64 * 1024;
/// An idle chat closes its ACP session after this long without a turn.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(30 * 60);
/// A capability stays valid this long after its turn ends.
pub const DEFAULT_CAPABILITY_GRACE: Duration = Duration::from_secs(60);
/// A chat page is this many messages unless the caller asks for fewer.
pub const HISTORY_LIMIT: u32 = 100;
/// How many earlier text messages a new session rehydrates from.
const CONTEXT_MESSAGES: u32 = 10;

/// A live ACP process and its session for one chat.
struct LiveSession {
    connection: Connection,
    session: SessionHandle,
}

struct RunningTurn {
    turn: BotTurn,
    cancel: mpsc::UnboundedSender<()>,
}

struct PendingPermission {
    answer: oneshot::Sender<Option<String>>,
}

struct QueuedTurn {
    text: String,
    turn_id: String,
}

struct ChatSlot {
    bot_id: String,
    turn: Option<RunningTurn>,
    queued: Option<QueuedTurn>,
    pending: HashMap<String, PendingPermission>,
    live: Option<LiveSession>,
    idle: Option<tokio::task::JoinHandle<()>>,
}

impl ChatSlot {
    fn new(bot_id: String) -> Self {
        Self {
            bot_id,
            turn: None,
            queued: None,
            pending: HashMap::new(),
            live: None,
            idle: None,
        }
    }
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
        Ok(())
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
        let (messages, _) = self.store.messages(&chat.id, None, HISTORY_LIMIT)?;
        Ok(BotChat {
            chat,
            messages,
            turn: self.turn(&bot.chat_id),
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
        self.chat_of(bot, chat_id)?;
        let mut chats = self.chats.lock().unwrap();
        let slot = chats
            .entry(chat_id.to_owned())
            .or_insert_with(|| ChatSlot::new(bot.id.clone()));
        if slot.bot_id != bot.id {
            return Err(BotError::invalid("the chat belongs to another bot"));
        }
        if slot.turn.is_some() {
            if slot.queued.is_some() {
                return Err(BotError::invalid(
                    "the chat is busy; only one message may wait",
                ));
            }
            let turn_id = uuid::Uuid::new_v4().to_string();
            slot.queued = Some(QueuedTurn {
                text: text.to_owned(),
                turn_id: turn_id.clone(),
            });
            return Ok(turn_id);
        }
        if let Some(idle) = slot.idle.take() {
            idle.abort();
        }
        let turn_id = uuid::Uuid::new_v4().to_string();
        start_turn(
            &self.store,
            &self.chats,
            &self.events,
            &self.capabilities,
            &self.home,
            self.idle_timeout,
            self.capability_grace,
            bot.clone(),
            chat_id.to_owned(),
            text.to_owned(),
            turn_id.clone(),
            &mut chats,
        );
        Ok(turn_id)
    }

    pub fn cancel(&self, bot: &BotRecord, chat_id: &str) -> Result<(), BotError> {
        self.chat_of(bot, chat_id)?;
        self.cancel_chat(chat_id)
    }

    fn cancel_chat(&self, chat_id: &str) -> Result<(), BotError> {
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
        self.chat_of(bot, chat_id)?;
        let pending = self
            .chats
            .lock()
            .unwrap()
            .get_mut(chat_id)
            .and_then(|slot| slot.pending.remove(request_id));
        match pending {
            Some(pending) => {
                let _ = pending.answer.send(option_id.map(str::to_owned));
                Ok(())
            }
            None => Err(BotError::not_found(
                "the permission request is no longer pending",
            )),
        }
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
            let _ = self.cancel_chat(chat_id);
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
            let live = {
                let mut chats = self.chats.lock().unwrap();
                chats.get_mut(chat_id).and_then(|slot| {
                    if let Some(idle) = slot.idle.take() {
                        idle.abort();
                    }
                    slot.live.take()
                })
            };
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

    /// Cancel every turn, close every session, and wait up to two seconds.
    pub async fn shutdown(&self) {
        let chat_ids: Vec<String> = self.chats.lock().unwrap().keys().cloned().collect();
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
        let live: Vec<LiveSession> = {
            let mut chats = self.chats.lock().unwrap();
            chats
                .values_mut()
                .filter_map(|slot| {
                    if let Some(idle) = slot.idle.take() {
                        idle.abort();
                    }
                    slot.live.take()
                })
                .collect()
        };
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

/// Take the chat's live session for a turn and stop its idle timer.
fn take_live(chats: &Mutex<HashMap<String, ChatSlot>>, chat_id: &str) -> Option<LiveSession> {
    let mut chats = chats.lock().unwrap();
    let slot = chats.get_mut(chat_id)?;
    if let Some(idle) = slot.idle.take() {
        idle.abort();
    }
    slot.live.take()
}

/// Begin a turn on a free chat slot. The caller holds the `chats` lock.
#[allow(clippy::too_many_arguments)]
fn start_turn(
    store: &Arc<BotStore>,
    chats: &Arc<Mutex<HashMap<String, ChatSlot>>>,
    events: &broadcast::Sender<Event>,
    capabilities: &Arc<CapabilityRegistry>,
    home: &Path,
    idle_timeout: Duration,
    capability_grace: Duration,
    bot: BotRecord,
    chat_id: String,
    text: String,
    turn_id: String,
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
    });
    let _ = events.send(Event::BotChatTurn {
        chat_id: chat_id.clone(),
        turn,
    });
    let job = TurnJob {
        store: Arc::clone(store),
        chats: Arc::clone(chats),
        events: events.clone(),
        capabilities: Arc::clone(capabilities),
        home: home.to_path_buf(),
        bot,
        chat_id,
        turn_id,
        text,
        cancel: Some(cancel_rx),
        idle_timeout,
        capability_grace,
    };
    tokio::spawn(async move { run_turn(job).await });
}

struct TurnJob {
    store: Arc<BotStore>,
    chats: Arc<Mutex<HashMap<String, ChatSlot>>>,
    events: broadcast::Sender<Event>,
    capabilities: Arc<CapabilityRegistry>,
    home: PathBuf,
    bot: BotRecord,
    chat_id: String,
    turn_id: String,
    text: String,
    cancel: Option<mpsc::UnboundedReceiver<()>>,
    idle_timeout: Duration,
    capability_grace: Duration,
}

impl TurnJob {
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
        let message = self
            .store
            .append_message(&self.chat_id, role, kind, &cap_body(body))?;
        self.emit(Event::BotChatMessage {
            chat_id: self.chat_id.clone(),
            message: message.clone(),
        });
        Ok(message)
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
        Self::Error(acp_error(error))
    }
}

async fn run_turn(mut job: TurnJob) {
    let cancel = job.cancel.take().expect("the turn has a cancel channel");
    let mut live = take_live(&job.chats, &job.chat_id);
    let mut capability: Option<String> = None;
    let mut assistant: Option<(String, String)> = None;
    let (status, message) =
        match execute_turn(&job, cancel, &mut live, &mut capability, &mut assistant).await {
            Ok(()) => (TurnStatus::Done, None),
            Err(TurnFailure::Cancelled) => (TurnStatus::Cancelled, None),
            Err(TurnFailure::Error(error)) => (TurnStatus::Error, Some(error.message)),
        };
    finish_turn(job, live, status, message, assistant, capability).await;
}

async fn execute_turn(
    job: &TurnJob,
    cancel: mpsc::UnboundedReceiver<()>,
    live: &mut Option<LiveSession>,
    capability: &mut Option<String>,
    assistant: &mut Option<(String, String)>,
) -> Result<(), TurnFailure> {
    // The earlier conversation, read before this turn's user message lands.
    let recent = recent_texts(&job.store, &job.chat_id, CONTEXT_MESSAGES);
    job.persist(
        MessageRole::User,
        MessageKind::Text,
        json!({ "text": job.text }),
    )?;
    job.store.append_message(
        &job.chat_id,
        MessageRole::System,
        MessageKind::Turn,
        &json!({ "turn_id": job.turn_id, "status": TurnStatus::Running.as_str() }),
    )?;

    let token = job
        .capabilities
        .issue(&job.bot.id, &job.chat_id, &job.turn_id);
    *capability = Some(token.clone());

    let home = BotsHome::at(PathBuf::from(&job.bot.home_path))?;
    if !home.root().is_dir() {
        return Err(BotError::internal(format!(
            "the bot home {} is missing",
            home.root().display()
        ))
        .into());
    }
    let preamble_text = preamble::compose(
        &job.bot.name,
        &home.read_purpose()?,
        job.bot.permission_mode,
    );
    home.write_agent_files(&preamble_text)?;

    let mut spec = app_core::acp::parse_command(&job.bot.agent_command).map_err(|error| {
        BotError::new(
            ErrorCode::Internal,
            format!("the bot's agent command is invalid: {}", error.message),
        )
        .with_hint(error.hint.unwrap_or_default())
    })?;
    spec.args.extend(job.bot.extra_args.clone());
    spec.env.extend([
        ("GOKO_HOME".to_owned(), job.home.display().to_string()),
        ("GOKO_CLI".to_owned(), cli_path().display().to_string()),
        ("GOKO_BOT_ID".to_owned(), job.bot.id.clone()),
        ("GOKO_BOT_CHAT_ID".to_owned(), job.chat_id.clone()),
        ("GOKO_BOT_TURN_ID".to_owned(), job.turn_id.clone()),
        ("GOKO_BOT_CAPABILITY".to_owned(), token),
    ]);

    let mut fresh = live.is_none();
    if let Some(current) = live.as_ref() {
        if !current.connection.is_alive() {
            *live = None;
            fresh = true;
        }
    }
    if live.is_none() {
        let connection = Connection::connect_in(&spec, home.root()).await?;
        let stored = job.store.chat_session(&job.chat_id).unwrap_or(None);
        let (session, loaded) = match stored {
            Some(session_id) if connection.supports_load_session() => {
                match connection.load_session(&session_id, home.root()).await {
                    Ok(session) => (session, true),
                    Err(_) => (connection.open_session(home.root()).await?, false),
                }
            }
            _ => (connection.open_session(home.root()).await?, false),
        };
        job.store
            .set_chat_session(&job.chat_id, Some(session.session_id()))?;
        *live = Some(LiveSession {
            connection,
            session,
        });
        fresh = !loaded;
    }
    let session = &mut live.as_mut().expect("a live session exists").session;

    let prompt = if fresh {
        let soul = home.read_soul()?;
        let memory = home.read_memory()?;
        let context = preamble::compose_context(&soul, &memory, &recent);
        job.store.append_message(
            &job.chat_id,
            MessageRole::System,
            MessageKind::Context,
            &json!({ "text": context }),
        )?;
        format!("{context}\n\n{}", job.text)
    } else {
        job.text.clone()
    };

    let responder = session.responder();
    let assistant_id = uuid::Uuid::new_v4().to_string();
    let mut text = String::new();
    let mut cancel = cancel;
    let mut cancel_open = true;
    let mut turn = session.prompt(&prompt)?;
    let stop_reason = loop {
        tokio::select! {
            item = turn.next() => match item {
                TurnItem::Update(update) => {
                    handle_update(job, &update, &assistant_id, &mut text)?;
                }
                TurnItem::Permission(request) => {
                    handle_permission(job, &request, &responder)?;
                }
                TurnItem::Finished(result) => break result?.stop_reason,
            },
            signal = cancel.recv(), if cancel_open => {
                if signal.is_none() {
                    cancel_open = false;
                } else {
                    turn.cancel();
                }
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

fn handle_update(
    job: &TurnJob,
    update: &Value,
    assistant_id: &str,
    assistant: &mut String,
) -> Result<(), TurnFailure> {
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    match kind {
        "agent_message_chunk" => {
            if let Some(text) = chunk_text(update) {
                assistant.push_str(&text);
                job.emit(Event::BotChatDelta {
                    chat_id: job.chat_id.clone(),
                    message_id: assistant_id.to_owned(),
                    text,
                });
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = chunk_text(update) {
                job.persist(
                    MessageRole::Assistant,
                    MessageKind::Thought,
                    json!({ "text": text }),
                )?;
            }
        }
        "tool_call" => {
            job.persist(
                MessageRole::Assistant,
                MessageKind::ToolCall,
                update.clone(),
            )?;
        }
        "tool_call_update" => {
            job.persist(
                MessageRole::Assistant,
                MessageKind::ToolResult,
                update.clone(),
            )?;
        }
        _ => {
            job.persist(MessageRole::Assistant, MessageKind::Unknown, update.clone())?;
        }
    }
    Ok(())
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
    match job.bot.permission_mode {
        PermissionMode::Auto => {
            responder.respond(&request.request_id, first_allow(request).as_deref());
        }
        PermissionMode::ReadOnly => {
            let kind = request
                .tool_call
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("");
            let option = if matches!(kind, "edit" | "delete" | "move" | "execute") {
                first_reject(request)
            } else {
                first_allow(request)
            };
            responder.respond(&request.request_id, option.as_deref());
        }
        PermissionMode::Ask => {
            let request_id = request_id_text(&request.request_id);
            let options: Vec<BotPermissionOption> = request
                .options
                .iter()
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
            job.emit(Event::BotPermissionRequest {
                chat_id: job.chat_id.clone(),
                request: BotPermission {
                    request_id: request_id.clone(),
                    chat_id: job.chat_id.clone(),
                    tool_call: request.tool_call.clone(),
                    options,
                },
            });
            let (answer, answer_rx) = oneshot::channel();
            {
                let mut chats = job.chats.lock().unwrap();
                if let Some(slot) = chats.get_mut(&job.chat_id) {
                    slot.pending
                        .insert(request_id.clone(), PendingPermission { answer });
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

fn first_allow(request: &PermissionRequest) -> Option<String> {
    request
        .options
        .iter()
        .find(|option| option.kind.starts_with("allow"))
        .map(|option| option.option_id.clone())
}

fn first_reject(request: &PermissionRequest) -> Option<String> {
    request
        .options
        .iter()
        .find(|option| option.kind.starts_with("reject"))
        .map(|option| option.option_id.clone())
}

fn request_id_text(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn chunk_text(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    if content.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    content
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn recent_texts(store: &BotStore, chat_id: &str, limit: u32) -> Vec<String> {
    let Ok((messages, _)) = store.messages(chat_id, None, limit) else {
        return Vec::new();
    };
    messages
        .into_iter()
        .filter(|message| {
            message.kind == MessageKind::Text
                && matches!(message.role, MessageRole::User | MessageRole::Assistant)
        })
        .filter_map(|message| {
            message
                .body
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

async fn finish_turn(
    job: TurnJob,
    live: Option<LiveSession>,
    status: TurnStatus,
    message: Option<String>,
    assistant: Option<(String, String)>,
    capability: Option<String>,
) {
    if let Some((id, text)) = assistant {
        if !text.is_empty() {
            if let Ok(message) = job.store.append_message_with_id(
                &id,
                &job.chat_id,
                MessageRole::Assistant,
                MessageKind::Text,
                &json!({ "text": text }),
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
    let _ = job.store.append_message(
        &job.chat_id,
        MessageRole::System,
        MessageKind::Turn,
        &json!({ "turn_id": job.turn_id, "status": status.as_str() }),
    );

    let (finished, queued) = {
        let mut chats = job.chats.lock().unwrap();
        let slot = chats.get_mut(&job.chat_id);
        let mut finished = None;
        let mut queued = None;
        if let Some(slot) = slot {
            if let Some(running) = slot.turn.as_ref() {
                if running.turn.turn_id == job.turn_id {
                    let mut turn = running.turn.clone();
                    turn.status = status;
                    turn.ended_at = Some(now_ms());
                    finished = Some(turn);
                    slot.turn = None;
                }
            }
            queued = slot.queued.take();
        }
        (finished, queued)
    };
    if let Some(turn) = finished {
        let _ = job.events.send(Event::BotChatTurn {
            chat_id: job.chat_id.clone(),
            turn,
        });
    }

    if let Some(token) = capability {
        job.capabilities.expire_after(&token, job.capability_grace);
        let capabilities = Arc::clone(&job.capabilities);
        tokio::spawn(async move {
            tokio::time::sleep(job.capability_grace).await;
            capabilities.revoke(&token);
        });
    }

    if let Some(live) = live {
        if live.connection.is_alive() {
            let mut chats = job.chats.lock().unwrap();
            if let Some(slot) = chats.get_mut(&job.chat_id) {
                slot.live = Some(live);
            }
        } else {
            live.connection.shutdown().await;
        }
    }

    schedule_idle(&job);

    if let Some(queued) = queued {
        let mut chats = job.chats.lock().unwrap();
        start_turn(
            &job.store,
            &job.chats,
            &job.events,
            &job.capabilities,
            &job.home,
            job.idle_timeout,
            job.capability_grace,
            job.bot.clone(),
            job.chat_id.clone(),
            queued.text,
            queued.turn_id,
            &mut chats,
        );
    }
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
    let chats = Arc::clone(&job.chats);
    let chat_id = job.chat_id.clone();
    let idle_timeout = job.idle_timeout;
    slot.idle = Some(tokio::spawn(async move {
        tokio::time::sleep(idle_timeout).await;
        let live = {
            let mut chats = chats.lock().unwrap();
            let Some(slot) = chats.get_mut(&chat_id) else {
                return;
            };
            if slot.turn.is_some() || !slot.pending.is_empty() {
                return;
            }
            slot.live.take()
        };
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
            map.insert("truncated".to_owned(), Value::Bool(true));
            map.insert(
                "body".to_owned(),
                Value::String(truncate(&serialized, MESSAGE_CAP - 64).to_owned()),
            );
            Value::Object(map)
        }
        other => json!({
            "truncated": true,
            "body": truncate(&serde_json::to_string(&other).unwrap_or_default(), MESSAGE_CAP - 64),
        }),
    }
}

fn acp_error(error: AcpError) -> BotError {
    let bridge = app_core::error::BridgeError::from(error);
    let code = match bridge.code {
        Code::Daemon(code) => code,
        Code::DaemonUnavailable => ErrorCode::Internal,
        Code::DaemonStartFailed => ErrorCode::Internal,
        Code::Timeout => ErrorCode::Internal,
        Code::Disconnected => ErrorCode::Internal,
        Code::Storage => ErrorCode::Internal,
    };
    BotError {
        code,
        message: bridge.message,
        hint: bridge.hint,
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
    use super::{ChatManager, MESSAGE_CAP, TEXT_CAP};
    use crate::capability::CapabilityRegistry;
    use crate::home::BotsHome;
    use crate::store::{BotChanges, BotRecord, BotStore, NewBot};
    use app_core::test_support::TempDir;
    use protocol::bot::{MessageKind, MessageRole, PermissionMode, TurnStatus};
    use protocol::message::Event;
    use serde_json::Value;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::broadcast;

    struct Harness {
        _temp: TempDir,
        store: Arc<BotStore>,
        manager: ChatManager,
        bot: BotRecord,
        log: PathBuf,
    }

    impl Harness {
        fn new(case: &str, mode: PermissionMode, idle: Duration, grace: Duration) -> Self {
            let temp = TempDir::new("bot-chat");
            let home = temp.path().to_path_buf();
            let store = Arc::new(BotStore::open(&home).unwrap());
            let root = home.join("bots/scout");
            BotsHome::create(&root, "Scout", "Watch the repo").unwrap();
            let log = home.join("agent.log");
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../app-core/tests/fixtures/fake_acp_agent.py");
            let command = format!(
                "FAKE_ACP_CASE={case} FAKE_ACP_LOG={} python3 {}",
                log.display(),
                fixture.display()
            );
            let bot = store
                .create_bot(NewBot {
                    name: "Scout".into(),
                    slug: "scout".into(),
                    agent_id: "fake".into(),
                    agent_label: "Fake".into(),
                    agent_command: command,
                    extra_args: Vec::new(),
                    permission_mode: mode,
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
            }
        }

        fn chat(&self) -> String {
            self.bot.chat_id.clone()
        }

        fn send(&self, text: &str) -> String {
            self.manager.send(&self.bot, &self.chat(), text).unwrap()
        }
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
        store.messages(chat_id, None, 500).unwrap().0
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
        tokio::time::sleep(Duration::from_millis(50)).await;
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
    async fn auto_answers_without_a_card_and_read_only_denies_an_edit() {
        let auto = Harness::new(
            "perm_options",
            PermissionMode::Auto,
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
        assert_eq!(prompts[1], "two");
        h.manager.shutdown().await;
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
}
