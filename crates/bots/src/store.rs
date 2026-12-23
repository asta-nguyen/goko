//! The daemon-owned `bot.db`: bots, their chats and message journal, items,
//! and the item event log.

use crate::error::BotError;
use crate::schema;
use protocol::bot::{
    Author, BotChatInfo, BotInfo, BotItem, BotItemEvent, BotMessage, BotRequestPurpose,
    BotRequestStatus, ChatKind, ItemEventKind, ItemStatus, MessageKind, MessageRole,
    PermissionMode,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long SQLite waits for a concurrent writer before returning SQLITE_BUSY.
const BUSY_TIMEOUT_MS: u64 = 5_000;

/// Body bytes one history page may carry, so it fits the app's 1 MiB frame.
const MESSAGE_PAGE_BYTES: usize = 512 * 1024;

/// A bot row plus the agent command it runs with (not part of the wire view).
#[derive(Clone, Debug)]
pub struct BotRecord {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub agent_id: String,
    pub agent_label: String,
    pub agent_command: String,
    pub extra_args: Vec<String>,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub paused: bool,
    pub home_path: String,
    pub chat_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl BotRecord {
    pub fn info(&self) -> BotInfo {
        BotInfo {
            id: self.id.clone(),
            name: self.name.clone(),
            slug: self.slug.clone(),
            purpose: String::new(),
            agent_id: self.agent_id.clone(),
            agent_label: self.agent_label.clone(),
            extra_args: self.extra_args.clone(),
            permission_mode: self.permission_mode,
            model: self.model.clone(),
            effort: self.effort.clone(),
            paused: self.paused,
            home_path: self.home_path.clone(),
            chat_id: self.chat_id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// Everything a new bot record and its Home chat need.
#[derive(Clone, Debug)]
pub struct NewBot {
    pub name: String,
    pub slug: String,
    pub agent_id: String,
    pub agent_label: String,
    pub agent_command: String,
    pub extra_args: Vec<String>,
    pub permission_mode: PermissionMode,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub home_path: String,
    pub created_at: i64,
}

/// The fields `bot.update` may change.
#[derive(Clone, Debug, Default)]
pub struct BotChanges {
    pub name: Option<String>,
    pub agent_id: Option<String>,
    pub agent_label: Option<String>,
    pub agent_command: Option<String>,
    pub extra_args: Option<Vec<String>>,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub paused: Option<bool>,
}

/// One bot-to-bot request row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BotRequestRecord {
    pub id: String,
    pub from_bot_id: String,
    pub from_chat_id: String,
    pub from_turn_id: String,
    pub to_bot_id: String,
    pub to_chat_id: String,
    pub purpose: BotRequestPurpose,
    pub text: String,
    pub depth: u32,
    pub root_request_id: Option<String>,
    pub status: BotRequestStatus,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub answered_at: Option<i64>,
}

/// Everything a new request row needs; the store supplies the id and times.
#[derive(Clone, Debug)]
pub struct NewBotRequest {
    pub from_bot_id: String,
    pub from_chat_id: String,
    pub from_turn_id: String,
    pub to_bot_id: String,
    pub to_chat_id: String,
    pub purpose: BotRequestPurpose,
    pub text: String,
    pub depth: u32,
    pub root_request_id: Option<String>,
    pub status: BotRequestStatus,
}

pub struct BotStore {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl BotStore {
    /// Open `GOKO_HOME/bot.db`, creating the home and file private, then
    /// apply pending migrations. A database that cannot be opened or
    /// migrated keeps its error; nothing is deleted.
    pub fn open(home: &Path) -> Result<Self, BotError> {
        app_core::platform::create_private_dir(home)
            .map_err(|error| BotError::internal(format!("cannot create GOKO_HOME: {error}")))?;
        let path = home.join("bot.db");
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        app_core::platform::open_private(&mut options, &path)
            .map_err(|error| BotError::internal(format!("cannot open bot.db: {error}")))?;
        let mut conn = Connection::open(&path)
            .map_err(|error| BotError::internal(format!("cannot open bot.db: {error}")))?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        enable_wal(&conn)?;
        schema::migrate(&mut conn)?;
        let store = Self {
            conn: Mutex::new(conn),
            path,
        };
        store.secure_side_files();
        Ok(store)
    }

    /// The `bot.db` path this store opened.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>, BotError> {
        self.conn
            .lock()
            .map_err(|_| BotError::internal("the bot database lock is poisoned"))
    }

    /// Create a bot and its Home chat in one transaction.
    pub fn create_bot(&self, new: NewBot) -> Result<BotRecord, BotError> {
        let id = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let id = Self::insert_bot(&tx, new)?;
            tx.commit()?;
            id
        };
        self.secure_side_files();
        self.bot(&id)?
            .ok_or_else(|| BotError::internal("the bot row vanished after its insert"))
    }

    /// Create a bot hidden from `bots()`, counts and name lookups, in one
    /// transaction so it is never visible as a normal bot.
    pub(crate) fn insert_hidden_bot(&self, new: NewBot) -> Result<BotRecord, BotError> {
        let id = {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            let id = Self::insert_bot(&tx, new)?;
            tx.execute("UPDATE bots SET hidden = 1 WHERE id = ?1", params![id])?;
            tx.commit()?;
            id
        };
        self.secure_side_files();
        self.bot(&id)?
            .ok_or_else(|| BotError::internal("the bot row vanished after its insert"))
    }

    pub(crate) fn insert_bot(
        tx: &rusqlite::Transaction<'_>,
        new: NewBot,
    ) -> Result<String, BotError> {
        let id = uuid::Uuid::new_v4().to_string();
        let chat_id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let created_at = if new.created_at == 0 {
            now
        } else {
            new.created_at
        };
        tx.execute(
            "INSERT INTO bots (id, name, slug, agent_id, agent_label, agent_command,
                    extra_args, permission_mode, paused, home_path, chat_id, created_at, updated_at,
                    permission, model, effort)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?11, ?12, ?13, ?14)",
            params![
                id,
                new.name,
                new.slug,
                new.agent_id,
                new.agent_label,
                new.agent_command,
                serde_json::to_string(&new.extra_args).unwrap_or_else(|_| "[]".into()),
                legacy_permission(new.permission_mode),
                new.home_path,
                chat_id,
                created_at,
                new.permission_mode.as_str(),
                new.model.filter(|value| !value.is_empty()),
                new.effort.filter(|value| !value.is_empty()),
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_chats (id, bot_id, title, kind, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'home', ?4, ?4)",
            params![chat_id, id, "Home", created_at],
        )?;
        Ok(id)
    }

    pub fn bots(&self) -> Result<Vec<BotRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(&format!("{BOT_COLUMNS_SELECT} WHERE hidden = 0"))?;
        let rows = statement.query_map([], row_to_bot)?;
        let mut bots = Vec::new();
        for row in rows {
            bots.push(row?);
        }
        Ok(bots)
    }

    pub fn bot(&self, id: &str) -> Result<Option<BotRecord>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                &format!("{BOT_COLUMNS_SELECT} WHERE id = ?1"),
                params![id],
                row_to_bot,
            )
            .optional()?)
    }

    /// The bot with `name`, compared case-insensitively.
    pub fn bot_by_name(&self, name: &str) -> Result<Option<BotRecord>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                &format!("{BOT_COLUMNS_SELECT} WHERE name = ?1 COLLATE NOCASE AND hidden = 0"),
                params![name],
                row_to_bot,
            )
            .optional()?)
    }

    pub fn slugs(&self) -> Result<Vec<String>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare("SELECT slug FROM bots")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        let mut slugs = Vec::new();
        for row in rows {
            slugs.push(row?);
        }
        Ok(slugs)
    }

    pub fn update_bot(&self, id: &str, changes: BotChanges) -> Result<BotRecord, BotError> {
        let mut record = self
            .bot(id)?
            .ok_or_else(|| BotError::not_found(format!("bot {id} not found")))?;
        if let Some(name) = changes.name {
            record.name = name;
        }
        if let Some(agent_id) = changes.agent_id {
            record.agent_id = agent_id;
        }
        if let Some(agent_label) = changes.agent_label {
            record.agent_label = agent_label;
        }
        if let Some(agent_command) = changes.agent_command {
            record.agent_command = agent_command;
        }
        if let Some(extra_args) = changes.extra_args {
            record.extra_args = extra_args;
        }
        if let Some(permission_mode) = changes.permission_mode {
            record.permission_mode = permission_mode;
        }
        if let Some(model) = changes.model {
            record.model = (!model.is_empty()).then_some(model);
        }
        if let Some(effort) = changes.effort {
            record.effort = (!effort.is_empty()).then_some(effort);
        }
        if let Some(paused) = changes.paused {
            record.paused = paused;
        }
        record.updated_at = now_ms();
        {
            let conn = self.lock()?;
            conn.execute(
                "UPDATE bots SET name = ?2, agent_id = ?3, agent_label = ?4, agent_command = ?5,
                    extra_args = ?6, permission_mode = ?7, paused = ?8, updated_at = ?9,
                    permission = ?10, model = ?11, effort = ?12
                 WHERE id = ?1",
                params![
                    id,
                    record.name,
                    record.agent_id,
                    record.agent_label,
                    record.agent_command,
                    serde_json::to_string(&record.extra_args).unwrap_or_else(|_| "[]".into()),
                    legacy_permission(record.permission_mode),
                    record.paused,
                    record.updated_at,
                    record.permission_mode.as_str(),
                    record.model,
                    record.effort,
                ],
            )?;
        }
        Ok(record)
    }

    /// Delete the bot and everything that cascades from it. Returns whether
    /// a row existed.
    pub fn delete_bot(&self, id: &str) -> Result<bool, BotError> {
        let conn = self.lock()?;
        let removed = conn.execute("DELETE FROM bots WHERE id = ?1", params![id])?;
        drop(conn);
        self.secure_side_files();
        Ok(removed > 0)
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<BotChatInfo>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, bot_id, title, kind, created_at, updated_at FROM bot_chats WHERE id = ?1",
                params![chat_id],
                row_to_chat,
            )
            .optional()?)
    }

    pub fn home_chat(&self, bot_id: &str) -> Result<Option<BotChatInfo>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, bot_id, title, kind, created_at, updated_at FROM bot_chats
                 WHERE bot_id = ?1 AND kind = 'home'",
                params![bot_id],
                row_to_chat,
            )
            .optional()?)
    }

    pub fn chats(&self) -> Result<Vec<BotChatInfo>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, bot_id, title, kind, created_at, updated_at FROM bot_chats
             WHERE bot_id IN (SELECT id FROM bots WHERE hidden = 0) ORDER BY created_at",
        )?;
        let rows = statement.query_map([], row_to_chat)?;
        let mut chats = Vec::new();
        for row in rows {
            chats.push(row?);
        }
        Ok(chats)
    }

    /// The agent session id the chat last used, for `session/load`.
    pub fn chat_session(&self, chat_id: &str) -> Result<Option<String>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT acp_session_id FROM bot_chats WHERE id = ?1",
                params![chat_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn set_chat_session(
        &self,
        chat_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), BotError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE bot_chats SET acp_session_id = ?2 WHERE id = ?1",
            params![chat_id, session_id],
        )?;
        Ok(())
    }

    /// Keep the context size the chat's agent last reported, so it outlives
    /// the agent process and a daemon restart.
    pub fn set_chat_context(&self, chat_id: &str, used: u64, size: u64) -> Result<(), BotError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE bot_chats SET context_used = ?2, context_size = ?3 WHERE id = ?1",
            params![chat_id, used as i64, size as i64],
        )?;
        Ok(())
    }

    /// The context size the chat's agent last reported, if any.
    pub fn chat_context(&self, chat_id: &str) -> Result<Option<(u64, u64)>, BotError> {
        let conn = self.lock()?;
        let row: Option<(Option<i64>, Option<i64>)> = conn
            .query_row(
                "SELECT context_used, context_size FROM bot_chats WHERE id = ?1",
                [chat_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((Some(used), Some(size))) if used >= 0 && size > 0 => {
                Some((used as u64, size as u64))
            }
            _ => None,
        })
    }

    /// Append one message, allocating the chat's next sequence number in the
    /// same transaction.
    pub fn append_message(
        &self,
        chat_id: &str,
        role: MessageRole,
        kind: MessageKind,
        body: &Value,
    ) -> Result<BotMessage, BotError> {
        self.append_message_with_id(&uuid::Uuid::new_v4().to_string(), chat_id, role, kind, body)
    }

    /// Append a message under a known id, so a streamed delta's message and
    /// its persisted final text share one id.
    pub fn append_message_with_id(
        &self,
        id: &str,
        chat_id: &str,
        role: MessageRole,
        kind: MessageKind,
        body: &Value,
    ) -> Result<BotMessage, BotError> {
        let now = now_ms();
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM bot_messages WHERE chat_id = ?1",
            params![chat_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO bot_messages (id, chat_id, seq, role, kind, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                chat_id,
                seq,
                role.as_str(),
                kind.as_str(),
                serde_json::to_string(body).unwrap_or_else(|_| "null".into()),
                now,
            ],
        )?;
        tx.execute(
            "UPDATE bot_chats SET updated_at = ?2 WHERE id = ?1",
            params![chat_id, now],
        )?;
        tx.commit()?;
        Ok(BotMessage {
            id: id.to_owned(),
            seq,
            role,
            kind,
            body: body.clone(),
            created_at: now,
        })
    }

    /// Up to `limit` messages older than `before_seq`, oldest first. The
    /// second value says whether older messages remain.
    pub fn messages(
        &self,
        chat_id: &str,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Result<(Vec<BotMessage>, bool), BotError> {
        let limit = limit.clamp(1, 500) as i64;
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, seq, role, kind, body, created_at FROM bot_messages
             WHERE chat_id = ?1 AND (?2 IS NULL OR seq < ?2)
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![chat_id, before_seq, limit + 1], row_to_message)?;
        let mut messages = Vec::new();
        let mut bytes = 0;
        let mut has_more = false;
        for row in rows {
            let mut message = row?;
            let mut size = serde_json::to_string(&message.body).map_or(0, |body| body.len());
            // A row stored before bodies were capped may not fit a frame at all.
            if size > MESSAGE_PAGE_BYTES {
                message.body = serde_json::json!({ "truncated": true });
                size = 0;
            }
            // The first row always goes in, so a single huge message still pages.
            if messages.len() as i64 == limit
                || (!messages.is_empty() && bytes + size > MESSAGE_PAGE_BYTES)
            {
                has_more = true;
                break;
            }
            bytes += size;
            messages.push(message);
        }
        messages.reverse();
        Ok((messages, has_more))
    }

    /// The texts of the last `limit` user and assistant messages of a chat,
    /// oldest first. Tool calls, thoughts and turn markers are skipped before
    /// counting, so a turn with many tool calls cannot crowd out the talk.
    pub fn recent_texts(&self, chat_id: &str, limit: u32) -> Result<Vec<String>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT body FROM bot_messages
             WHERE chat_id = ?1 AND kind = 'text' AND role IN ('user', 'assistant')
             ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat_id, i64::from(limit)], |row| {
            row.get::<_, String>(0)
        })?;
        let mut texts = Vec::new();
        for row in rows {
            let body: Value = serde_json::from_str(&row?).unwrap_or(Value::Null);
            if let Some(text) = body.get("text").and_then(Value::as_str) {
                texts.push(text.to_owned());
            }
        }
        texts.reverse();
        Ok(texts)
    }

    /// The text of the newest assistant message of a chat, if any.
    pub fn last_assistant_text(&self, chat_id: &str) -> Result<Option<String>, BotError> {
        let conn = self.lock()?;
        let body: Option<String> = conn
            .query_row(
                "SELECT body FROM bot_messages
                 WHERE chat_id = ?1 AND kind = 'text' AND role = 'assistant'
                 ORDER BY seq DESC LIMIT 1",
                params![chat_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(body.and_then(|body| {
            serde_json::from_str::<Value>(&body)
                .ok()?
                .get("text")?
                .as_str()
                .map(str::to_owned)
        }))
    }

    /// The newest message time for a chat, if it has any.
    pub fn last_message_at(&self, chat_id: &str) -> Result<Option<i64>, BotError> {
        let conn = self.lock()?;
        Ok(conn.query_row(
            "SELECT MAX(created_at) FROM bot_messages WHERE chat_id = ?1",
            params![chat_id],
            |row| row.get(0),
        )?)
    }

    /// The last `kind = 'turn'` message of a chat.
    pub fn last_turn_message(&self, chat_id: &str) -> Result<Option<BotMessage>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, seq, role, kind, body, created_at FROM bot_messages
                 WHERE chat_id = ?1 AND kind = 'turn' ORDER BY seq DESC LIMIT 1",
                params![chat_id],
                row_to_message,
            )
            .optional()?)
    }

    /// Store a new request row and return it as stored.
    pub fn create_request(&self, new: NewBotRequest) -> Result<BotRequestRecord, BotError> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO bot_requests (id, from_bot_id, from_chat_id, from_turn_id, to_bot_id,
                to_chat_id, purpose, text, depth, root_request_id, status, answer, error,
                created_at, updated_at, answered_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, ?12, ?12, NULL)",
            params![
                id,
                new.from_bot_id,
                new.from_chat_id,
                new.from_turn_id,
                new.to_bot_id,
                new.to_chat_id,
                new.purpose.as_str(),
                new.text,
                new.depth,
                new.root_request_id,
                new.status.as_str(),
                now,
            ],
        )?;
        conn.query_row(
            &format!("{REQUEST_COLUMNS_SELECT} WHERE id = ?1"),
            params![id],
            row_to_request,
        )
        .map_err(BotError::from)
    }

    pub fn request(&self, id: &str) -> Result<Option<BotRequestRecord>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                &format!("{REQUEST_COLUMNS_SELECT} WHERE id = ?1"),
                params![id],
                row_to_request,
            )
            .optional()?)
    }

    /// Queued requests to a chat, oldest first.
    pub fn queued_requests(&self, to_chat_id: &str) -> Result<Vec<BotRequestRecord>, BotError> {
        self.requests_where("to_chat_id = ?1 AND status = 'queued'", params![to_chat_id])
    }

    pub fn mark_request_running(&self, id: &str) -> Result<BotRequestRecord, BotError> {
        let now = now_ms();
        self.update_request(
            id,
            "UPDATE bot_requests SET status = 'running', updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )
    }

    pub fn mark_request_delivered(&self, id: &str) -> Result<BotRequestRecord, BotError> {
        let now = now_ms();
        self.update_request(
            id,
            "UPDATE bot_requests SET status = 'delivered', updated_at = ?2, answered_at = ?2
             WHERE id = ?1",
            params![id, now],
        )
    }

    pub fn mark_request_answered(
        &self,
        id: &str,
        answer: &str,
    ) -> Result<BotRequestRecord, BotError> {
        let now = now_ms();
        self.update_request(
            id,
            "UPDATE bot_requests SET status = 'answered', answer = ?2, updated_at = ?3,
                answered_at = ?3
             WHERE id = ?1",
            params![id, answer, now],
        )
    }

    pub fn mark_request_failed(&self, id: &str, error: &str) -> Result<BotRequestRecord, BotError> {
        let now = now_ms();
        self.update_request(
            id,
            "UPDATE bot_requests SET status = 'failed', error = ?2, updated_at = ?3,
                answered_at = ?3
             WHERE id = ?1",
            params![id, error, now],
        )
    }

    /// Fail every running request, returning the rows it changed, oldest first.
    pub fn mark_running_requests_failed(
        &self,
        error: &str,
    ) -> Result<Vec<BotRequestRecord>, BotError> {
        let now = now_ms();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        let ids: Vec<String> = {
            let mut statement = tx.prepare(
                "SELECT id FROM bot_requests WHERE status = 'running' ORDER BY created_at, rowid",
            )?;
            let rows = statement.query_map([], |row| row.get(0))?;
            let mut ids = Vec::new();
            for row in rows {
                ids.push(row?);
            }
            ids
        };
        for id in &ids {
            tx.execute(
                "UPDATE bot_requests SET status = 'failed', error = ?2, updated_at = ?3,
                    answered_at = ?3
                 WHERE id = ?1",
                params![id, error, now],
            )?;
        }
        let mut requests = Vec::new();
        for id in &ids {
            requests.push(tx.query_row(
                &format!("{REQUEST_COLUMNS_SELECT} WHERE id = ?1"),
                params![id],
                row_to_request,
            )?);
        }
        tx.commit()?;
        Ok(requests)
    }

    /// Every request sent to a bot, oldest first.
    pub fn requests_to(&self, bot_id: &str) -> Result<Vec<BotRequestRecord>, BotError> {
        self.requests_where("to_bot_id = ?1", params![bot_id])
    }

    /// Every request sent by a bot, oldest first.
    pub fn requests_from(&self, bot_id: &str) -> Result<Vec<BotRequestRecord>, BotError> {
        self.requests_where("from_bot_id = ?1", params![bot_id])
    }

    fn requests_where(
        &self,
        condition: &str,
        values: impl rusqlite::Params,
    ) -> Result<Vec<BotRequestRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(&format!(
            "{REQUEST_COLUMNS_SELECT} WHERE {condition} ORDER BY created_at, rowid"
        ))?;
        let rows = statement.query_map(values, row_to_request)?;
        let mut requests = Vec::new();
        for row in rows {
            requests.push(row?);
        }
        Ok(requests)
    }

    /// Apply one status update and return the row it changed.
    fn update_request(
        &self,
        id: &str,
        sql: &str,
        values: impl rusqlite::Params,
    ) -> Result<BotRequestRecord, BotError> {
        let conn = self.lock()?;
        if conn.execute(sql, values)? == 0 {
            return Err(BotError::not_found(format!("request {id} not found")));
        }
        conn.query_row(
            &format!("{REQUEST_COLUMNS_SELECT} WHERE id = ?1"),
            params![id],
            row_to_request,
        )
        .map_err(BotError::from)
    }

    pub fn add_item(
        &self,
        bot_id: &str,
        title: &str,
        description: &str,
        done_means: &str,
    ) -> Result<BotItem, BotError> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        {
            let mut conn = self.lock()?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let number: i64 = tx.query_row(
                "SELECT COALESCE(MAX(number), 0) + 1 FROM bot_items WHERE bot_id = ?1",
                params![bot_id],
                |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO bot_items (id, bot_id, number, title, description, done_means, status,
                    created_at, updated_at, closed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'planned', ?7, ?7, NULL)",
                params![id, bot_id, number, title, description, done_means, now],
            )?;
            tx.commit()?;
        }
        let number: i64 = {
            let conn = self.lock()?;
            conn.query_row(
                "SELECT number FROM bot_items WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )?
        };
        self.item(bot_id, number)?
            .ok_or_else(|| BotError::internal("the item row vanished after its insert"))
    }

    pub fn item(&self, bot_id: &str, number: i64) -> Result<Option<BotItem>, BotError> {
        let conn = self.lock()?;
        Ok(conn
            .query_row(
                "SELECT id, number, title, description, done_means, status, created_at,
                    updated_at, closed_at FROM bot_items WHERE bot_id = ?1 AND number = ?2",
                params![bot_id, number],
                row_to_item,
            )
            .optional()?)
    }

    /// Items in Home's order: Needs-you, In progress, Planned, Closed.
    pub fn items(&self, bot_id: &str, include_closed: bool) -> Result<Vec<BotItem>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, number, title, description, done_means, status, created_at,
                updated_at, closed_at FROM bot_items
             WHERE bot_id = ?1 AND (?2 OR status NOT IN ('done', 'cancelled'))
             ORDER BY CASE status WHEN 'needs_you' THEN 0 WHEN 'in_progress' THEN 1
                WHEN 'planned' THEN 2 WHEN 'waiting' THEN 3 ELSE 4 END, number",
        )?;
        let rows = statement.query_map(params![bot_id, include_closed], row_to_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    pub fn set_item_status(&self, item_id: &str, status: ItemStatus) -> Result<BotItem, BotError> {
        let now = now_ms();
        let conn = self.lock()?;
        let closed_at = status.is_closed().then_some(now);
        conn.execute(
            "UPDATE bot_items SET status = ?2, updated_at = ?3, closed_at = ?4 WHERE id = ?1",
            params![item_id, status.as_str(), now, closed_at],
        )?;
        conn.query_row(
            "SELECT id, number, title, description, done_means, status, created_at,
                updated_at, closed_at FROM bot_items WHERE id = ?1",
            params![item_id],
            row_to_item,
        )
        .map_err(BotError::from)
    }

    /// Record a write on an item without changing its status.
    pub fn touch_item(&self, item_id: &str) -> Result<BotItem, BotError> {
        let now = now_ms();
        let conn = self.lock()?;
        conn.execute(
            "UPDATE bot_items SET updated_at = ?2 WHERE id = ?1",
            params![item_id, now],
        )?;
        conn.query_row(
            "SELECT id, number, title, description, done_means, status, created_at,
                updated_at, closed_at FROM bot_items WHERE id = ?1",
            params![item_id],
            row_to_item,
        )
        .map_err(BotError::from)
    }

    pub fn append_item_event(
        &self,
        item_id: &str,
        kind: ItemEventKind,
        body: &str,
        author: Author,
    ) -> Result<BotItemEvent, BotError> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO bot_item_events (id, item_id, kind, body, author, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, item_id, kind.as_str(), body, author.as_str(), now],
        )?;
        Ok(BotItemEvent {
            id,
            item_id: item_id.to_owned(),
            kind,
            body: body.to_owned(),
            author,
            created_at: now,
        })
    }

    pub fn item_events(&self, item_id: &str) -> Result<Vec<BotItemEvent>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, item_id, kind, body, author, created_at FROM bot_item_events
             WHERE item_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map(params![item_id], |row| {
            Ok(BotItemEvent {
                id: row.get(0)?,
                item_id: row.get(1)?,
                kind: ItemEventKind::parse(&row.get::<_, String>(2)?)
                    .unwrap_or(ItemEventKind::Comment),
                body: row.get(3)?,
                author: Author::parse(&row.get::<_, String>(4)?).unwrap_or(Author::Bot),
                created_at: row.get(5)?,
            })
        })?;
        let mut events = Vec::new();
        for row in rows {
            events.push(row?);
        }
        Ok(events)
    }

    /// Open items with status `needs_you`.
    pub fn needs_you_count(&self, bot_id: &str) -> Result<u32, BotError> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_items WHERE bot_id = ?1 AND status = 'needs_you'",
            params![bot_id],
            |row| row.get(0),
        )?;
        Ok(count as u32)
    }

    /// The newest activity on a bot: a message, an item write, or the record
    /// itself.
    pub fn last_activity_at(&self, bot: &BotRecord) -> Result<i64, BotError> {
        let conn = self.lock()?;
        let messages: Option<i64> = conn.query_row(
            "SELECT MAX(m.created_at) FROM bot_messages m
             JOIN bot_chats c ON c.id = m.chat_id WHERE c.bot_id = ?1",
            params![bot.id],
            |row| row.get(0),
        )?;
        let items: Option<i64> = conn.query_row(
            "SELECT MAX(updated_at) FROM bot_items WHERE bot_id = ?1",
            params![bot.id],
            |row| row.get(0),
        )?;
        Ok(messages
            .into_iter()
            .chain(items)
            .chain(std::iter::once(bot.updated_at))
            .max()
            .unwrap_or(bot.updated_at))
    }

    /// On Unix, the database and its WAL side files stay private even though
    /// SQLite creates the side files itself.
    fn secure_side_files(&self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let base = self.path.as_os_str().to_os_string();
            for suffix in ["", "-wal", "-shm"] {
                let mut path = base.clone();
                path.push(suffix);
                let path = PathBuf::from(path);
                if path.exists() {
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        #[cfg(not(unix))]
        let _ = &self.path;
    }
}

const BOT_COLUMNS_SELECT: &str = "SELECT id, name, slug, agent_id, agent_label, agent_command,
    extra_args, permission, paused, home_path, chat_id, created_at, updated_at, model, effort
    FROM bots";

const REQUEST_COLUMNS_SELECT: &str = "SELECT id, from_bot_id, from_chat_id, from_turn_id,
    to_bot_id, to_chat_id, purpose, text, depth, root_request_id, status, answer, error,
    created_at, updated_at, answered_at FROM bot_requests";

fn legacy_permission(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::FullAccess => "auto",
        PermissionMode::ReadOnly => "read-only",
        _ => "ask",
    }
}

fn row_to_bot(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotRecord> {
    let extra_args: String = row.get(6)?;
    Ok(BotRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        agent_id: row.get(3)?,
        agent_label: row.get(4)?,
        agent_command: row.get(5)?,
        extra_args: serde_json::from_str(&extra_args).unwrap_or_default(),
        permission_mode: PermissionMode::parse(&row.get::<_, String>(7)?)
            .unwrap_or(PermissionMode::Ask),
        paused: row.get(8)?,
        home_path: row.get(9)?,
        chat_id: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        model: row.get(13)?,
        effort: row.get(14)?,
    })
}

fn row_to_chat(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotChatInfo> {
    Ok(BotChatInfo {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        title: row.get(2)?,
        kind: ChatKind::parse(&row.get::<_, String>(3)?).unwrap_or(ChatKind::Home),
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotMessage> {
    let body: String = row.get(4)?;
    Ok(BotMessage {
        id: row.get(0)?,
        seq: row.get(1)?,
        role: MessageRole::parse(&row.get::<_, String>(2)?).unwrap_or(MessageRole::System),
        kind: MessageKind::parse(&row.get::<_, String>(3)?).unwrap_or(MessageKind::Unknown),
        body: serde_json::from_str(&body).unwrap_or(Value::String(body)),
        created_at: row.get(5)?,
    })
}

fn row_to_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotRequestRecord> {
    Ok(BotRequestRecord {
        id: row.get(0)?,
        from_bot_id: row.get(1)?,
        from_chat_id: row.get(2)?,
        from_turn_id: row.get(3)?,
        to_bot_id: row.get(4)?,
        to_chat_id: row.get(5)?,
        purpose: BotRequestPurpose::parse(&row.get::<_, String>(6)?)
            .unwrap_or(BotRequestPurpose::Question),
        text: row.get(7)?,
        depth: row.get::<_, i64>(8)? as u32,
        root_request_id: row.get(9)?,
        status: BotRequestStatus::parse(&row.get::<_, String>(10)?)
            .unwrap_or(BotRequestStatus::Failed),
        answer: row.get(11)?,
        error: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        answered_at: row.get(15)?,
    })
}

fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotItem> {
    Ok(BotItem {
        id: row.get(0)?,
        number: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        done_means: row.get(4)?,
        status: ItemStatus::parse(&row.get::<_, String>(5)?).unwrap_or(ItemStatus::Planned),
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        closed_at: row.get(8)?,
    })
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

fn is_wal(conn: &Connection) -> Result<bool, BotError> {
    let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    Ok(mode.eq_ignore_ascii_case("wal"))
}

/// Put the database in WAL mode, retrying while another opener holds it.
fn enable_wal(conn: &Connection) -> Result<(), BotError> {
    let deadline = Instant::now() + Duration::from_millis(BUSY_TIMEOUT_MS);
    while !is_wal(conn)? {
        match conn.execute_batch("PRAGMA journal_mode = WAL;") {
            Ok(()) => {}
            Err(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(
                    failure.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(BotError::internal(format!("cannot enable WAL: {error}"))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{BotChanges, BotRecord, BotStore, NewBot, NewBotRequest};
    use crate::schema;
    use app_core::test_support::TempDir;
    use protocol::bot::{
        Author, BotRequestPurpose, BotRequestStatus, ItemEventKind, ItemStatus, MessageKind,
        MessageRole, PermissionMode,
    };
    use rusqlite::{params, Connection};
    use serde_json::json;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn new_bot(name: &str) -> NewBot {
        NewBot {
            name: name.into(),
            slug: name.to_lowercase(),
            agent_id: "claude".into(),
            agent_label: "Claude".into(),
            agent_command: "claude --acp".into(),
            extra_args: vec![],
            permission_mode: PermissionMode::Ask,
            model: None,
            effort: None,
            home_path: format!("/tmp/bots/{name}"),
            created_at: 0,
        }
    }

    fn new_request(from: &BotRecord, to: &BotRecord) -> NewBotRequest {
        NewBotRequest {
            from_bot_id: from.id.clone(),
            from_chat_id: from.chat_id.clone(),
            from_turn_id: "turn-1".into(),
            to_bot_id: to.id.clone(),
            to_chat_id: to.chat_id.clone(),
            purpose: BotRequestPurpose::Question,
            text: "how is it going?".into(),
            depth: 1,
            root_request_id: None,
            status: BotRequestStatus::Queued,
        }
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn recent_texts_skip_tool_calls_before_counting() {
        let temp = TempDir::new("bot-store-recent");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("scout")).unwrap();
        let chat = &bot.chat_id;
        store
            .append_message(
                chat,
                MessageRole::User,
                MessageKind::Text,
                &json!({"text": "hi"}),
            )
            .unwrap();
        store
            .append_message(
                chat,
                MessageRole::Assistant,
                MessageKind::Text,
                &json!({"text": "hello"}),
            )
            .unwrap();
        for _ in 0..12 {
            store
                .append_message(
                    chat,
                    MessageRole::Assistant,
                    MessageKind::ToolCall,
                    &json!({"title": "Read"}),
                )
                .unwrap();
        }
        store
            .append_message(
                chat,
                MessageRole::User,
                MessageKind::Text,
                &json!({"text": "next"}),
            )
            .unwrap();
        assert_eq!(
            store.recent_texts(chat, 10).unwrap(),
            vec!["hi", "hello", "next"]
        );
        assert_eq!(store.recent_texts(chat, 2).unwrap(), vec!["hello", "next"]);
        assert_eq!(
            store.last_assistant_text(chat).unwrap().as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn fresh_home_creates_a_private_database_and_wal() {
        let temp = TempDir::new("bot-store");
        let store = BotStore::open(temp.path()).unwrap();
        assert_eq!(store.path(), temp.path().join("bot.db"));
        #[cfg(unix)]
        {
            assert_eq!(mode(store.path()), 0o600);
            let bot = store.create_bot(new_bot("scout")).unwrap();
            assert_eq!(bot.name, "scout");
            assert_eq!(mode(store.path()), 0o600);
            assert_eq!(mode(&temp.path().join("bot.db-wal")), 0o600);
            assert_eq!(mode(&temp.path().join("bot.db-shm")), 0o600);
        }
        #[cfg(not(unix))]
        let _ = store.create_bot(new_bot("scout")).unwrap();
    }

    #[test]
    fn reopen_keeps_data_and_applies_no_migration() {
        let temp = TempDir::new("bot-store-reopen");
        let id = {
            let store = BotStore::open(temp.path()).unwrap();
            store.create_bot(new_bot("scout")).unwrap().id
        };
        let store = BotStore::open(temp.path()).unwrap();
        let bots = store.bots().unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].id, id);
        let version: i64 = store
            .lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, super::schema::MIGRATIONS.len() as i64);
    }

    #[test]
    fn migration_2_converts_phase_1_rows() {
        let temp = TempDir::new("bot-store-v1");
        let rows = [
            (
                "claude",
                "auto",
                "npx -y @zed-industries/claude-agent-acp",
                PermissionMode::FullAccess,
                "",
            ),
            (
                "devin",
                "ask",
                "DEVIN_PERMISSION_MODE=auto devin acp --model swe-2-flash-max",
                PermissionMode::AcceptEdits,
                "",
            ),
            (
                "codex",
                "read-only",
                "custom-codex",
                PermissionMode::ReadOnly,
                "custom-codex",
            ),
        ];
        {
            let conn = Connection::open(temp.path().join("bot.db")).unwrap();
            conn.execute_batch(schema::MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            for (id, mode, command, _, _) in rows {
                conn.execute(
                    "INSERT INTO bots (id, name, slug, agent_id, agent_label, agent_command,
                        permission_mode, home_path, chat_id, created_at, updated_at)
                     VALUES (?1, ?1, ?1, ?1, ?1, ?2, ?3, '', ?1, 0, 0)",
                    params![id, command, mode],
                )
                .unwrap();
            }
        }
        let store = BotStore::open(temp.path()).unwrap();
        for (id, _, _, mode, command) in rows {
            let bot = store.bot(id).unwrap().unwrap();
            assert_eq!(bot.permission_mode, mode, "{id}");
            assert_eq!(bot.agent_command, command, "{id}");
        }
    }

    #[test]
    fn model_and_effort_round_trip_and_clear() {
        let temp = TempDir::new("bot-store-config");
        let store = BotStore::open(temp.path()).unwrap();
        let mut new = new_bot("Scout");
        new.model = Some("fast".into());
        new.effort = Some("high".into());
        let bot = store.create_bot(new).unwrap();
        assert_eq!(bot.info().model.as_deref(), Some("fast"));
        assert_eq!(bot.info().effort.as_deref(), Some("high"));
        store
            .update_bot(
                &bot.id,
                BotChanges {
                    model: Some(String::new()),
                    effort: Some(String::new()),
                    ..BotChanges::default()
                },
            )
            .unwrap();
        let stored = store.bot(&bot.id).unwrap().unwrap();
        assert_eq!((stored.model, stored.effort), (None, None));
    }

    #[test]
    fn permission_mode_column_keeps_its_check() {
        let temp = TempDir::new("bot-store-permission");
        let store = BotStore::open(temp.path()).unwrap();
        let mut new = new_bot("Scout");
        new.permission_mode = PermissionMode::FullAccess;
        let bot = store.create_bot(new).unwrap();
        let conn = store.lock().unwrap();
        let legacy: String = conn
            .query_row(
                "SELECT permission_mode FROM bots WHERE id = ?1",
                [&bot.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(legacy, "auto");
        assert!(conn
            .execute(
                "UPDATE bots SET permission_mode = 'full-access' WHERE id = ?1",
                [&bot.id],
            )
            .is_err());
    }

    #[test]
    fn bot_and_home_chat_round_trip() {
        let temp = TempDir::new("bot-store-round");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("Scout")).unwrap();
        assert_eq!(bot.agent_command, "claude --acp");
        assert_eq!(store.bot_by_name("scout").unwrap().unwrap().id, bot.id);
        let chat = store.home_chat(&bot.id).unwrap().unwrap();
        assert_eq!(chat.id, bot.chat_id);
        assert_eq!(chat.title, "Home");
        assert_eq!(chat.kind, protocol::bot::ChatKind::Home);
        assert_eq!(store.chat(&chat.id).unwrap().unwrap().id, chat.id);
    }

    #[test]
    fn message_sequence_is_per_chat_and_pages_backwards() {
        let temp = TempDir::new("bot-store-messages");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("scout")).unwrap();
        for index in 0..3 {
            store
                .append_message(
                    &bot.chat_id,
                    MessageRole::User,
                    MessageKind::Text,
                    &json!({ "text": format!("m{index}") }),
                )
                .unwrap();
        }
        let (page, more) = store.messages(&bot.chat_id, None, 2).unwrap();
        assert_eq!(page.len(), 2);
        assert!(more);
        assert_eq!(page[1].seq, 3);
        let (older, more) = store.messages(&bot.chat_id, Some(page[0].seq), 2).unwrap();
        assert_eq!(older.len(), 1);
        assert!(!more);
        assert_eq!(older[0].seq, 1);
        assert!(store.last_message_at(&bot.chat_id).unwrap().is_some());
    }

    #[test]
    fn message_pages_stop_at_the_byte_budget_and_keep_paging() {
        let temp = TempDir::new("bot-store-page-bytes");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("scout")).unwrap();
        let large = "x".repeat(200 * 1024);
        for index in 0..4 {
            store
                .append_message(
                    &bot.chat_id,
                    MessageRole::User,
                    MessageKind::Text,
                    &json!({ "text": format!("{index}{large}") }),
                )
                .unwrap();
        }
        let (page, more) = store.messages(&bot.chat_id, None, 500).unwrap();
        assert_eq!(page.len(), 2);
        assert!(more);
        assert_eq!(page[1].seq, 4);
        let (older, more) = store
            .messages(&bot.chat_id, Some(page[0].seq), 500)
            .unwrap();
        assert_eq!(older.len(), 2);
        assert!(!more);
        assert_eq!(older[0].seq, 1);
    }

    #[test]
    fn item_numbers_are_per_bot_and_events_append() {
        let temp = TempDir::new("bot-store-items");
        let store = BotStore::open(temp.path()).unwrap();
        let first = store.create_bot(new_bot("one")).unwrap();
        let second = store.create_bot(new_bot("two")).unwrap();
        let a = store.add_item(&first.id, "a", "", "").unwrap();
        let b = store.add_item(&first.id, "b", "", "").unwrap();
        let c = store.add_item(&second.id, "c", "", "").unwrap();
        assert_eq!((a.number, b.number, c.number), (1, 2, 1));
        let event = store
            .append_item_event(&a.id, ItemEventKind::Comment, "hi", Author::Owner)
            .unwrap();
        assert_eq!(event.item_id, a.id);
        assert_eq!(store.item_events(&a.id).unwrap().len(), 1);
        let closed = store.set_item_status(&a.id, ItemStatus::Done).unwrap();
        assert!(closed.closed_at.is_some());
        let reopened = store
            .set_item_status(&a.id, ItemStatus::InProgress)
            .unwrap();
        assert!(reopened.closed_at.is_none());
        assert_eq!(store.items(&first.id, false).unwrap().len(), 2);
        assert_eq!(store.needs_you_count(&first.id).unwrap(), 0);
    }

    #[test]
    fn deleting_a_bot_cascades_to_its_chats_messages_items_and_events() {
        let temp = TempDir::new("bot-store-cascade");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("scout")).unwrap();
        let item = store.add_item(&bot.id, "a", "", "").unwrap();
        store
            .append_item_event(&item.id, ItemEventKind::Comment, "hi", Author::Bot)
            .unwrap();
        store
            .append_message(
                &bot.chat_id,
                MessageRole::Assistant,
                MessageKind::Text,
                &json!({ "text": "hi" }),
            )
            .unwrap();
        assert!(store.delete_bot(&bot.id).unwrap());
        assert!(store.chats().unwrap().is_empty());
        assert!(store.messages(&bot.chat_id, None, 10).unwrap().0.is_empty());
        assert!(store.items(&bot.id, true).unwrap().is_empty());
        assert!(store.item_events(&item.id).unwrap().is_empty());
    }

    #[test]
    fn update_changes_only_the_given_fields() {
        let temp = TempDir::new("bot-store-update");
        let store = BotStore::open(temp.path()).unwrap();
        let bot = store.create_bot(new_bot("scout")).unwrap();
        let updated = store
            .update_bot(
                &bot.id,
                BotChanges {
                    name: Some("Scout 2".into()),
                    paused: Some(true),
                    permission_mode: Some(PermissionMode::ReadOnly),
                    ..BotChanges::default()
                },
            )
            .unwrap();
        assert_eq!(updated.name, "Scout 2");
        assert!(updated.paused);
        assert_eq!(updated.permission_mode, PermissionMode::ReadOnly);
        assert_eq!(updated.agent_command, "claude --acp");
    }

    #[test]
    fn hidden_bots_stay_out_of_lists_and_counts_but_not_by_id() {
        let temp = TempDir::new("bot-store-hidden");
        let (visible, hidden) = {
            let store = BotStore::open(temp.path()).unwrap();
            let visible = store.create_bot(new_bot("scout")).unwrap();
            let hidden = store.insert_hidden_bot(new_bot("worker")).unwrap();
            let ids: Vec<String> = store.bots().unwrap().into_iter().map(|b| b.id).collect();
            assert_eq!(ids, vec![visible.id.clone()]);
            assert_eq!(store.chats().unwrap().len(), 1);
            assert!(store.bot_by_name("worker").unwrap().is_none());
            assert_eq!(store.bot(&hidden.id).unwrap().unwrap().name, "worker");
            (visible, hidden)
        };
        let store = BotStore::open(temp.path()).unwrap();
        let ids: Vec<String> = store.bots().unwrap().into_iter().map(|b| b.id).collect();
        assert_eq!(ids, vec![visible.id.clone()]);
        assert!(store.bot(&hidden.id).unwrap().is_some());
        assert!(store.delete_bot(&hidden.id).unwrap());
        assert!(store.bot(&hidden.id).unwrap().is_none());
    }

    #[test]
    fn malformed_database_keeps_the_open_error() {
        let temp = TempDir::new("bot-store-broken");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("bot.db"), b"not a database").unwrap();
        let error = match BotStore::open(&home) {
            Ok(_) => panic!("a malformed database must not open"),
            Err(error) => error,
        };
        assert!(error.message.contains("bot database"));
        assert_eq!(error.code, protocol::message::ErrorCode::Internal);
    }

    #[test]
    fn a_directory_at_bot_db_fails_to_open() {
        let temp = TempDir::new("bot-store-dir");
        let home = temp.path().join("home");
        std::fs::create_dir_all(home.join("bot.db")).unwrap();
        assert!(BotStore::open(&home).is_err());
    }

    #[test]
    fn a_request_round_trips_every_field() {
        let temp = TempDir::new("bot-store-request-round");
        let store = BotStore::open(temp.path()).unwrap();
        let from = store.create_bot(new_bot("from")).unwrap();
        let to = store.create_bot(new_bot("to")).unwrap();
        let root = store.create_request(new_request(&from, &to)).unwrap();
        let mut new = new_request(&from, &to);
        new.purpose = BotRequestPurpose::Handoff;
        new.text = "take over".into();
        new.depth = 2;
        new.root_request_id = Some(root.id.clone());
        let created = store.create_request(new).unwrap();
        let stored = store.request(&created.id).unwrap().unwrap();
        assert_eq!(stored, created);
        assert_eq!(stored.from_bot_id, from.id);
        assert_eq!(stored.from_chat_id, from.chat_id);
        assert_eq!(stored.from_turn_id, "turn-1");
        assert_eq!(stored.to_bot_id, to.id);
        assert_eq!(stored.to_chat_id, to.chat_id);
        assert_eq!(stored.purpose, BotRequestPurpose::Handoff);
        assert_eq!(stored.text, "take over");
        assert_eq!(stored.depth, 2);
        assert_eq!(stored.root_request_id.as_deref(), Some(root.id.as_str()));
        assert_eq!(stored.status, BotRequestStatus::Queued);
        assert_eq!(
            (stored.answer, stored.error, stored.answered_at),
            (None, None, None)
        );
        assert!(stored.created_at > 0);
        assert_eq!(stored.created_at, stored.updated_at);
    }

    #[test]
    fn queued_requests_come_back_oldest_first() {
        let temp = TempDir::new("bot-store-request-queue");
        let store = BotStore::open(temp.path()).unwrap();
        let from = store.create_bot(new_bot("from")).unwrap();
        let to = store.create_bot(new_bot("to")).unwrap();
        let mut ids = Vec::new();
        for index in 0..3 {
            let mut new = new_request(&from, &to);
            new.text = format!("q{index}");
            ids.push(store.create_request(new).unwrap().id);
        }
        let mut running = new_request(&from, &to);
        running.status = BotRequestStatus::Running;
        store.create_request(running).unwrap();
        let queued: Vec<String> = store
            .queued_requests(&to.chat_id)
            .unwrap()
            .into_iter()
            .map(|request| request.id)
            .collect();
        assert_eq!(queued, ids);
    }

    #[test]
    fn request_status_transitions_are_stored() {
        let temp = TempDir::new("bot-store-request-status");
        let store = BotStore::open(temp.path()).unwrap();
        let from = store.create_bot(new_bot("from")).unwrap();
        let to = store.create_bot(new_bot("to")).unwrap();
        let first = store.create_request(new_request(&from, &to)).unwrap();
        let running = store.mark_request_running(&first.id).unwrap();
        assert_eq!(running.status, BotRequestStatus::Running);
        let answered = store.mark_request_answered(&first.id, "fine").unwrap();
        assert_eq!(answered.status, BotRequestStatus::Answered);
        assert_eq!(answered.answer.as_deref(), Some("fine"));
        assert!(answered.answered_at.is_some());
        let second = store.create_request(new_request(&from, &to)).unwrap();
        let failed = store.mark_request_failed(&second.id, "boom").unwrap();
        assert_eq!(failed.status, BotRequestStatus::Failed);
        assert_eq!(failed.error.as_deref(), Some("boom"));
        assert!(failed.answered_at.is_some());
        let third = store.create_request(new_request(&from, &to)).unwrap();
        let delivered = store.mark_request_delivered(&third.id).unwrap();
        assert_eq!(delivered.status, BotRequestStatus::Delivered);
        assert!(delivered.answered_at.is_some());
        let error = store.mark_request_answered("missing", "x").unwrap_err();
        assert_eq!(error.code, protocol::message::ErrorCode::NotFound);
        assert!(error.message.contains("request missing not found"));
    }

    #[test]
    fn running_requests_fail_together() {
        let temp = TempDir::new("bot-store-request-restart");
        let store = BotStore::open(temp.path()).unwrap();
        let from = store.create_bot(new_bot("from")).unwrap();
        let to = store.create_bot(new_bot("to")).unwrap();
        let mut new = new_request(&from, &to);
        new.status = BotRequestStatus::Running;
        let first = store.create_request(new).unwrap();
        let mut new = new_request(&from, &to);
        new.status = BotRequestStatus::Running;
        let second = store.create_request(new).unwrap();
        let queued = store.create_request(new_request(&from, &to)).unwrap();
        let failed = store.mark_running_requests_failed("restart").unwrap();
        let ids: Vec<String> = failed.iter().map(|request| request.id.clone()).collect();
        assert_eq!(ids, vec![first.id.clone(), second.id.clone()]);
        assert!(failed
            .iter()
            .all(|request| request.status == BotRequestStatus::Failed));
        assert!(failed
            .iter()
            .all(|request| request.error.as_deref() == Some("restart")));
        let unchanged = store.request(&queued.id).unwrap().unwrap();
        assert_eq!(unchanged.status, BotRequestStatus::Queued);
        assert_eq!(unchanged.error, None);
    }

    #[test]
    fn deleting_a_bot_removes_its_requests() {
        let temp = TempDir::new("bot-store-request-cascade");
        let store = BotStore::open(temp.path()).unwrap();
        let a = store.create_bot(new_bot("a")).unwrap();
        let b = store.create_bot(new_bot("b")).unwrap();
        store.create_request(new_request(&a, &b)).unwrap();
        store.create_request(new_request(&b, &a)).unwrap();
        assert_eq!(store.requests_to(&b.id).unwrap().len(), 1);
        assert_eq!(store.requests_from(&b.id).unwrap().len(), 1);
        assert!(store.delete_bot(&a.id).unwrap());
        assert!(store.requests_to(&b.id).unwrap().is_empty());
        assert!(store.requests_from(&b.id).unwrap().is_empty());
    }

    #[test]
    fn migration_3_keeps_phase_1_data() {
        let temp = TempDir::new("bot-store-v2");
        {
            let conn = Connection::open(temp.path().join("bot.db")).unwrap();
            conn.execute_batch(schema::MIGRATIONS[0]).unwrap();
            conn.execute_batch(schema::MIGRATIONS[1]).unwrap();
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute(
                "INSERT INTO bots (id, name, slug, agent_id, agent_label, agent_command,
                    permission_mode, home_path, chat_id, created_at, updated_at)
                 VALUES ('bot', 'bot', 'bot', 'claude', 'Claude', '', 'ask', '', 'chat', 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_chats (id, bot_id, title, kind, created_at, updated_at)
                 VALUES ('chat', 'bot', 'Home', 'home', 1, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bot_messages (id, chat_id, seq, role, kind, body, created_at)
                 VALUES ('message', 'chat', 1, 'user', 'text', '{\"text\":\"hello\"}', 1)",
                [],
            )
            .unwrap();
        }
        let store = BotStore::open(temp.path()).unwrap();
        let version: i64 = store
            .lock()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, super::schema::MIGRATIONS.len() as i64);
        let bot = store.bot("bot").unwrap().unwrap();
        assert_eq!(bot.chat_id, "chat");
        let (messages, _) = store.messages("chat", None, 10).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].body, json!({ "text": "hello" }));
        assert!(store.requests_to(&bot.id).unwrap().is_empty());
    }
}
