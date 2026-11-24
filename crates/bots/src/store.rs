//! The daemon-owned `bot.db`: bots, their chats and message journal, items,
//! and the item event log.

use crate::error::BotError;
use crate::schema;
use protocol::bot::{
    Author, BotChatInfo, BotInfo, BotItem, BotItemEvent, BotMessage, ChatKind, ItemEventKind,
    ItemStatus, MessageKind, MessageRole, PermissionMode,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long SQLite waits for a concurrent writer before returning SQLITE_BUSY.
const BUSY_TIMEOUT_MS: u64 = 5_000;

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
    pub paused: Option<bool>,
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

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, BotError> {
        self.conn
            .lock()
            .map_err(|_| BotError::internal("the bot database lock is poisoned"))
    }

    /// Create a bot and its Home chat in one transaction.
    pub fn create_bot(&self, new: NewBot) -> Result<BotRecord, BotError> {
        let id = uuid::Uuid::new_v4().to_string();
        let chat_id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        let created_at = if new.created_at == 0 {
            now
        } else {
            new.created_at
        };
        {
            let mut conn = self.lock()?;
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO bots (id, name, slug, agent_id, agent_label, agent_command,
                    extra_args, permission_mode, paused, home_path, chat_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?11)",
                params![
                    id,
                    new.name,
                    new.slug,
                    new.agent_id,
                    new.agent_label,
                    new.agent_command,
                    serde_json::to_string(&new.extra_args).unwrap_or_else(|_| "[]".into()),
                    new.permission_mode.as_str(),
                    new.home_path,
                    chat_id,
                    created_at,
                ],
            )?;
            tx.execute(
                "INSERT INTO bot_chats (id, bot_id, title, kind, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'home', ?4, ?4)",
                params![chat_id, id, "Home", created_at],
            )?;
            tx.commit()?;
        }
        self.secure_side_files();
        self.bot(&id)?
            .ok_or_else(|| BotError::internal("the bot row vanished after its insert"))
    }

    pub fn bots(&self) -> Result<Vec<BotRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(BOT_COLUMNS_SELECT)?;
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
                &format!("{BOT_COLUMNS_SELECT} WHERE name = ?1 COLLATE NOCASE"),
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
        if let Some(paused) = changes.paused {
            record.paused = paused;
        }
        record.updated_at = now_ms();
        {
            let conn = self.lock()?;
            conn.execute(
                "UPDATE bots SET name = ?2, agent_id = ?3, agent_label = ?4, agent_command = ?5,
                    extra_args = ?6, permission_mode = ?7, paused = ?8, updated_at = ?9
                 WHERE id = ?1",
                params![
                    id,
                    record.name,
                    record.agent_id,
                    record.agent_label,
                    record.agent_command,
                    serde_json::to_string(&record.extra_args).unwrap_or_else(|_| "[]".into()),
                    record.permission_mode.as_str(),
                    record.paused,
                    record.updated_at,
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
            "SELECT id, bot_id, title, kind, created_at, updated_at FROM bot_chats ORDER BY created_at",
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
        for row in rows {
            messages.push(row?);
        }
        let has_more = messages.len() as i64 > limit;
        messages.truncate(limit as usize);
        messages.reverse();
        Ok((messages, has_more))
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
    extra_args, permission_mode, paused, home_path, chat_id, created_at, updated_at FROM bots";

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

fn now_ms() -> i64 {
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
    use super::{BotChanges, BotStore, NewBot};
    use app_core::test_support::TempDir;
    use protocol::bot::{
        Author, ItemEventKind, ItemStatus, MessageKind, MessageRole, PermissionMode,
    };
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
            home_path: format!("/tmp/bots/{name}"),
            created_at: 0,
        }
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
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
        assert_eq!(version, 1);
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
}
