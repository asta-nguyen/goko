//! The bot chat runtime: one ACP turn at a time per chat.

use crate::capability::{BotCaller, CapabilityRegistry};
use crate::error::BotError;
use crate::home::{self, BotsHome};
use crate::preamble;
use crate::store::{BotRecord, BotStore};
use app_core::acp::{parse_command, Connection, SessionEvent, SessionHandle};
use protocol::bot::{
    BotMessage, BotPermission, BotPermissionMode, BotPermissionOption, BotTurn, BotTurnStatus,
};
use protocol::message::Event;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{broadcast, oneshot, Notify};

const TEXT_CAP: usize = 64 * 1024;
const BODY_CAP: usize = 1024 * 1024;
const CAPABILITY_TTL: Duration = Duration::from_secs(60 * 60);
const CAPABILITY_GRACE: Duration = Duration::from_secs(60);
const RECENT_MESSAGES: usize = 10;

#[derive(Clone)]
pub struct ChatManager {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<BotStore>,
    home: BotsHome,
    capabilities: Arc<CapabilityRegistry>,
    events: broadcast::Sender<Event>,
    goko_home: PathBuf,
    cli: PathBuf,
    grace: Duration,
    chats: Mutex<HashMap<String, Arc<ChatState>>>,
}

struct ChatState {
    bot_id: String,
    chat_id: String,
    inner: Mutex<ChatInner>,
    cancel: Notify,
}

struct ChatInner {
    busy: bool,
    cancelled: bool,
    queue: VecDeque<QueuedTurn>,
    turn: Option<BotTurn>,
    permissions: HashMap<String, oneshot::Sender<Option<String>>>,
    acp_session_id: Option<String>,
}

#[derive(Clone)]
struct QueuedTurn {
    turn_id: String,
    text: String,
}

impl ChatManager {
    pub fn new(
        store: Arc<BotStore>,
        home: BotsHome,
        capabilities: Arc<CapabilityRegistry>,
        events: broadcast::Sender<Event>,
        goko_home: PathBuf,
        cli: PathBuf,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                home,
                capabilities,
                events,
                goko_home,
                cli,
                grace: CAPABILITY_GRACE,
                chats: Mutex::new(HashMap::new()),
            }),
        }
    }

    #[cfg(test)]
    fn with_grace(mut self, grace: Duration) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("the manager is not shared yet")
            .grace = grace;
        self
    }

    /// Queue one turn. A chat runs one turn at a time and queues one more.
    pub fn send(&self, bot_id: &str, chat_id: &str, text: &str) -> Result<String, BotError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(BotError::invalid("the message is empty"));
        }
        if text.len() > TEXT_CAP {
            return Err(BotError::invalid("the message is over 64 KiB"));
        }
        let bot = self.bot(bot_id)?;
        if bot.paused {
            return Err(BotError::invalid("the bot is paused"));
        }
        let state = self.state(&bot, chat_id)?;
        let turn_id = uuid::Uuid::new_v4().to_string();
        let mut inner = state.inner.lock().expect("the chat state lock");
        if inner.busy && !inner.queue.is_empty() {
            return Err(BotError::conflict("the bot is busy"));
        }
        inner.queue.push_back(QueuedTurn {
            turn_id: turn_id.clone(),
            text: text.to_owned(),
        });
        let start = if inner.busy {
            None
        } else {
            inner.busy = true;
            inner.cancelled = false;
            inner.queue.pop_front()
        };
        drop(inner);
        if let Some(turn) = start {
            tokio::spawn(self.clone().run_turn(state, turn));
        }
        Ok(turn_id)
    }

    pub fn cancel(&self, bot_id: &str, chat_id: &str) -> Result<(), BotError> {
        let bot = self.bot(bot_id)?;
        if let Some(state) = self.existing_state(&bot, chat_id) {
            state.inner.lock().expect("the chat state lock").cancelled = true;
            state.cancel.notify_one();
        }
        Ok(())
    }

    pub fn answer_permission(
        &self,
        bot_id: &str,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
    ) -> Result<(), BotError> {
        let bot = self.bot(bot_id)?;
        let state = self
            .existing_state(&bot, chat_id)
            .ok_or_else(|| BotError::not_found("the chat has no open permission"))?;
        let sender = state
            .inner
            .lock()
            .expect("the chat state lock")
            .permissions
            .remove(request_id)
            .ok_or_else(|| BotError::not_found("the permission request is not open"))?;
        sender
            .send(option_id.map(str::to_owned))
            .map_err(|_| BotError::not_found("the permission request is not open"))
    }

    /// The current turn and the open permission count for a chat.
    pub fn snapshot(
        &self,
        bot_id: &str,
        chat_id: &str,
    ) -> Result<(Option<BotTurn>, u32), BotError> {
        let bot = self.bot(bot_id)?;
        let Some(state) = self.existing_state(&bot, chat_id) else {
            return Ok((None, 0));
        };
        let inner = state.inner.lock().expect("the chat state lock");
        Ok((inner.turn.clone(), inner.permissions.len() as u32))
    }

    pub async fn shutdown(&self) {
        let states: Vec<Arc<ChatState>> = self
            .inner
            .chats
            .lock()
            .expect("the chats lock")
            .values()
            .cloned()
            .collect();
        for state in states {
            state.cancel.notify_waiters();
        }
        // Turn tasks close their own connections; give them a moment.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    fn bot(&self, bot_id: &str) -> Result<BotRecord, BotError> {
        self.inner
            .store
            .bot(bot_id)?
            .ok_or_else(|| BotError::not_found("the bot was not found"))
    }

    fn state(&self, bot: &BotRecord, chat_id: &str) -> Result<Arc<ChatState>, BotError> {
        let mut chats = self.inner.chats.lock().expect("the chats lock");
        if let Some(state) = chats.get(chat_id) {
            return Ok(Arc::clone(state));
        }
        let acp_session_id = self
            .inner
            .store
            .chat(chat_id)?
            .and_then(|chat| chat.acp_session_id);
        let state = Arc::new(ChatState {
            bot_id: bot.id.clone(),
            chat_id: chat_id.to_owned(),
            inner: Mutex::new(ChatInner {
                busy: false,
                cancelled: false,
                queue: VecDeque::new(),
                turn: None,
                permissions: HashMap::new(),
                acp_session_id,
            }),
            cancel: Notify::new(),
        });
        chats.insert(chat_id.to_owned(), Arc::clone(&state));
        Ok(state)
    }

    fn existing_state(&self, _bot: &BotRecord, chat_id: &str) -> Option<Arc<ChatState>> {
        self.inner
            .chats
            .lock()
            .expect("the chats lock")
            .get(chat_id)
            .cloned()
    }

    async fn run_turn(self, state: Arc<ChatState>, mut queued: QueuedTurn) {
        loop {
            let result = self.run_turn_inner(&state, &queued).await;
            if let Err(error) = result {
                self.finish_turn(&state, &queued, BotTurnStatus::Error, Some(error.message));
            }
            let next = {
                let mut inner = state.inner.lock().expect("the chat state lock");
                if inner.queue.is_empty() {
                    inner.busy = false;
                    None
                } else {
                    inner.queue.pop_front()
                }
            };
            match next {
                Some(next) => queued = next,
                None => break,
            }
        }
    }

    async fn run_turn_inner(
        &self,
        state: &Arc<ChatState>,
        queued: &QueuedTurn,
    ) -> Result<(), BotError> {
        let bot = self.bot(&state.bot_id)?;
        if bot.paused {
            return Err(BotError::invalid("the bot is paused"));
        }
        if state.inner.lock().expect("the chat state lock").cancelled {
            self.finish_turn(state, queued, BotTurnStatus::Cancelled, None);
            return Ok(());
        }
        let home = PathBuf::from(&bot.home_path);
        let mut spec =
            parse_command(&bot.agent_command).map_err(|error| BotError::invalid(error.message))?;
        spec.args.extend(bot.extra_args.iter().cloned());
        let capability = self.inner.capabilities.issue(
            BotCaller {
                bot_id: bot.id.clone(),
                chat_id: state.chat_id.clone(),
                turn_id: queued.turn_id.clone(),
            },
            CAPABILITY_TTL,
        );
        let cli_dir = self.inner.cli.parent().unwrap_or(Path::new("."));
        spec.env
            .extend(self.bot_env(&bot, state, &queued.turn_id, &capability, cli_dir));

        let connection = Connection::connect_in(&spec, &home)
            .await
            .map_err(|error| BotError::unavailable(error.message))?;
        let stored_session = {
            let inner = state.inner.lock().expect("the chat state lock");
            inner.acp_session_id.clone()
        };
        let (mut session, fresh) = match stored_session {
            Some(session_id) if connection.supports_load_session() => {
                match connection.load_session(&session_id, &home).await {
                    Ok(session) => (session, false),
                    Err(_) => (
                        connection
                            .open_session(&home)
                            .await
                            .map_err(|error| BotError::unavailable(error.message))?,
                        true,
                    ),
                }
            }
            _ => (
                connection
                    .open_session(&home)
                    .await
                    .map_err(|error| BotError::unavailable(error.message))?,
                true,
            ),
        };
        self.set_turn(state, queued, BotTurnStatus::Running, None);
        let user = self.inner.store.append_message(
            &state.chat_id,
            "user",
            "text",
            &json!({ "text": queued.text }),
        )?;
        self.emit(Event::BotChatMessage {
            chat_id: state.chat_id.clone(),
            message: self.message(&user),
        });
        let prompt = if fresh {
            let soul = self.inner.home.read_soul(&bot.slug).unwrap_or_default();
            let memory = self
                .inner
                .home
                .read_memory_capped(&bot.slug, home::PREAMBLE_MEMORY_CAP)
                .unwrap_or_default();
            let recent = self
                .inner
                .store
                .last_text_messages(&state.chat_id, RECENT_MESSAGES)?;
            let context = preamble::compose_context(&soul, &memory, &recent);
            let context_message = self.inner.store.append_message(
                &state.chat_id,
                "system",
                "context",
                &json!({ "text": context }),
            )?;
            let _ = context_message;
            format!("{context}\n\n{}", queued.text)
        } else {
            queued.text.clone()
        };
        let assistant = self.inner.store.append_message(
            &state.chat_id,
            "assistant",
            "text",
            &json!({ "text": "" }),
        )?;
        let mut answer = session
            .start_prompt(&prompt)
            .map_err(|error| BotError::unavailable(error.message))?;
        let mut reply = String::new();
        let mut cancelled = false;
        let outcome: Result<(), String> = loop {
            tokio::select! {
                message = &mut answer => {
                    session.prompt_ended();
                    while let Some(event) = session.try_next_event() {
                        if let SessionEvent::Update(update) = event {
                            self.apply_update(state, &assistant.id, &mut reply, &update);
                        }
                    }
                    break turn_outcome(&message.unwrap_or(Value::Null));
                }
                event = session.next_event() => match event {
                    Some(SessionEvent::Update(update)) => {
                        self.apply_update(state, &assistant.id, &mut reply, &update);
                    }
                    Some(SessionEvent::Permission(request)) => {
                        self.handle_permission(state, &bot, &mut session, request).await?;
                    }
                    None => break Err("the agent exited".into()),
                },
                _ = state.cancel.notified() => {
                    cancelled = true;
                    session.cancel();
                }
            }
        };
        let body = json!({ "text": reply });
        let _ = self
            .inner
            .store
            .update_message_body(&state.chat_id, &assistant.id, &body);
        session.close().await;
        connection.shutdown().await;
        let status = if cancelled {
            BotTurnStatus::Cancelled
        } else {
            match &outcome {
                Ok(()) => BotTurnStatus::Done,
                Err(_) => BotTurnStatus::Error,
            }
        };
        self.finish_turn(state, queued, status, outcome.err());
        state
            .inner
            .lock()
            .expect("the chat state lock")
            .acp_session_id = Some(session.session_id().to_owned());
        self.inner
            .store
            .set_acp_session(&state.chat_id, Some(session.session_id()))?;
        let capabilities = Arc::clone(&self.inner.capabilities);
        let token = capability;
        let grace = self.inner.grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            capabilities.revoke(&token);
        });
        Ok(())
    }

    fn bot_env(
        &self,
        bot: &BotRecord,
        state: &ChatState,
        turn_id: &str,
        capability: &str,
        cli_dir: &Path,
    ) -> Vec<(String, String)> {
        let mut env = vec![
            (
                "GOKO_HOME".into(),
                self.inner.goko_home.display().to_string(),
            ),
            ("GOKO_CLI".into(), self.inner.cli.display().to_string()),
            ("GOKO_BOT_ID".into(), bot.id.clone()),
            ("GOKO_BOT_CHAT_ID".into(), state.chat_id.clone()),
            ("GOKO_BOT_TURN_ID".into(), turn_id.to_owned()),
            ("GOKO_BOT_CAPABILITY".into(), capability.to_owned()),
        ];
        if let Some(path) = std::env::var_os("PATH") {
            let mut parts = vec![cli_dir.to_path_buf()];
            parts.extend(std::env::split_paths(&path));
            if let Ok(joined) = std::env::join_paths(parts) {
                env.push(("PATH".into(), joined.to_string_lossy().into_owned()));
            }
        }
        env
    }

    fn set_turn(
        &self,
        state: &Arc<ChatState>,
        queued: &QueuedTurn,
        status: BotTurnStatus,
        message: Option<String>,
    ) {
        let turn = BotTurn {
            turn_id: queued.turn_id.clone(),
            status,
            message,
            started_at: now_ms(),
            ended_at: if status == BotTurnStatus::Running {
                None
            } else {
                Some(now_ms())
            },
        };
        state.inner.lock().expect("the chat state lock").turn = Some(turn.clone());
        self.emit(Event::BotChatTurn {
            chat_id: state.chat_id.clone(),
            turn,
        });
    }

    fn finish_turn(
        &self,
        state: &Arc<ChatState>,
        queued: &QueuedTurn,
        status: BotTurnStatus,
        message: Option<String>,
    ) {
        let turn = BotTurn {
            turn_id: queued.turn_id.clone(),
            status,
            message: message.clone(),
            started_at: now_ms(),
            ended_at: Some(now_ms()),
        };
        let _ = self.inner.store.append_message(
            &state.chat_id,
            "system",
            "turn",
            &json!({ "turn_id": turn.turn_id, "status": turn.status.as_str(), "message": message }),
        );
        state.inner.lock().expect("the chat state lock").turn = Some(turn.clone());
        self.emit(Event::BotChatTurn {
            chat_id: state.chat_id.clone(),
            turn,
        });
    }

    fn apply_update(
        &self,
        state: &Arc<ChatState>,
        assistant_id: &str,
        reply: &mut String,
        update: &Value,
    ) {
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                let Some(text) = update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                else {
                    return;
                };
                reply.push_str(text);
                self.emit(Event::BotChatDelta {
                    chat_id: state.chat_id.clone(),
                    message_id: assistant_id.to_owned(),
                    text: text.to_owned(),
                });
            }
            Some(kind @ ("tool_call" | "tool_call_update" | "plan")) => {
                let body = json!({ "kind": kind, "update": update });
                if let Ok(message) = self.inner.store.append_message(
                    &state.chat_id,
                    "assistant",
                    "tool_call",
                    &cap_body(body),
                ) {
                    self.emit(Event::BotChatMessage {
                        chat_id: state.chat_id.clone(),
                        message: self.message(&message),
                    });
                }
            }
            Some(_) => {
                let body = json!({ "update": update });
                if let Ok(message) = self.inner.store.append_message(
                    &state.chat_id,
                    "assistant",
                    "unknown",
                    &cap_body(body),
                ) {
                    let _ = message;
                }
            }
            None => {}
        }
    }

    async fn handle_permission(
        &self,
        state: &Arc<ChatState>,
        bot: &BotRecord,
        session: &mut SessionHandle,
        request: app_core::acp::PermissionRequest,
    ) -> Result<(), BotError> {
        let tool_call = request
            .params
            .get("toolCall")
            .cloned()
            .unwrap_or(Value::Null);
        let options: Vec<BotPermissionOption> = request
            .params
            .get("options")
            .and_then(Value::as_array)
            .map(|options| {
                options
                    .iter()
                    .filter_map(|option| {
                        Some(BotPermissionOption {
                            option_id: option.get("optionId")?.as_str()?.to_owned(),
                            name: option.get("name")?.as_str()?.to_owned(),
                            kind: option.get("kind")?.as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mode = match bot.permission_mode.as_str() {
            "auto" => BotPermissionMode::Auto,
            "read-only" => BotPermissionMode::ReadOnly,
            _ => BotPermissionMode::Ask,
        };
        if mode != BotPermissionMode::Ask {
            let allowed = match mode {
                BotPermissionMode::Auto => options
                    .iter()
                    .find(|option| option.kind.starts_with("allow"))
                    .map(|option| option.option_id.clone()),
                BotPermissionMode::ReadOnly => {
                    let kind = tool_call
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("other");
                    if matches!(kind, "edit" | "delete" | "move" | "execute") {
                        None
                    } else {
                        options
                            .iter()
                            .find(|option| option.kind.starts_with("allow"))
                            .map(|option| option.option_id.clone())
                    }
                }
                BotPermissionMode::Ask => None,
            };
            return session
                .respond_permission(&request, allowed.as_deref())
                .map_err(|error| BotError::unavailable(error.message));
        }
        let request_id = uuid::Uuid::new_v4().to_string();
        let permission = BotPermission {
            request_id: request_id.clone(),
            chat_id: state.chat_id.clone(),
            tool_call: tool_call.clone(),
            options: options.clone(),
        };
        let (sender, receiver) = oneshot::channel();
        {
            let mut inner = state.inner.lock().expect("the chat state lock");
            inner.permissions.insert(request_id.clone(), sender);
        }
        let body = json!({
            "request_id": request_id,
            "tool_call": tool_call,
            "options": options,
            "answer": null,
        });
        if let Ok(message) = self.inner.store.append_message(
            &state.chat_id,
            "assistant",
            "permission",
            &cap_body(body.clone()),
        ) {
            self.emit(Event::BotChatMessage {
                chat_id: state.chat_id.clone(),
                message: self.message(&message),
            });
        }
        self.emit(Event::BotPermissionRequest {
            chat_id: state.chat_id.clone(),
            request: permission,
        });
        let answer = tokio::select! {
            answer = receiver => answer.ok().flatten(),
            _ = state.cancel.notified() => None,
        };
        {
            let mut inner = state.inner.lock().expect("the chat state lock");
            inner.permissions.remove(&request_id);
        }
        session
            .respond_permission(&request, answer.as_deref())
            .map_err(|error| BotError::unavailable(error.message))?;
        self.emit(Event::BotPermissionClosed {
            chat_id: state.chat_id.clone(),
            request_id,
        });
        Ok(())
    }

    fn message(&self, record: &crate::store::MessageRecord) -> BotMessage {
        BotMessage {
            id: record.id.clone(),
            seq: record.seq,
            role: record.role.clone(),
            kind: record.kind.clone(),
            body: record.body.clone(),
            created_at: record.created_at,
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.inner.events.send(event);
    }
}

fn cap_body(body: Value) -> Value {
    let text = serde_json::to_string(&body).unwrap_or_default();
    if text.len() <= BODY_CAP {
        return body;
    }
    let mut end = BODY_CAP;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    json!({ "truncated": true, "body": &text[..end] })
}

fn turn_outcome(message: &Value) -> Result<(), String> {
    if let Some(error) = message.get("error") {
        return Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the agent returned an error")
            .to_owned());
    }
    let reason = message
        .pointer("/result/stopReason")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if reason == "end_turn" {
        Ok(())
    } else {
        Err(format!("the agent returned stop reason '{reason}'"))
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

#[allow(dead_code)]
fn assert_send<T: Send>() {}
#[allow(dead_code)]
fn assert_send_sync<T: Send + Sync>() {}
#[allow(dead_code)]
fn assert_chat_types() {
    assert_send_sync::<ChatState>();
    assert_send_sync::<ChatManager>();
    assert_send::<SessionHandle>();
    assert_send::<BotStore>();
    assert_send::<Connection>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::bot::BotPermissionMode;
    use std::fs;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "goko-bots-chat-{tag}-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py")
    }

    fn bot(dir: &Path, case: &str, mode: BotPermissionMode) -> BotRecord {
        let log = dir.join("agent.log");
        BotRecord {
            id: "b1".into(),
            name: "Scout".into(),
            slug: "scout".into(),
            agent_id: "fake".into(),
            agent_label: "Fake".into(),
            agent_command: format!(
                "FAKE_ACP_CASE={case} FAKE_ACP_LOG={} python3 {}",
                log.display(),
                fixture().display()
            ),
            extra_args: Vec::new(),
            permission_mode: mode.as_str().into(),
            paused: false,
            home_path: dir.join("bots/scout").display().to_string(),
            chat_id: "chat-b1".into(),
            created_at: 1,
            updated_at: 1,
        }
    }

    struct Harness {
        dir: TempDir,
        store: Arc<BotStore>,
        manager: ChatManager,
        registry: Arc<CapabilityRegistry>,
        events: broadcast::Receiver<Event>,
    }

    fn harness(tag: &str, case: &str, mode: BotPermissionMode) -> Harness {
        let dir = TempDir::new(tag);
        let home = BotsHome::new(dir.path().join("bots"));
        home.create("scout", "Scout", "Watch the repo.").unwrap();
        let store = Arc::new(BotStore::open(&dir.path().join("bot.db")).unwrap());
        let record = bot(dir.path(), case, mode);
        store.create_bot(&record, "Home").unwrap();
        let registry = Arc::new(CapabilityRegistry::new());
        let (events_tx, events) = broadcast::channel(128);
        let manager = ChatManager::new(
            Arc::clone(&store),
            home,
            Arc::clone(&registry),
            events_tx,
            dir.path().to_path_buf(),
            dir.path().join("gokoc"),
        )
        .with_grace(Duration::from_millis(30));
        Harness {
            dir,
            store,
            manager,
            registry,
            events,
        }
    }

    async fn wait_turn(
        events: &mut broadcast::Receiver<Event>,
        turn_id: &str,
        status: BotTurnStatus,
    ) -> BotTurn {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await.unwrap() {
                    Event::BotChatTurn { turn, .. }
                        if turn.turn_id == turn_id && turn.status == status =>
                    {
                        return turn;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("the turn should reach the expected status")
    }

    #[tokio::test]
    async fn a_turn_streams_persists_and_revokes_its_capability() {
        let mut harness = harness("ok", "ok", BotPermissionMode::Ask);
        let turn_id = harness
            .manager
            .send("b1", "chat-b1", "hello")
            .expect("send");
        wait_turn(&mut harness.events, &turn_id, BotTurnStatus::Done).await;

        let messages = harness.store.messages("chat-b1", None, 20).unwrap();
        assert!(messages.iter().any(|message| message.kind == "context"));
        assert!(messages
            .iter()
            .any(|message| message.role == "user" && message.body["text"] == "hello"));
        assert!(messages.iter().any(|message| {
            message.role == "assistant"
                && message.kind == "text"
                && message.body["text"] == "feat: demo"
        }));
        assert!(messages
            .iter()
            .any(|message| message.kind == "turn" && message.body["status"] == "done"));

        let log = fs::read_to_string(harness.dir.path().join("agent.log")).unwrap();
        assert!(log.contains("<bot-context>"), "{log}");
        assert!(log.contains("hello"), "{log}");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(harness.registry.len(), 0);
    }

    #[tokio::test]
    async fn a_permission_waits_for_the_answer() {
        let mut harness = harness("perm", "perm_options", BotPermissionMode::Ask);
        let turn_id = harness
            .manager
            .send("b1", "chat-b1", "write it")
            .expect("send");
        let request = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Event::BotPermissionRequest { request, .. } =
                    harness.events.recv().await.unwrap()
                {
                    return request;
                }
            }
        })
        .await
        .expect("a permission request");
        assert_eq!(request.options.len(), 2);
        assert_eq!(request.options[0].option_id, "allow");
        harness
            .manager
            .answer_permission("b1", "chat-b1", &request.request_id, Some("allow"))
            .unwrap();
        wait_turn(&mut harness.events, &turn_id, BotTurnStatus::Done).await;
        let log = fs::read_to_string(harness.dir.path().join("agent.log")).unwrap();
        assert!(log.contains("\"optionId\": \"allow\""), "{log}");
    }

    #[tokio::test]
    async fn a_second_send_queues_and_a_third_is_refused() {
        let mut harness = harness("queue", "hang_prompt", BotPermissionMode::Ask);
        let first = harness.manager.send("b1", "chat-b1", "one").expect("first");
        let second = harness
            .manager
            .send("b1", "chat-b1", "two")
            .expect("second");
        assert_ne!(first, second);
        assert!(harness.manager.send("b1", "chat-b1", "three").is_err());
        harness.manager.cancel("b1", "chat-b1").unwrap();
        wait_turn(&mut harness.events, &first, BotTurnStatus::Cancelled).await;
    }

    #[tokio::test]
    async fn read_only_denies_an_edit_without_a_card() {
        let mut harness = harness("readonly", "perm_options", BotPermissionMode::ReadOnly);
        let turn_id = harness
            .manager
            .send("b1", "chat-b1", "write it")
            .expect("send");
        wait_turn(&mut harness.events, &turn_id, BotTurnStatus::Done).await;
        let log = fs::read_to_string(harness.dir.path().join("agent.log")).unwrap();
        assert!(log.contains("cancelled"), "{log}");
    }

    #[tokio::test]
    async fn a_later_turn_loads_the_stored_session() {
        let mut harness = harness("load", "load", BotPermissionMode::Ask);
        let first = harness.manager.send("b1", "chat-b1", "one").expect("first");
        wait_turn(&mut harness.events, &first, BotTurnStatus::Done).await;
        let second = harness
            .manager
            .send("b1", "chat-b1", "two")
            .expect("second");
        wait_turn(&mut harness.events, &second, BotTurnStatus::Done).await;
        let log = fs::read_to_string(harness.dir.path().join("agent.log")).unwrap();
        assert!(log.contains("\"event\": \"session_load\""), "{log}");
    }

    #[test]
    fn send_refuses_empty_and_oversized_text() {
        let harness = harness("validate", "ok", protocol::bot::BotPermissionMode::Ask);
        assert!(harness.manager.send("b1", "chat-b1", "").is_err());
        assert!(harness.manager.send("b1", "chat-b1", "   ").is_err());
        let big = "x".repeat(65 * 1024);
        assert!(harness.manager.send("b1", "chat-b1", &big).is_err());
    }

    #[test]
    fn send_refuses_a_paused_bot() {
        let harness = harness("paused", "ok", protocol::bot::BotPermissionMode::Ask);
        let mut bot = harness.store.bot("b1").unwrap().unwrap();
        bot.paused = true;
        harness.store.update_bot(&bot).unwrap();
        assert!(harness.manager.send("b1", "chat-b1", "hello").is_err());
    }

    #[tokio::test]
    async fn auto_answers_without_a_card() {
        let mut harness = harness(
            "auto",
            "perm_options",
            protocol::bot::BotPermissionMode::Auto,
        );
        let turn_id = harness
            .manager
            .send("b1", "chat-b1", "write it")
            .expect("send");
        let mut saw_permission = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match harness.events.recv().await.unwrap() {
                    Event::BotPermissionRequest { .. } => saw_permission = true,
                    Event::BotChatTurn { turn, .. }
                        if turn.turn_id == turn_id && turn.status == BotTurnStatus::Done =>
                    {
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("the turn should finish");
        assert!(!saw_permission, "auto must not show a card");
        let log = std::fs::read_to_string(harness.dir.path().join("agent.log")).unwrap();
        assert!(log.contains("\"optionId\": \"allow\""), "{log}");
    }
}
