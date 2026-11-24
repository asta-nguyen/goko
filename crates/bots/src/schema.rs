//! The `bot.db` schema: one migration list whose length is `user_version`.

use crate::error::BotError;
use rusqlite::Connection;

/// Migration 1 creates the Phase 1 tables. Later phases append migrations;
/// they never rebuild these tables.
const MIGRATIONS: &[&str] = &["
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

CREATE TABLE bot_item_events (
    id TEXT PRIMARY KEY,
    item_id TEXT NOT NULL REFERENCES bot_items(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('comment','status','ask','answer')),
    body TEXT NOT NULL,
    author TEXT NOT NULL CHECK (author IN ('bot','owner')),
    created_at INTEGER NOT NULL
);
"];

/// Apply every migration the database has not seen. Reopening an up-to-date
/// database changes nothing.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), BotError> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        if index as i64 >= version {
            conn.execute_batch(sql)
                .map_err(|error| BotError::internal(format!("bot database migration: {error}")))?;
            conn.pragma_update(None, "user_version", (index + 1) as i64)?;
        }
    }
    Ok(())
}
