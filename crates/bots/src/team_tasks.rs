//! Team tasks: per-thread labels, dependencies given at creation, lead blocks,
//! and gates. Stored states survive a reopen; the status a reader sees is
//! derived from them, the dependencies, and the open gates.

use crate::error::BotError;
use crate::store::{now_ms, BotStore};
use protocol::team::{TeamGate, TeamTask, TeamTaskStatus};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

const TASKS_PER_THREAD: i64 = 50;
const TITLE_CAP: usize = 120;
const REASON_CAP: usize = 500;
const TEXT_CAP: usize = 16 * 1024;

pub(crate) fn create(
    store: &BotStore,
    thread_id: &str,
    title: &str,
    spec: &str,
    depends_on: &[String],
) -> Result<TeamTask, BotError> {
    let mut conn = store.lock()?;
    let tx = conn.transaction()?;
    let id = insert_task(&tx, thread_id, title, spec, depends_on)?;
    tx.commit()?;
    find_task(load_tasks(&conn, thread_id)?, &id)
}

/// Insert under the caller's transaction so follow-up and dispatch stay atomic.
pub(crate) fn insert_task(
    conn: &Connection,
    thread_id: &str,
    title: &str,
    spec: &str,
    depends_on: &[String],
) -> Result<String, BotError> {
    let title = title.trim();
    check_text("title", title, TITLE_CAP)?;
    check_text("spec", spec, TEXT_CAP)?;
    let mut deps = depends_on.to_vec();
    deps.sort();
    deps.dedup();
    let threads: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_team_threads WHERE id=?1",
        params![thread_id],
        |row| row.get(0),
    )?;
    if threads == 0 {
        return Err(BotError::not_found(format!("thread {thread_id} not found")));
    }
    // The count, the label, and the insert share this transaction, which holds the store lock.
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bot_team_tasks WHERE thread_id=?1",
        params![thread_id],
        |row| row.get(0),
    )?;
    if count >= TASKS_PER_THREAD {
        return Err(BotError::invalid(format!(
            "a thread holds at most {TASKS_PER_THREAD} tasks"
        )));
    }
    for dep in &deps {
        let found: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_team_tasks WHERE thread_id=?1 AND id=?2",
            params![thread_id, dep],
            |row| row.get(0),
        )?;
        if found == 0 {
            return Err(BotError::invalid(format!(
                "dependency {dep} is not an existing task in this thread"
            )));
        }
    }
    let highest: i64 = conn.query_row(
        "SELECT COALESCE(MAX(CAST(SUBSTR(id, 2) AS INTEGER)), 0) FROM bot_team_tasks WHERE thread_id=?1",
        params![thread_id],
        |row| row.get(0),
    )?;
    let id = format!("T{}", highest + 1);
    let now = now_ms();
    conn.execute(
        "INSERT INTO bot_team_tasks (thread_id,id,title,spec,status,created_at,updated_at)
         VALUES (?1,?2,?3,?4,'open',?5,?5)",
        params![thread_id, id, title, spec, now],
    )?;
    for dep in &deps {
        conn.execute(
            "INSERT INTO bot_team_task_deps (thread_id,task_id,depends_on) VALUES (?1,?2,?3)",
            params![thread_id, id, dep],
        )?;
    }
    Ok(id)
}

/// A lead block when `reason` is `Some`, a clear when `None`.
pub(crate) fn update(
    store: &BotStore,
    thread_id: &str,
    task_id: &str,
    reason: Option<String>,
) -> Result<TeamTask, BotError> {
    transition(
        store,
        thread_id,
        task_id,
        match reason {
            Some(reason) => Move::Block(reason),
            None => Move::Clear,
        },
    )
}

/// Stored-state changes. Each one checks the stored state it starts from.
pub(crate) enum Move {
    Block(String),
    Clear,
    Dispatch,
    Complete,
    Fail,
    Requeue,
}

pub(crate) fn transition(
    store: &BotStore,
    thread_id: &str,
    task_id: &str,
    step: Move,
) -> Result<TeamTask, BotError> {
    let mut conn = store.lock()?;
    let tx = conn.transaction()?;
    let stored = stored_status(&tx, thread_id, task_id)?;
    let (from, to, reason) = match &step {
        Move::Block(reason) => {
            check_text("block reason", reason, REASON_CAP)?;
            ("open", "blocked", Some(reason.as_str()))
        }
        Move::Clear => ("blocked", "open", None),
        Move::Dispatch => ("open", "dispatched", None),
        Move::Complete => ("dispatched", "completed", None),
        Move::Fail => ("dispatched", "failed", None),
        Move::Requeue => ("dispatched", "open", None),
    };
    if stored != from {
        return Err(BotError::invalid(format!(
            "task {task_id} is {stored}; this change needs it to be {from}"
        )));
    }
    if matches!(step, Move::Dispatch)
        && find_task(load_tasks(&tx, thread_id)?, task_id)?.status != TeamTaskStatus::Ready
    {
        return Err(BotError::invalid(format!("task {task_id} is not ready")));
    }
    tx.execute(
        "UPDATE bot_team_tasks SET status=?3, blocked_reason=?4, updated_at=?5
         WHERE thread_id=?1 AND id=?2",
        params![thread_id, task_id, to, reason, now_ms()],
    )?;
    tx.commit()?;
    find_task(load_tasks(&conn, thread_id)?, task_id)
}

pub(crate) fn create_gate(
    store: &BotStore,
    thread_id: &str,
    task_id: &str,
    question: &str,
    options: &[String],
) -> Result<TeamGate, BotError> {
    check_text("question", question, TEXT_CAP)?;
    for option in options {
        check_text("option", option, TEXT_CAP)?;
    }
    let options_json = serde_json::to_string(options)
        .map_err(|error| BotError::internal(format!("gate options: {error}")))?;
    let mut conn = store.lock()?;
    let tx = conn.transaction()?;
    let stored = stored_status(&tx, thread_id, task_id)?;
    if stored == "completed" || stored == "failed" {
        return Err(BotError::invalid(format!(
            "task {task_id} is {stored}; a gate needs a task still in progress"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO bot_team_gates (id,thread_id,task_id,question,options,created_at)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![id, thread_id, task_id, question, options_json, now_ms()],
    )?;
    tx.commit()?;
    find_gate(load_gates(&conn, thread_id)?, &id)
}

// The first resolution wins: the update only touches a gate that is still open,
// so a later call returns the gate as it already stands.
pub(crate) fn resolve_gate(
    store: &BotStore,
    thread_id: &str,
    gate_id: &str,
    resolution: &str,
) -> Result<TeamGate, BotError> {
    check_text("resolution", resolution, TEXT_CAP)?;
    let mut conn = store.lock()?;
    let tx = conn.transaction()?;
    let found: i64 = tx.query_row(
        "SELECT COUNT(*) FROM bot_team_gates WHERE thread_id=?1 AND id=?2",
        params![thread_id, gate_id],
        |row| row.get(0),
    )?;
    if found == 0 {
        return Err(BotError::not_found(format!("gate {gate_id} not found")));
    }
    tx.execute(
        "UPDATE bot_team_gates SET resolution=?3, resolved_at=?4
         WHERE thread_id=?1 AND id=?2 AND resolution IS NULL",
        params![thread_id, gate_id, resolution, now_ms()],
    )?;
    tx.commit()?;
    find_gate(load_gates(&conn, thread_id)?, gate_id)
}

pub(crate) fn list_tasks(store: &BotStore, thread_id: &str) -> Result<Vec<TeamTask>, BotError> {
    let conn = store.lock()?;
    load_tasks(&conn, thread_id)
}

pub(crate) fn list_gates(store: &BotStore, thread_id: &str) -> Result<Vec<TeamGate>, BotError> {
    let conn = store.lock()?;
    load_gates(&conn, thread_id)
}

pub(crate) fn show_task(
    store: &BotStore,
    thread_id: &str,
    task_id: &str,
) -> Result<TeamTask, BotError> {
    let conn = store.lock()?;
    find_task(load_tasks(&conn, thread_id)?, task_id)
}

pub(crate) fn check_text(label: &str, text: &str, cap: usize) -> Result<(), BotError> {
    if text.trim().is_empty() {
        return Err(BotError::invalid(format!("{label} is required")));
    }
    if text.len() > cap {
        return Err(BotError::invalid(format!("{label} is over {cap} bytes")));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(BotError::invalid(format!(
            "{label} has a control character"
        )));
    }
    Ok(())
}

fn stored_status(conn: &Connection, thread_id: &str, task_id: &str) -> Result<String, BotError> {
    conn.query_row(
        "SELECT status FROM bot_team_tasks WHERE thread_id=?1 AND id=?2",
        params![thread_id, task_id],
        |row| row.get(0),
    )
    .optional()?
    .ok_or_else(|| BotError::not_found(format!("task {task_id} not found")))
}

// Terminal states win. Otherwise a lead block or an open gate blocks the task;
// an open task is ready once every dependency has completed.
fn derive(stored: &str, deps_done: bool, gated: bool) -> TeamTaskStatus {
    match stored {
        "completed" => TeamTaskStatus::Completed,
        "failed" => TeamTaskStatus::Failed,
        _ if gated || stored == "blocked" => TeamTaskStatus::Blocked,
        "dispatched" => TeamTaskStatus::Dispatched,
        _ if deps_done => TeamTaskStatus::Ready,
        _ => TeamTaskStatus::Pending,
    }
}

fn load_tasks(conn: &Connection, thread_id: &str) -> Result<Vec<TeamTask>, BotError> {
    let mut stmt = conn.prepare(
        "SELECT task_id, depends_on FROM bot_team_task_deps WHERE thread_id=?1 ORDER BY rowid",
    )?;
    let mut deps: HashMap<String, Vec<String>> = HashMap::new();
    for row in stmt.query_map(params![thread_id], |row| Ok((row.get(0)?, row.get(1)?)))? {
        let (task, dep): (String, String) = row?;
        deps.entry(task).or_default().push(dep);
    }
    let mut stmt = conn
        .prepare("SELECT task_id FROM bot_team_gates WHERE thread_id=?1 AND resolution IS NULL")?;
    let gated = stmt
        .query_map(params![thread_id], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    let mut stmt = conn.prepare(
        "SELECT id,title,spec,status,blocked_reason,created_at,updated_at FROM bot_team_tasks
         WHERE thread_id=?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt
        .query_map(params![thread_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let stored: HashMap<String, String> = rows
        .iter()
        .map(|row| (row.0.clone(), row.3.clone()))
        .collect();
    let mut tasks = Vec::with_capacity(rows.len());
    for (id, title, spec, status, block_reason, created_at, updated_at) in rows {
        let depends_on = deps.remove(&id).unwrap_or_default();
        let deps_done = depends_on
            .iter()
            .all(|dep| stored.get(dep).is_some_and(|status| status == "completed"));
        tasks.push(TeamTask {
            status: derive(&status, deps_done, gated.contains(&id)),
            depends_on,
            thread_id: thread_id.to_owned(),
            id,
            title,
            spec,
            block_reason,
            created_at,
            updated_at,
        });
    }
    Ok(tasks)
}

fn load_gates(conn: &Connection, thread_id: &str) -> Result<Vec<TeamGate>, BotError> {
    let mut stmt = conn.prepare(
        "SELECT id,task_id,question,options,resolution,created_at,resolved_at
         FROM bot_team_gates WHERE thread_id=?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt
        .query_map(params![thread_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut gates = Vec::with_capacity(rows.len());
    for (id, task_id, question, options, resolution, created_at, resolved_at) in rows {
        gates.push(TeamGate {
            options: serde_json::from_str(&options)
                .map_err(|error| BotError::internal(format!("gate options: {error}")))?,
            thread_id: thread_id.to_owned(),
            id,
            task_id,
            question,
            resolution,
            created_at,
            resolved_at,
        });
    }
    Ok(gates)
}

fn find_task(tasks: Vec<TeamTask>, id: &str) -> Result<TeamTask, BotError> {
    tasks
        .into_iter()
        .find(|task| task.id == id)
        .ok_or_else(|| BotError::internal(format!("task {id} missing after write")))
}

fn find_gate(gates: Vec<TeamGate>, id: &str) -> Result<TeamGate, BotError> {
    gates
        .into_iter()
        .find(|gate| gate.id == id)
        .ok_or_else(|| BotError::internal(format!("gate {id} missing after write")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::test_support::TempDir;
    use protocol::team::TeamTaskStatus::*;

    fn store_with_threads(temp: &TempDir) -> BotStore {
        let store = BotStore::open(temp.path()).unwrap();
        store
            .lock()
            .unwrap()
            .execute_batch(
                "INSERT INTO bot_team_threads (id,team_id,title,created_at,updated_at)
                    VALUES ('thread','team','Title',1,1);
                 INSERT INTO bot_team_threads (id,team_id,title,created_at,updated_at)
                    VALUES ('other','team','Title',1,1);",
            )
            .unwrap();
        store
    }

    fn task(store: &BotStore, title: &str, deps: &[&str]) -> TeamTask {
        let deps: Vec<String> = deps.iter().map(|dep| dep.to_string()).collect();
        create(store, "thread", title, "spec", &deps).unwrap()
    }

    fn status(store: &BotStore, thread: &str, id: &str) -> TeamTaskStatus {
        list_tasks(store, thread)
            .unwrap()
            .into_iter()
            .find(|task| task.id == id)
            .unwrap()
            .status
    }

    #[test]
    fn a_task_is_pending_until_its_dependency_completes() {
        let temp = TempDir::new("team-tasks-ready");
        let store = store_with_threads(&temp);
        task(&store, "first", &[]);
        let second = task(&store, "second", &["T1"]);
        assert_eq!(second.id, "T2");
        assert_eq!(second.status, Pending);
        assert!(transition(&store, "thread", "T2", Move::Dispatch).is_err());
        transition(&store, "thread", "T1", Move::Dispatch).unwrap();
        transition(&store, "thread", "T1", Move::Complete).unwrap();
        assert_eq!(status(&store, "thread", "T2"), Ready);
        assert_eq!(
            transition(&store, "thread", "T2", Move::Dispatch)
                .unwrap()
                .status,
            Dispatched
        );
    }

    #[test]
    fn task_ids_are_labels_per_thread() {
        let temp = TempDir::new("team-tasks-labels");
        let store = store_with_threads(&temp);
        for n in 1..=3 {
            assert_eq!(task(&store, "t", &[]).id, format!("T{n}"));
        }
        assert_eq!(create(&store, "other", "x", "spec", &[]).unwrap().id, "T1");
    }

    #[test]
    fn a_thread_holds_at_most_fifty_tasks() {
        let temp = TempDir::new("team-tasks-cap");
        let store = store_with_threads(&temp);
        for n in 0..50 {
            task(&store, &format!("t{n}"), &[]);
        }
        assert!(create(&store, "thread", "over", "spec", &[]).is_err());
    }

    #[test]
    fn unknown_foreign_self_and_not_yet_existing_deps_are_refused() {
        let temp = TempDir::new("team-tasks-deps");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        create(&store, "other", "x", "spec", &[]).unwrap();
        create(&store, "other", "y", "spec", &[]).unwrap();
        for dep in ["T9", "T2"] {
            assert!(create(&store, "thread", "c", "spec", &[dep.to_string()]).is_err());
        }
        assert_eq!(list_tasks(&store, "thread").unwrap().len(), 1);
    }

    #[test]
    fn a_lead_block_needs_a_reason_and_clears_back_to_open() {
        let temp = TempDir::new("team-tasks-block");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        assert!(update(&store, "thread", "T1", None).is_err());
        assert!(update(&store, "thread", "T1", Some("  ".into())).is_err());
        assert!(update(&store, "thread", "T1", Some("a\u{7}".into())).is_err());
        assert!(update(&store, "thread", "T1", Some("x".repeat(501))).is_err());
        let blocked = update(&store, "thread", "T1", Some("needs a human".into())).unwrap();
        assert_eq!(blocked.status, Blocked);
        assert_eq!(blocked.block_reason.as_deref(), Some("needs a human"));
        assert!(update(&store, "thread", "T1", Some("again".into())).is_err());
        assert!(transition(&store, "thread", "T1", Move::Dispatch).is_err());
        let cleared = update(&store, "thread", "T1", None).unwrap();
        assert_eq!(cleared.status, Ready);
        assert_eq!(cleared.block_reason, None);
    }

    #[test]
    fn a_lead_block_is_refused_on_a_dispatched_task() {
        let temp = TempDir::new("team-tasks-block-dispatched");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        transition(&store, "thread", "T1", Move::Dispatch).unwrap();
        assert!(update(&store, "thread", "T1", Some("late".into())).is_err());
    }

    #[test]
    fn an_open_gate_blocks_the_task_and_the_first_resolution_wins() {
        let temp = TempDir::new("team-tasks-gate");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        task(&store, "b", &["T1"]);
        let gate = create_gate(
            &store,
            "thread",
            "T2",
            "Ship?",
            &["yes".into(), "no".into()],
        )
        .unwrap();
        assert_eq!(status(&store, "thread", "T2"), Blocked);
        assert!(resolve_gate(&store, "other", &gate.id, "no").is_err());
        let first = resolve_gate(&store, "thread", &gate.id, "yes").unwrap();
        assert_eq!(first.resolution.as_deref(), Some("yes"));
        let second = resolve_gate(&store, "thread", &gate.id, "no").unwrap();
        assert_eq!(second.resolution.as_deref(), Some("yes"));
        assert_eq!(second.options, ["yes", "no"]);
        assert_eq!(status(&store, "thread", "T2"), Pending);
        transition(&store, "thread", "T1", Move::Dispatch).unwrap();
        transition(&store, "thread", "T1", Move::Complete).unwrap();
        assert_eq!(status(&store, "thread", "T2"), Ready);
    }

    #[test]
    fn a_gate_is_refused_on_a_completed_or_failed_task() {
        let temp = TempDir::new("team-tasks-gate-done");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        task(&store, "b", &[]);
        transition(&store, "thread", "T1", Move::Dispatch).unwrap();
        transition(&store, "thread", "T1", Move::Complete).unwrap();
        transition(&store, "thread", "T2", Move::Dispatch).unwrap();
        transition(&store, "thread", "T2", Move::Fail).unwrap();
        assert!(create_gate(&store, "thread", "T1", "Late?", &[]).is_err());
        assert!(create_gate(&store, "thread", "T2", "Late?", &[]).is_err());
    }

    #[test]
    fn statuses_and_gates_survive_a_reopen() {
        let temp = TempDir::new("team-tasks-reopen");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        task(&store, "b", &["T1"]);
        transition(&store, "thread", "T1", Move::Dispatch).unwrap();
        create_gate(&store, "thread", "T1", "Ship?", &["yes".into()]).unwrap();
        update(&store, "thread", "T2", Some("wait".into())).unwrap();
        drop(store);
        let store = BotStore::open(temp.path()).unwrap();
        let tasks = list_tasks(&store, "thread").unwrap();
        assert_eq!(tasks[0].status, Blocked);
        assert_eq!(tasks[1].status, Blocked);
        assert_eq!(tasks[1].block_reason.as_deref(), Some("wait"));
        assert_eq!(tasks[1].depends_on, ["T1"]);
        assert_eq!(list_gates(&store, "thread").unwrap()[0].question, "Ship?");
    }

    #[test]
    fn thread_reads_return_tasks_and_gates() {
        let temp = TempDir::new("team-tasks-read");
        let store = store_with_threads(&temp);
        task(&store, "a", &[]);
        create_gate(&store, "thread", "T1", "Ship?", &["yes".into()]).unwrap();
        assert_eq!(show_task(&store, "thread", "T1").unwrap().title, "a");
        assert!(show_task(&store, "other", "T1").is_err());
        assert_eq!(list_tasks(&store, "thread").unwrap().len(), 1);
        assert_eq!(list_gates(&store, "thread").unwrap().len(), 1);
    }

    #[test]
    fn blank_and_control_text_is_refused() {
        let temp = TempDir::new("team-tasks-text");
        let store = store_with_threads(&temp);
        assert!(create(&store, "thread", "  ", "spec", &[]).is_err());
        assert!(create(&store, "thread", "a\u{7}b", "spec", &[]).is_err());
        assert!(create(&store, "thread", &"x".repeat(121), "spec", &[]).is_err());
        assert!(create(&store, "thread", "a", "  ", &[]).is_err());
        assert!(create(&store, "thread", "a", "a\u{1b}", &[]).is_err());
        assert!(create(&store, "thread", "a", &"x".repeat(16 * 1024 + 1), &[]).is_err());
        assert!(create(&store, "thread", &"x".repeat(120), "spec", &[]).is_ok());
        assert!(create_gate(&store, "thread", "T1", "q\u{7}", &[]).is_err());
        assert!(create_gate(&store, "thread", "T1", "q", &["\u{7}".into()]).is_err());
        let gate = create_gate(&store, "thread", "T1", "q", &[]).unwrap();
        assert!(resolve_gate(&store, "thread", &gate.id, "a\u{7}").is_err());
    }
}
