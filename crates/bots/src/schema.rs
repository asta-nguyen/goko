//! The `bot.db` schema: one migration list whose length is `user_version`.

use crate::error::BotError;
use rusqlite::Connection;

/// Migration 1 creates the tables. Later migrations add columns without
/// rebuilding them.
pub(crate) const MIGRATIONS: &[&str] = &["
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
", "
ALTER TABLE bots ADD COLUMN permission TEXT NOT NULL DEFAULT 'ask'
    CHECK (permission IN ('ask','accept-edits','auto','full-access','read-only'));
ALTER TABLE bots ADD COLUMN model TEXT;
ALTER TABLE bots ADD COLUMN effort TEXT;
UPDATE bots SET permission = CASE permission_mode
    WHEN 'auto' THEN 'full-access' WHEN 'read-only' THEN 'read-only' ELSE 'ask' END;
UPDATE bots SET permission = 'accept-edits' WHERE agent_id = 'devin' AND permission = 'ask';
UPDATE bots SET agent_command = '' WHERE (agent_id, agent_command) IN (
    ('devin', 'DEVIN_PERMISSION_MODE=auto devin acp --model swe-2-flash-max'),
    ('opencode', 'opencode acp'),
    ('claude', 'npx -y @zed-industries/claude-agent-acp'),
    ('codex', 'npx -y @zed-industries/codex-acp'),
    ('gemini', 'gemini --experimental-acp')
);
", "
CREATE TABLE bot_requests (
    id TEXT PRIMARY KEY,
    from_bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    from_chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
    from_turn_id TEXT NOT NULL,
    to_bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    to_chat_id TEXT NOT NULL REFERENCES bot_chats(id) ON DELETE CASCADE,
    purpose TEXT NOT NULL CHECK (purpose IN ('status','question','handoff')),
    text TEXT NOT NULL,
    depth INTEGER NOT NULL,
    root_request_id TEXT REFERENCES bot_requests(id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (status IN ('queued','running','delivered','answered','failed')),
    answer TEXT,
    error TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    answered_at INTEGER
);
CREATE INDEX bot_requests_queue ON bot_requests(to_chat_id, status, created_at);
CREATE INDEX bot_requests_sender ON bot_requests(from_chat_id, created_at);
", "
CREATE TABLE bot_project_runs (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL REFERENCES bots(id) ON DELETE CASCADE,
    chat_id TEXT NOT NULL UNIQUE REFERENCES bot_chats(id) ON DELETE CASCADE,
    input TEXT NOT NULL,
    run TEXT NOT NULL,
    active INTEGER NOT NULL CHECK (active IN (0,1))
);
CREATE UNIQUE INDEX one_active_project_run ON bot_project_runs(bot_id) WHERE active = 1;
", "
CREATE TABLE bot_team_runs (
    id TEXT PRIMARY KEY,
    input TEXT NOT NULL,
    run TEXT NOT NULL
);
CREATE TABLE bot_team_attempts (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES bot_team_runs(id),
    attempt TEXT NOT NULL
);
CREATE INDEX bot_team_attempts_run ON bot_team_attempts(run_id);
CREATE TABLE bot_team_claims (
    bot_id TEXT PRIMARY KEY REFERENCES bots(id),
    run_id TEXT NOT NULL REFERENCES bot_team_runs(id)
);
CREATE TABLE bot_team_actions (
    id TEXT PRIMARY KEY,
    input TEXT NOT NULL,
    receipt TEXT NOT NULL
);
CREATE TABLE bot_team_checks (
    attempt_id TEXT NOT NULL REFERENCES bot_team_attempts(id),
    command_index INTEGER NOT NULL,
    evidence TEXT NOT NULL,
    PRIMARY KEY (attempt_id, command_index)
);
", "
CREATE TABLE bot_team_presets (
    id TEXT PRIMARY KEY,
    name_key TEXT UNIQUE NOT NULL,
    preset TEXT NOT NULL
);
CREATE TABLE bot_team_imports (
    id TEXT PRIMARY KEY,
    input TEXT NOT NULL,
    receipt TEXT NOT NULL
);
", "
CREATE TABLE bot_team_threads (
    id TEXT PRIMARY KEY,
    team_id TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX bot_team_threads_team ON bot_team_threads(team_id);
CREATE TABLE bot_team_posts (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('owner','member','system')),
    bot_id TEXT,
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    chat_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('done','running','error','interrupted','cancelled')),
    message_id TEXT UNIQUE,
    created_at INTEGER NOT NULL,
    UNIQUE (thread_id, seq)
);
", "
ALTER TABLE bot_team_posts ADD COLUMN run_id TEXT;
CREATE TABLE bot_team_start_settings (
    team_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    base_ref TEXT NOT NULL,
    checks TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(team_id, project_id)
);
", "
ALTER TABLE bot_team_threads ADD COLUMN target TEXT;
", "
CREATE TABLE bot_team_tasks (
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    title TEXT NOT NULL,
    spec TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open','dispatched','blocked','completed','failed')),
    blocked_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, id)
);
CREATE TABLE bot_team_task_deps (
    thread_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    depends_on TEXT NOT NULL,
    PRIMARY KEY (thread_id, task_id, depends_on),
    CHECK (task_id <> depends_on),
    FOREIGN KEY (thread_id, task_id) REFERENCES bot_team_tasks(thread_id, id) ON DELETE CASCADE,
    FOREIGN KEY (thread_id, depends_on) REFERENCES bot_team_tasks(thread_id, id) ON DELETE CASCADE
);
CREATE TABLE bot_team_gates (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    question TEXT NOT NULL,
    options TEXT NOT NULL,
    resolution TEXT,
    created_at INTEGER NOT NULL,
    resolved_at INTEGER,
    FOREIGN KEY (thread_id, task_id) REFERENCES bot_team_tasks(thread_id, id) ON DELETE CASCADE
);
", "
ALTER TABLE bots ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;
ALTER TABLE bot_team_posts ADD COLUMN worker_id TEXT;
CREATE TABLE bot_team_workers (
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    label TEXT NOT NULL,
    task_id TEXT NOT NULL,
    bot_id TEXT NOT NULL,
    ad_hoc INTEGER NOT NULL DEFAULT 0,
    chat_id TEXT,
    branch TEXT NOT NULL,
    path TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running','waiting_for_lead','waiting_for_you','stopping','done','failed','stopped','interrupted','abandoned')),
    request_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, id),
    UNIQUE (thread_id, request_id)
);
CREATE TABLE bot_team_dispatches (
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('running','waiting_for_lead','succeeded','failed','ended')),
    outcome TEXT,
    summary TEXT,
    facts TEXT,
    request_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, id),
    UNIQUE (thread_id, request_id)
);
", "CREATE TABLE bot_team_questions (
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    dispatch_id TEXT NOT NULL,
    question TEXT NOT NULL,
    options TEXT NOT NULL,
    answer TEXT,
    created_at INTEGER NOT NULL,
    answered_at INTEGER,
    PRIMARY KEY (thread_id, id),
    FOREIGN KEY (thread_id, dispatch_id) REFERENCES bot_team_dispatches(thread_id, id) ON DELETE CASCADE
);
CREATE TABLE bot_team_worker_inbox (
    thread_id TEXT NOT NULL REFERENCES bot_team_threads(id) ON DELETE CASCADE,
    worker_id TEXT NOT NULL,
    text TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, worker_id)
);
", "CREATE TABLE bot_team_worker_messages (
    thread_id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    text TEXT NOT NULL,
    request_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, worker_id),
    FOREIGN KEY (thread_id, worker_id) REFERENCES bot_team_workers(thread_id, id) ON DELETE CASCADE
);
", "
ALTER TABLE bot_team_workers ADD COLUMN cleared INTEGER NOT NULL DEFAULT 0;
ALTER TABLE bot_team_workers ADD COLUMN accepted_sha TEXT;
CREATE TABLE bot_team_worker_checks (
    thread_id TEXT NOT NULL,
    worker_id TEXT NOT NULL,
    sha TEXT NOT NULL,
    command_index INTEGER NOT NULL,
    evidence TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, worker_id, sha, command_index),
    FOREIGN KEY (thread_id, worker_id) REFERENCES bot_team_workers(thread_id, id) ON DELETE CASCADE
);
", "
ALTER TABLE bot_team_workers ADD COLUMN active_ms INTEGER NOT NULL DEFAULT 0;
", "
ALTER TABLE bot_team_threads ADD COLUMN project_id TEXT;
ALTER TABLE bot_team_threads ADD COLUMN project_skills_disabled INTEGER NOT NULL DEFAULT 0;
CREATE TABLE bot_skill_projects (
    bot_id TEXT PRIMARY KEY REFERENCES bots(id) ON DELETE CASCADE,
    project_ids TEXT NOT NULL
);
", "
ALTER TABLE bot_team_posts ADD COLUMN request_project_id TEXT;
ALTER TABLE bot_team_posts ADD COLUMN request_project_skills_disabled INTEGER;
UPDATE bot_team_posts SET request_project_id = (
    SELECT t.project_id FROM bot_team_threads t WHERE t.id = bot_team_posts.thread_id
) WHERE seq = 1;
UPDATE bot_team_posts SET request_project_skills_disabled = COALESCE((
    SELECT t.project_skills_disabled FROM bot_team_threads t WHERE t.id = bot_team_posts.thread_id
), 0) WHERE seq = 1;
UPDATE bot_team_posts SET request_project_skills_disabled = 0
    WHERE request_project_skills_disabled IS NULL;
", "
ALTER TABLE bot_chats ADD COLUMN context_used INTEGER;
ALTER TABLE bot_chats ADD COLUMN context_size INTEGER;
ALTER TABLE bot_team_posts ADD COLUMN context_used INTEGER;
ALTER TABLE bot_team_posts ADD COLUMN context_size INTEGER;
"];

/// Apply every migration the database has not seen. Reopening an up-to-date
/// database changes nothing.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), BotError> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        if index as i64 >= version {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .map_err(|error| BotError::internal(format!("bot database migration: {error}")))?;
            tx.pragma_update(None, "user_version", (index + 1) as i64)?;
            tx.commit()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{migrate, MIGRATIONS};
    use app_core::test_support::TempDir;
    use rusqlite::Connection;

    #[test]
    fn a_fresh_database_has_every_migration_and_the_team_thread_tables() {
        let temp = TempDir::new("bot-schema");
        let mut conn = Connection::open(temp.path().join("bot.db")).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&mut conn).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len() as i64);
        conn.execute(
            "INSERT INTO bot_team_threads (id,team_id,title,created_at,updated_at)
             VALUES ('thread','team','Title',1,1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_team_posts (id,thread_id,seq,kind,name,text,status,created_at)
             VALUES ('post','thread',1,'owner','You','hi','done',1)",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM bot_team_threads WHERE id='thread'", [])
            .unwrap();
        let posts: i64 = conn
            .query_row("SELECT COUNT(*) FROM bot_team_posts", [], |row| row.get(0))
            .unwrap();
        assert_eq!(posts, 0);
    }
}
