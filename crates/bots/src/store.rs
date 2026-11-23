//! The daemon-owned `bot.db`: bots, chats, messages, items, and item events.

use crate::error::BotError;
use crate::schema;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BUSY_TIMEOUT_MS: u64 = 5_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BotRecord {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub agent_id: String,
    pub agent_label: String,
    pub agent_command: String,
    pub extra_args: Vec<String>,
    pub permission_mode: String,
    pub paused: bool,
    pub home_path: String,
    pub chat_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatRecord {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub kind: String,
    pub acp_session_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MessageRecord {
    pub id: String,
    pub chat_id: String,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    pub body: Value,
    pub created_at: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemRecord {
    pub id: String,
    pub bot_id: String,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub done_means: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub closed_at: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemEventRecord {
    pub id: String,
    pub item_id: String,
    pub kind: String,
    pub body: String,
    pub author: String,
    pub created_at: i64,
}

pub struct BotStore {
    conn: Mutex<Connection>,
    #[allow(dead_code)]
    path: PathBuf,
}

impl BotStore {
    /// Open `path`, creating the parent 0700 and the database 0600 on Unix.
    pub fn open(path: &Path) -> Result<Self, BotError> {
        if let Some(parent) = path.parent() {
            app_core::platform::create_private_dir(parent)?;
        }
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(false);
        app_core::platform::open_private(&mut options, path)?;
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        enable_wal(&conn)?;
        schema::migrate(&mut conn)?;
        harden_sidecars(path);
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, BotError> {
        self.conn
            .lock()
            .map_err(|_| BotError::internal("bot.db lock is poisoned"))
    }

    pub fn bots(&self) -> Result<Vec<BotRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, name, slug, agent_id, agent_label, agent_command, extra_args,
                    permission_mode, paused, home_path, chat_id, created_at, updated_at
             FROM bots ORDER BY created_at, name",
        )?;
        let rows = statement.query_map([], bot_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn bot(&self, id: &str) -> Result<Option<BotRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, slug, agent_id, agent_label, agent_command, extra_args,
                    permission_mode, paused, home_path, chat_id, created_at, updated_at
             FROM bots WHERE id = ?1",
            [id],
            bot_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn bot_by_name(&self, name: &str) -> Result<Option<BotRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, slug, agent_id, agent_label, agent_command, extra_args,
                    permission_mode, paused, home_path, chat_id, created_at, updated_at
             FROM bots WHERE name = ?1 COLLATE NOCASE",
            [name],
            bot_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    /// Insert the bot and its Home chat in one transaction.
    pub fn create_bot(&self, bot: &BotRecord, chat_title: &str) -> Result<(), BotError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO bots (id, name, slug, agent_id, agent_label, agent_command, extra_args,
                               permission_mode, paused, home_path, chat_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                bot.id,
                bot.name,
                bot.slug,
                bot.agent_id,
                bot.agent_label,
                bot.agent_command,
                serde_json::to_string(&bot.extra_args).unwrap_or_else(|_| "[]".into()),
                bot.permission_mode,
                bot.paused as i64,
                bot.home_path,
                bot.chat_id,
                bot.created_at,
                bot.updated_at,
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_chats (id, bot_id, title, kind, acp_session_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'home', NULL, ?4, ?5)",
            params![bot.chat_id, bot.id, chat_title, bot.created_at, bot.updated_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_bot(&self, bot: &BotRecord) -> Result<(), BotError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE bots SET name = ?2, agent_id = ?3, agent_label = ?4, agent_command = ?5,
                             extra_args = ?6, permission_mode = ?7, paused = ?8, updated_at = ?9
             WHERE id = ?1",
            params![
                bot.id,
                bot.name,
                bot.agent_id,
                bot.agent_label,
                bot.agent_command,
                serde_json::to_string(&bot.extra_args).unwrap_or_else(|_| "[]".into()),
                bot.permission_mode,
                bot.paused as i64,
                bot.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Delete the bot; foreign keys cascade to its chats, messages, items, and events.
    pub fn delete_bot(&self, id: &str) -> Result<bool, BotError> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM bots WHERE id = ?1", [id])? > 0)
    }

    pub fn home_chat(&self, bot_id: &str) -> Result<Option<ChatRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, bot_id, title, kind, acp_session_id, created_at, updated_at
             FROM bot_chats WHERE bot_id = ?1 AND kind = 'home'",
            [bot_id],
            chat_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn chat(&self, chat_id: &str) -> Result<Option<ChatRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, bot_id, title, kind, acp_session_id, created_at, updated_at
             FROM bot_chats WHERE id = ?1",
            [chat_id],
            chat_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn set_acp_session(&self, chat_id: &str, session_id: Option<&str>) -> Result<(), BotError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE bot_chats SET acp_session_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![chat_id, session_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn append_message(
        &self,
        chat_id: &str,
        role: &str,
        kind: &str,
        body: &Value,
    ) -> Result<MessageRecord, BotError> {
        self.append_message_with_id(chat_id, &uuid::Uuid::new_v4().to_string(), role, kind, body)
    }

    pub fn append_message_with_id(
        &self,
        chat_id: &str,
        id: &str,
        role: &str,
        kind: &str,
        body: &Value,
    ) -> Result<MessageRecord, BotError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM bot_messages WHERE chat_id = ?1",
            [chat_id],
            |row| row.get(0),
        )?;
        let created_at = now_ms();
        let body_text = serde_json::to_string(body)
            .map_err(|error| BotError::internal(format!("cannot encode a bot message: {error}")))?;
        tx.execute(
            "INSERT INTO bot_messages (id, chat_id, seq, role, kind, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, chat_id, seq, role, kind, body_text, created_at],
        )?;
        tx.execute(
            "UPDATE bot_chats SET updated_at = ?2 WHERE id = ?1",
            params![chat_id, created_at],
        )?;
        tx.commit()?;
        Ok(MessageRecord {
            id: id.to_owned(),
            chat_id: chat_id.to_owned(),
            seq,
            role: role.to_owned(),
            kind: kind.to_owned(),
            body: body.clone(),
            created_at,
        })
    }

    pub fn update_message_body(
        &self,
        chat_id: &str,
        id: &str,
        body: &Value,
    ) -> Result<(), BotError> {
        let conn = self.lock()?;
        let body_text = serde_json::to_string(body)
            .map_err(|error| BotError::internal(format!("cannot encode a bot message: {error}")))?;
        conn.execute(
            "UPDATE bot_messages SET body = ?3 WHERE chat_id = ?1 AND id = ?2",
            params![chat_id, id, body_text],
        )?;
        Ok(())
    }

    /// Newest `limit` messages, oldest first. `before_seq` pages backwards.
    pub fn messages(
        &self,
        chat_id: &str,
        before_seq: Option<i64>,
        limit: usize,
    ) -> Result<Vec<MessageRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, chat_id, seq, role, kind, body, created_at
             FROM bot_messages
             WHERE chat_id = ?1 AND (?2 IS NULL OR seq < ?2)
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![chat_id, before_seq, limit as i64], message_row)?;
        let mut messages = rows.collect::<Result<Vec<_>, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// The newest text messages, for a new ACP session's rehydration context.
    pub fn last_text_messages(
        &self,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<MessageRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, chat_id, seq, role, kind, body, created_at
             FROM bot_messages
             WHERE chat_id = ?1 AND kind = 'text' AND role IN ('user','assistant')
             ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = statement.query_map(params![chat_id, limit as i64], message_row)?;
        let mut messages = rows.collect::<Result<Vec<_>, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    pub fn latest_turn(&self, chat_id: &str) -> Result<Option<MessageRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, chat_id, seq, role, kind, body, created_at
             FROM bot_messages WHERE chat_id = ?1 AND kind = 'turn'
             ORDER BY seq DESC LIMIT 1",
            [chat_id],
            message_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn items(&self, bot_id: &str, include_closed: bool) -> Result<Vec<ItemRecord>, BotError> {
        let conn = self.lock()?;
        let sql = if include_closed {
            "SELECT id, bot_id, number, title, description, done_means, status,
                    created_at, updated_at, closed_at
             FROM bot_items WHERE bot_id = ?1 ORDER BY number"
        } else {
            "SELECT id, bot_id, number, title, description, done_means, status,
                    created_at, updated_at, closed_at
             FROM bot_items WHERE bot_id = ?1 AND status NOT IN ('done','cancelled')
             ORDER BY number"
        };
        let mut statement = conn.prepare(sql)?;
        let rows = statement.query_map([bot_id], item_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn item(&self, bot_id: &str, number: i64) -> Result<Option<ItemRecord>, BotError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, bot_id, number, title, description, done_means, status,
                    created_at, updated_at, closed_at
             FROM bot_items WHERE bot_id = ?1 AND number = ?2",
            params![bot_id, number],
            item_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn add_item(
        &self,
        bot_id: &str,
        title: &str,
        description: &str,
        done_means: &str,
    ) -> Result<ItemRecord, BotError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let number: i64 = tx.query_row(
            "SELECT COALESCE(MAX(number), 0) + 1 FROM bot_items WHERE bot_id = ?1",
            [bot_id],
            |row| row.get(0),
        )?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        tx.execute(
            "INSERT INTO bot_items (id, bot_id, number, title, description, done_means, status,
                                    created_at, updated_at, closed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'planned', ?7, ?7, NULL)",
            params![id, bot_id, number, title, description, done_means, now],
        )?;
        tx.commit()?;
        Ok(ItemRecord {
            id,
            bot_id: bot_id.to_owned(),
            number,
            title: title.to_owned(),
            description: description.to_owned(),
            done_means: done_means.to_owned(),
            status: "planned".into(),
            created_at: now,
            updated_at: now,
            closed_at: None,
        })
    }

    /// Set a status and append a `status` event, in one transaction.
    pub fn set_item_status(
        &self,
        bot_id: &str,
        number: i64,
        status: &str,
        author: &str,
    ) -> Result<ItemRecord, BotError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: Option<(String, String)> = tx
            .query_row(
                "SELECT id, status FROM bot_items WHERE bot_id = ?1 AND number = ?2",
                params![bot_id, number],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((item_id, old_status)) = current else {
            return Err(BotError::not_found(format!("item {number} was not found")));
        };
        let now = now_ms();
        let closed_at = if status == "done" || status == "cancelled" {
            Some(now)
        } else {
            None
        };
        tx.execute(
            "UPDATE bot_items SET status = ?2, updated_at = ?3, closed_at = ?4 WHERE id = ?1",
            params![item_id, status, now, closed_at],
        )?;
        tx.execute(
            "INSERT INTO bot_item_events (id, item_id, kind, body, author, created_at)
             VALUES (?1, ?2, 'status', ?3, ?4, ?5)",
            params![
                uuid::Uuid::new_v4().to_string(),
                item_id,
                format!("{old_status} -> {status}"),
                author,
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.item(bot_id, number)?
            .ok_or_else(|| BotError::not_found(format!("item {number} was not found")))
    }

    pub fn add_item_event(
        &self,
        item_id: &str,
        kind: &str,
        body: &str,
        author: &str,
    ) -> Result<ItemEventRecord, BotError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        tx.execute(
            "INSERT INTO bot_item_events (id, item_id, kind, body, author, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, item_id, kind, body, author, now],
        )?;
        tx.execute(
            "UPDATE bot_items SET updated_at = ?2 WHERE id = ?1",
            params![item_id, now],
        )?;
        tx.commit()?;
        Ok(ItemEventRecord {
            id,
            item_id: item_id.to_owned(),
            kind: kind.to_owned(),
            body: body.to_owned(),
            author: author.to_owned(),
            created_at: now,
        })
    }

    pub fn item_events(&self, item_id: &str) -> Result<Vec<ItemEventRecord>, BotError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT id, item_id, kind, body, author, created_at
             FROM bot_item_events WHERE item_id = ?1 ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map([item_id], item_event_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn needs_you_count(&self, bot_id: &str) -> Result<u32, BotError> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_items WHERE bot_id = ?1 AND status = 'needs_you'",
            [bot_id],
            |row| row.get(0),
        )?;
        Ok(count as u32)
    }
}

fn enable_wal(conn: &Connection) -> Result<(), BotError> {
    let deadline = Instant::now() + Duration::from_millis(BUSY_TIMEOUT_MS);
    loop {
        let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        if mode.eq_ignore_ascii_case("wal") {
            return Ok(());
        }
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
            Err(error) => {
                return Err(BotError::storage(format!(
                    "cannot enable bot.db WAL mode: {error}"
                )));
            }
        }
    }
}

/// The WAL and SHM files hold bot data too; keep them owner-only on Unix.
fn harden_sidecars(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", path.display()));
            if sidecar.exists() {
                let _ = fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or_default()
}

fn bot_row(row: &Row<'_>) -> rusqlite::Result<BotRecord> {
    let extra_args: String = row.get(6)?;
    Ok(BotRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        slug: row.get(2)?,
        agent_id: row.get(3)?,
        agent_label: row.get(4)?,
        agent_command: row.get(5)?,
        extra_args: serde_json::from_str(&extra_args).unwrap_or_default(),
        permission_mode: row.get(7)?,
        paused: row.get::<_, i64>(8)? != 0,
        home_path: row.get(9)?,
        chat_id: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn chat_row(row: &Row<'_>) -> rusqlite::Result<ChatRecord> {
    Ok(ChatRecord {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        title: row.get(2)?,
        kind: row.get(3)?,
        acp_session_id: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

fn message_row(row: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    let body: String = row.get(5)?;
    Ok(MessageRecord {
        id: row.get(0)?,
        chat_id: row.get(1)?,
        seq: row.get(2)?,
        role: row.get(3)?,
        kind: row.get(4)?,
        body: serde_json::from_str(&body).unwrap_or(Value::Null),
        created_at: row.get(6)?,
    })
}

fn item_row(row: &Row<'_>) -> rusqlite::Result<ItemRecord> {
    Ok(ItemRecord {
        id: row.get(0)?,
        bot_id: row.get(1)?,
        number: row.get(2)?,
        title: row.get(3)?,
        description: row.get(4)?,
        done_means: row.get(5)?,
        status: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        closed_at: row.get(9)?,
    })
}

fn item_event_row(row: &Row<'_>) -> rusqlite::Result<ItemEventRecord> {
    Ok(ItemEventRecord {
        id: row.get(0)?,
        item_id: row.get(1)?,
        kind: row.get(2)?,
        body: row.get(3)?,
        author: row.get(4)?,
        created_at: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "goko-bots-{tag}-{}-{}",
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

    fn bot(id: &str, name: &str) -> BotRecord {
        BotRecord {
            id: id.into(),
            name: name.into(),
            slug: crate::home::slugify(name),
            agent_id: "claude".into(),
            agent_label: "Claude Code".into(),
            agent_command: "npx -y @zed-industries/claude-agent-acp".into(),
            extra_args: Vec::new(),
            permission_mode: "ask".into(),
            paused: false,
            home_path: format!("/tmp/{name}"),
            chat_id: format!("chat-{id}"),
            created_at: 1,
            updated_at: 1,
        }
    }

    #[cfg(unix)]
    #[test]
    fn open_creates_bot_db_and_sidecars_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("store-open");
        let path = dir.path().join("bot.db");
        let store = BotStore::open(&path).unwrap();
        for candidate in [
            path.clone(),
            PathBuf::from(format!("{}-wal", path.display())),
            PathBuf::from(format!("{}-shm", path.display())),
        ] {
            let mode = fs::metadata(&candidate).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} must be 0600", candidate.display());
        }
        drop(store);
    }

    #[test]
    fn reopen_keeps_data_and_applies_no_migration() {
        let dir = TempDir::new("store-reopen");
        let path = dir.path().join("bot.db");
        {
            let store = BotStore::open(&path).unwrap();
            store.create_bot(&bot("b1", "Scout"), "Home").unwrap();
        }
        let store = BotStore::open(&path).unwrap();
        assert_eq!(store.bots().unwrap().len(), 1);
        let conn = store.lock().unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, schema::MIGRATIONS.len() as i64);
    }

    #[test]
    fn create_bot_writes_its_home_chat() {
        let dir = TempDir::new("store-chat");
        let store = BotStore::open(&dir.path().join("bot.db")).unwrap();
        let record = bot("b1", "Scout");
        store.create_bot(&record, "Home").unwrap();
        let chat = store.home_chat("b1").unwrap().unwrap();
        assert_eq!(chat.id, "chat-b1");
        assert_eq!(chat.title, "Home");
        assert_eq!(chat.kind, "home");
        assert_eq!(chat.acp_session_id, None);
        store.set_acp_session("chat-b1", Some("sess-1")).unwrap();
        assert_eq!(
            store
                .home_chat("b1")
                .unwrap()
                .unwrap()
                .acp_session_id
                .as_deref(),
            Some("sess-1")
        );
    }

    #[test]
    fn item_numbers_are_per_bot() {
        let dir = TempDir::new("store-items");
        let store = BotStore::open(&dir.path().join("bot.db")).unwrap();
        store.create_bot(&bot("b1", "One"), "Home").unwrap();
        store.create_bot(&bot("b2", "Two"), "Home").unwrap();
        assert_eq!(store.add_item("b1", "first", "", "").unwrap().number, 1);
        assert_eq!(store.add_item("b1", "second", "", "").unwrap().number, 2);
        assert_eq!(store.add_item("b2", "first", "", "").unwrap().number, 1);
    }

    #[test]
    fn delete_bot_cascades_to_chats_messages_and_items() {
        let dir = TempDir::new("store-delete");
        let store = BotStore::open(&dir.path().join("bot.db")).unwrap();
        store.create_bot(&bot("b1", "Scout"), "Home").unwrap();
        store.add_item("b1", "task", "", "").unwrap();
        store
            .append_message("chat-b1", "user", "text", &json!({"text": "hi"}))
            .unwrap();
        assert!(store.delete_bot("b1").unwrap());
        assert!(store.bot("b1").unwrap().is_none());
        assert!(store.home_chat("b1").unwrap().is_none());
        assert!(store.items("b1", true).unwrap().is_empty());
        assert!(store.messages("chat-b1", None, 10).unwrap().is_empty());
    }

    #[test]
    fn messages_page_backwards_and_skip_tool_calls() {
        let dir = TempDir::new("store-messages");
        let store = BotStore::open(&dir.path().join("bot.db")).unwrap();
        store.create_bot(&bot("b1", "Scout"), "Home").unwrap();
        for index in 1..=5 {
            store
                .append_message(
                    "chat-b1",
                    if index % 2 == 0 { "assistant" } else { "user" },
                    "text",
                    &json!({"text": format!("m{index}")}),
                )
                .unwrap();
        }
        store
            .append_message("chat-b1", "assistant", "tool_call", &json!({"title": "ls"}))
            .unwrap();
        let newest = store.messages("chat-b1", None, 2).unwrap();
        assert_eq!(newest.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![5, 6]);
        let earlier = store.messages("chat-b1", Some(5), 2).unwrap();
        assert_eq!(
            earlier.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![3, 4]
        );
        let text = store.last_text_messages("chat-b1", 10).unwrap();
        assert_eq!(text.len(), 5);
        assert!(text.iter().all(|m| m.kind == "text"));
    }

    #[test]
    fn item_status_event_sets_and_clears_closed_at() {
        let dir = TempDir::new("store-item-status");
        let store = BotStore::open(&dir.path().join("bot.db")).unwrap();
        store.create_bot(&bot("b1", "Scout"), "Home").unwrap();
        let item = store.add_item("b1", "ship it", "details", "green").unwrap();
        assert_eq!(item.status, "planned");
        assert_eq!(store.needs_you_count("b1").unwrap(), 0);

        let done = store.set_item_status("b1", 1, "done", "owner").unwrap();
        assert_eq!(done.status, "done");
        assert!(done.closed_at.is_some());
        let events = store.item_events(&done.id).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "status");
        assert_eq!(events[0].author, "owner");

        let reopened = store.set_item_status("b1", 1, "needs_you", "bot").unwrap();
        assert_eq!(reopened.status, "needs_you");
        assert!(reopened.closed_at.is_none());
        assert_eq!(store.needs_you_count("b1").unwrap(), 1);
    }

    #[test]
    fn malformed_database_keeps_the_open_error() {
        let dir = TempDir::new("store-bad");
        let path = dir.path().join("bot.db");
        fs::create_dir_all(&path).unwrap();
        assert!(BotStore::open(&path).is_err());
    }
}
