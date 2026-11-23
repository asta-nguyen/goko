//! `bot.db` schema migrations.

use crate::error::BotError;
use rusqlite::{Connection, TransactionBehavior};

/// Schema versions applied in order; its length is the current `user_version`.
pub const MIGRATIONS: &[&str] = &["
    CREATE TABLE bots (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        slug TEXT NOT NULL UNIQUE COLLATE NOCASE,
        agent_id TEXT NOT NULL,
        agent_label TEXT NOT NULL,
        agent_command TEXT NOT NULL,
        extra_args TEXT NOT NULL DEFAULT '[]',
        permission_mode TEXT NOT NULL CHECK (permission_mode IN ('ask','auto','read-only')),
        paused INTEGER NOT NULL DEFAULT 0,
        home_path TEXT NOT NULL,
        chat_id TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    CREATE TABLE bot_chats (
        id TEXT PRIMARY KEY,
        bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
        title TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('home','automation','worker')),
        acp_session_id TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    CREATE UNIQUE INDEX one_home_chat ON bot_chats(bot_id) WHERE kind = 'home';

    CREATE TABLE bot_messages (
        id TEXT PRIMARY KEY,
        chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        role TEXT NOT NULL CHECK (role IN ('user','assistant','system')),
        kind TEXT NOT NULL CHECK (kind IN ('text','thought','tool_call','tool_result','permission','context','error','turn','unknown')),
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (chat_id, seq)
    );

    CREATE INDEX bot_messages_by_chat ON bot_messages(chat_id, seq);

    CREATE TABLE bot_items (
        id TEXT PRIMARY KEY,
        bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
        number INTEGER NOT NULL,
        title TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT '',
        done_means TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL CHECK (status IN ('planned','in_progress','needs_you','waiting','done','cancelled')),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        closed_at INTEGER,
        UNIQUE (bot_id, number)
    );

    CREATE INDEX bot_items_by_bot ON bot_items(bot_id, status, number);

    CREATE TABLE bot_item_events (
        id TEXT PRIMARY KEY,
        item_id TEXT NOT NULL REFERENCES bot_items(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK (kind IN ('comment','status','ask','answer')),
        body TEXT NOT NULL,
        author TEXT NOT NULL CHECK (author IN ('bot','owner')),
        created_at INTEGER NOT NULL
    );

    CREATE INDEX bot_item_events_by_item ON bot_item_events(item_id, created_at);
"];

/// Apply every migration newer than the database's `user_version`.
pub fn migrate(conn: &mut Connection) -> Result<(), BotError> {
    let current: usize = conn
        .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
        .map_err(|error| BotError::storage(format!("cannot read bot.db schema version: {error}")))?
        .try_into()
        .unwrap_or_default();
    if current >= MIGRATIONS.len() {
        return Ok(());
    }
    for (index, migration) in MIGRATIONS.iter().enumerate() {
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| BotError::storage(format!("cannot migrate bot.db: {error}")))?;
        let version: usize = tx
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .map_err(|error| {
                BotError::storage(format!("cannot read bot.db schema version: {error}"))
            })?
            .try_into()
            .unwrap_or_default();
        if version > index {
            continue;
        }
        tx.execute_batch(migration)
            .and_then(|()| tx.execute_batch(&format!("PRAGMA user_version = {}", index + 1)))
            .map_err(|error| BotError::storage(format!("cannot migrate bot.db: {error}")))?;
        tx.commit()
            .map_err(|error| BotError::storage(format!("cannot migrate bot.db: {error}")))?;
    }
    Ok(())
}
