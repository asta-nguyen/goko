//! Settles a worker's dispatch: `done`, an ended turn, a question for the lead
//! and the lead's reply. Every stored change is one transaction; the thread
//! post and the observed git facts come after it, so a refusal writes nothing.

use crate::error::BotError;
use crate::store::{now_ms, BotStore};
use crate::team_checks::git;
use crate::team_tasks::check_text;
use crate::team_workers::{dispatch_row, dispatch_status_str, find_worker, DISPATCH_COLUMNS};
use protocol::team::{
    TeamDispatch, TeamDispatchStatus, TeamPostKind, TeamPostStatus, TeamWorkerStatus,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

const TEXT_CAP: usize = 16 * 1024;
const SUMMARY_CAP: usize = 64 * 1024;
/// The summary kept on the dispatch and in the report post.
const EXCERPT_CAP: usize = 8 * 1024;
/// Failed dispatches after which the task itself fails.
const FAILURES_TO_FAIL: i64 = 3;

#[derive(Clone, Copy)]
pub enum DispatchOutcome {
    Succeeded,
    Failed,
}

/// The worker's `done`. The first report wins: a repeat returns the dispatch
/// as it already stands, with false, so only the first of concurrent or
/// repeated reports counts.
pub(crate) fn report_done(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    outcome: DispatchOutcome,
    summary: &str,
) -> Result<(TeamDispatch, bool), BotError> {
    check_text("summary", summary, SUMMARY_CAP)?;
    {
        let conn = store.lock()?;
        let current = find_dispatch(&conn, thread_id, dispatch_id)?;
        if let Some(worker) = find_worker(&conn, thread_id, &current.worker_id)? {
            if worker.status == TeamWorkerStatus::Abandoned {
                return Err(BotError::invalid(format!(
                    "worker {} was abandoned; its report is refused",
                    worker.label
                )));
            }
        }
    }
    let status = match outcome {
        DispatchOutcome::Succeeded => "succeeded",
        DispatchOutcome::Failed => "failed",
    };
    settle_once(store, thread_id, dispatch_id, status, summary)
}

/// A turn that ended with neither `done` nor a pending `ask`. A worker the
/// owner stopped settles as Stopped, never Failed.
pub(crate) fn team_dispatch_ended_without_report(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    final_text: &str,
) -> Result<TeamDispatch, BotError> {
    let worker_status = {
        let conn = store.lock()?;
        let current = find_dispatch(&conn, thread_id, dispatch_id)?;
        find_worker(&conn, thread_id, &current.worker_id)?
            .map(|worker| worker.status)
            .unwrap_or(TeamWorkerStatus::Failed)
    };
    match worker_status {
        TeamWorkerStatus::Stopping => settle_ended(
            store,
            thread_id,
            dispatch_id,
            Ended::Stopped,
            "Stopped by the owner.",
        ),
        _ => settle(store, thread_id, dispatch_id, "ended", final_text),
    }
}

/// Why a dispatch ended without the worker's own report.
#[derive(Clone, Copy)]
pub(crate) enum Ended {
    Stopped,
    Interrupted,
    Abandoned,
}

/// Settles a dispatch the daemon ended itself: a confirmed stop, a stop that
/// could not be confirmed, or an abandoned worker. The task stays dispatched.
pub(crate) fn team_dispatch_ended(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    ended: Ended,
    note: &str,
) -> Result<TeamDispatch, BotError> {
    settle_ended(store, thread_id, dispatch_id, ended, note)
}

fn settle_ended(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    ended: Ended,
    note: &str,
) -> Result<TeamDispatch, BotError> {
    let (status, outcome, worker_status, heading) = match ended {
        Ended::Stopped => ("ended", "stopped", "stopped", "Worker stopped."),
        Ended::Interrupted => ("ended", "interrupted", "interrupted", "Worker interrupted."),
        Ended::Abandoned => ("ended", "abandoned", "abandoned", "Worker abandoned."),
    };
    let now = now_ms();
    let summary = excerpt(note);
    let (dispatch, worker) = {
        let mut conn = store.lock()?;
        let tx = conn.transaction()?;
        let current = find_dispatch(&tx, thread_id, dispatch_id)?;
        if !matches!(
            current.status,
            TeamDispatchStatus::Running | TeamDispatchStatus::WaitingForLead
        ) {
            return Ok(current);
        }
        tx.execute(
            "UPDATE bot_team_dispatches SET status=?3, outcome=?4, summary=?5, updated_at=?6
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, dispatch_id, status, outcome, summary, now],
        )?;
        tx.execute(
            "UPDATE bot_team_workers SET status=?3, updated_at=?4 WHERE thread_id=?1 AND id=?2",
            params![thread_id, current.worker_id, worker_status, now],
        )?;
        tx.commit()?;
        let worker = find_worker(&conn, thread_id, &current.worker_id)?
            .ok_or_else(|| BotError::internal("the dispatch's worker is missing"))?;
        (current, worker)
    };
    let facts = observe(Path::new(&worker.path), &worker.branch, &worker.base_sha);
    {
        let conn = store.lock()?;
        conn.execute(
            "UPDATE bot_team_dispatches SET facts=?3 WHERE thread_id=?1 AND id=?2",
            params![thread_id, dispatch.id, facts.to_string()],
        )?;
    }
    let text = format!("{heading}\n\n{summary}\n\n{}", describe(&facts));
    post(store, thread_id, &worker.id, &text)?;
    let conn = store.lock()?;
    find_dispatch(&conn, thread_id, &dispatch.id)
}

pub(crate) fn find_dispatch(
    conn: &Connection,
    thread_id: &str,
    dispatch_id: &str,
) -> Result<TeamDispatch, BotError> {
    conn.query_row(
        &format!("SELECT {DISPATCH_COLUMNS} FROM bot_team_dispatches WHERE thread_id=?1 AND id=?2"),
        params![thread_id, dispatch_id],
        dispatch_row,
    )
    .optional()?
    .ok_or_else(|| BotError::not_found(format!("dispatch {dispatch_id} not found")))
}

fn settle(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    status: &str,
    summary: &str,
) -> Result<TeamDispatch, BotError> {
    settle_once(store, thread_id, dispatch_id, status, summary).map(|(dispatch, _)| dispatch)
}

/// Settles an open dispatch in one transaction. The flag is true only for the
/// call that moved it out of Running or WaitingForLead.
fn settle_once(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    status: &str,
    summary: &str,
) -> Result<(TeamDispatch, bool), BotError> {
    let now = now_ms();
    let summary = excerpt(summary);
    let outcome = if status == "ended" {
        "ended without reporting"
    } else {
        status
    };
    let worker_status = if status == "succeeded" {
        "done"
    } else {
        "failed"
    };
    let (dispatch, worker) = {
        let mut conn = store.lock()?;
        let tx = conn.transaction()?;
        let current = find_dispatch(&tx, thread_id, dispatch_id)?;
        if !matches!(
            current.status,
            TeamDispatchStatus::Running | TeamDispatchStatus::WaitingForLead
        ) {
            return Ok((current, false));
        }
        // An ended turn with a question pending keeps waiting for the lead.
        if status == "ended" && current.status == TeamDispatchStatus::WaitingForLead {
            return Ok((current, false));
        }
        tx.execute(
            "UPDATE bot_team_dispatches SET status=?3, outcome=?4, summary=?5, updated_at=?6
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, dispatch_id, status, outcome, summary, now],
        )?;
        tx.execute(
            "UPDATE bot_team_workers SET status=?3, updated_at=?4 WHERE thread_id=?1 AND id=?2",
            params![thread_id, current.worker_id, worker_status, now],
        )?;
        if status == "succeeded" {
            tx.execute(
                "UPDATE bot_team_tasks SET status='completed', updated_at=?3
                 WHERE thread_id=?1 AND id=?2",
                params![thread_id, current.task_id, now],
            )?;
        } else {
            let failed: i64 = tx.query_row(
                "SELECT COUNT(*) FROM bot_team_dispatches
                 WHERE thread_id=?1 AND task_id=?2 AND status IN ('failed','ended')",
                params![thread_id, current.task_id],
                |row| row.get(0),
            )?;
            let to = if failed >= FAILURES_TO_FAIL {
                "failed"
            } else {
                "open"
            };
            tx.execute(
                "UPDATE bot_team_tasks SET status=?3, updated_at=?4 WHERE thread_id=?1 AND id=?2",
                params![thread_id, current.task_id, to, now],
            )?;
        }
        tx.commit()?;
        let worker = find_worker(&conn, thread_id, &current.worker_id)?
            .ok_or_else(|| BotError::internal("the dispatch's worker is missing"))?;
        (current, worker)
    };
    // The settlement is committed: a failed note or read below must not make
    // the caller treat it as unsettled, or the completion credit and the
    // lead's wake would be lost while a retry only sees a terminal dispatch.
    let noted = (|| -> Result<TeamDispatch, BotError> {
        let facts = observe(Path::new(&worker.path), &worker.branch, &worker.base_sha);
        {
            let conn = store.lock()?;
            conn.execute(
                "UPDATE bot_team_dispatches SET facts=?3 WHERE thread_id=?1 AND id=?2",
                params![thread_id, dispatch.id, facts.to_string()],
            )?;
        }
        let text = format!("Worker {outcome}.\n\n{summary}\n\n{}", describe(&facts));
        post(store, thread_id, &worker.id, &text)?;
        let conn = store.lock()?;
        find_dispatch(&conn, thread_id, &dispatch.id)
    })();
    let settled = noted.unwrap_or_else(|_| TeamDispatch {
        status: if status == "succeeded" {
            TeamDispatchStatus::Succeeded
        } else if status == "failed" {
            TeamDispatchStatus::Failed
        } else {
            TeamDispatchStatus::Ended
        },
        outcome: Some(outcome.to_owned()),
        summary: Some(summary.to_owned()),
        updated_at: now,
        ..dispatch
    });
    Ok((settled, true))
}

/// What the worktree shows once the dispatch has settled. Observed only: it
/// never changes the outcome.
fn observe(path: &Path, branch: &str, base: &str) -> Value {
    let read = || -> Result<Value, BotError> {
        let head = git(path, &["rev-parse", "HEAD"])?.trim().to_owned();
        let dirty = git(path, &["status", "--porcelain"])?;
        // Files committed since the worker's base plus any uncommitted ones, each counted once.
        let committed = git(path, &["diff", "--name-only", base, "HEAD"]).unwrap_or_default();
        let mut files: std::collections::BTreeSet<&str> = committed.lines().collect();
        files.extend(dirty.lines().map(|line| line.get(3..).unwrap_or(line)));
        Ok(
            json!({"branch": branch, "head": head, "clean": dirty.is_empty(), "changed": files.len()}),
        )
    };
    read().unwrap_or_else(|error| json!({"error": error.to_string()}))
}

fn describe(facts: &Value) -> String {
    if let Some(error) = facts.get("error") {
        return format!("Facts unavailable: {error}.");
    }
    let state = if facts["clean"].as_bool().unwrap_or(false) {
        "clean"
    } else {
        "dirty"
    };
    format!(
        "Branch {}, HEAD {}, {state}, {} changed file(s).",
        facts["branch"].as_str().unwrap_or_default(),
        facts["head"].as_str().unwrap_or_default(),
        facts["changed"]
    )
}

fn excerpt(text: &str) -> &str {
    if text.len() <= EXCERPT_CAP {
        return text;
    }
    let mut end = EXCERPT_CAP;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Posts a note attributed to a worker without settling its dispatch.
pub(crate) fn post_worker_note(
    store: &BotStore,
    thread_id: &str,
    worker_id: &str,
    text: &str,
) -> Result<(), BotError> {
    post(store, thread_id, worker_id, text)
}

/// A System post attributed to the worker.
fn post(store: &BotStore, thread_id: &str, worker_id: &str, text: &str) -> Result<(), BotError> {
    let now = now_ms();
    let conn = store.lock()?;
    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq),0)+1 FROM bot_team_posts WHERE thread_id=?1",
        [thread_id],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO bot_team_posts
            (id,thread_id,seq,kind,bot_id,name,text,chat_id,status,message_id,created_at,run_id,worker_id)
         VALUES (?1,?2,?3,?4,NULL,'System',?5,NULL,?6,NULL,?7,NULL,?8)",
        params![
            uuid::Uuid::new_v4().to_string(),
            thread_id,
            seq,
            TeamPostKind::System.as_str(),
            text,
            TeamPostStatus::Done.as_str(),
            now,
            worker_id
        ],
    )?;
    conn.execute(
        "UPDATE bot_team_threads SET updated_at=?2 WHERE id=?1",
        params![thread_id, now],
    )?;
    Ok(())
}

/// The worker asks the lead. The dispatch and worker wait; the task stays dispatched.
pub(crate) fn team_dispatch_ask(
    store: &BotStore,
    thread_id: &str,
    dispatch_id: &str,
    question: &str,
    options: &[String],
) -> Result<TeamDispatch, BotError> {
    check_text("question", question, TEXT_CAP)?;
    for option in options {
        check_text("option", option, TEXT_CAP)?;
    }
    let options_json = serde_json::to_string(options)
        .map_err(|error| BotError::internal(format!("question options: {error}")))?;
    let now = now_ms();
    let (worker_id, question_id) = {
        let mut conn = store.lock()?;
        let tx = conn.transaction()?;
        let current = find_dispatch(&tx, thread_id, dispatch_id)?;
        if current.status != TeamDispatchStatus::Running {
            return Err(BotError::invalid(format!(
                "dispatch {dispatch_id} is {}; ask needs a running dispatch",
                dispatch_status_str(current.status)
            )));
        }
        let question_id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO bot_team_questions (thread_id,id,dispatch_id,question,options,created_at)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                thread_id,
                question_id,
                dispatch_id,
                question,
                options_json,
                now
            ],
        )?;
        tx.execute(
            "UPDATE bot_team_dispatches SET status='waiting_for_lead', updated_at=?3
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, dispatch_id, now],
        )?;
        tx.execute(
            "UPDATE bot_team_workers SET status='waiting_for_lead', updated_at=?3
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, current.worker_id, now],
        )?;
        tx.commit()?;
        (current.worker_id, question_id)
    };
    post(
        store,
        thread_id,
        &worker_id,
        &format!("Worker asks [{question_id}]: {question}"),
    )?;
    let conn = store.lock()?;
    find_dispatch(&conn, thread_id, dispatch_id)
}

/// The lead answers the worker's open question. The answer is queued as the
/// worker's next turn; a second reply is refused because the dispatch has
/// already resumed.
pub(crate) fn team_worker_reply(
    store: &BotStore,
    thread_id: &str,
    worker_id: &str,
    answer: &str,
) -> Result<TeamDispatch, BotError> {
    check_text("answer", answer, TEXT_CAP)?;
    let now = now_ms();
    let dispatch_id = {
        let mut conn = store.lock()?;
        let tx = conn.transaction()?;
        let current: TeamDispatch = tx
            .query_row(
                &format!(
                    "SELECT {DISPATCH_COLUMNS} FROM bot_team_dispatches
                     WHERE thread_id=?1 AND worker_id=?2 ORDER BY attempt DESC LIMIT 1"
                ),
                params![thread_id, worker_id],
                dispatch_row,
            )
            .optional()?
            .ok_or_else(|| BotError::not_found(format!("worker {worker_id} not found")))?;
        if current.status != TeamDispatchStatus::WaitingForLead {
            return Err(BotError::invalid(format!(
                "worker {worker_id} is {}, not waiting for the lead",
                dispatch_status_str(current.status)
            )));
        }
        let question_id: String = tx
            .query_row(
                "SELECT id FROM bot_team_questions
                 WHERE thread_id=?1 AND dispatch_id=?2 AND answer IS NULL
                 ORDER BY created_at DESC LIMIT 1",
                params![thread_id, current.id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| BotError::invalid(format!("worker {worker_id} has no open question")))?;
        let queued: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bot_team_worker_inbox WHERE thread_id=?1 AND worker_id=?2",
            params![thread_id, worker_id],
            |row| row.get(0),
        )?;
        if queued > 0 {
            return Err(BotError::invalid(format!(
                "worker {worker_id} already has a reply queued"
            )));
        }
        tx.execute(
            "UPDATE bot_team_questions SET answer=?3, answered_at=?4 WHERE thread_id=?1 AND id=?2",
            params![thread_id, question_id, answer, now],
        )?;
        tx.execute(
            "INSERT INTO bot_team_worker_inbox (thread_id,worker_id,text,created_at)
             VALUES (?1,?2,?3,?4)",
            params![thread_id, worker_id, answer, now],
        )?;
        tx.execute(
            "UPDATE bot_team_dispatches SET status='running', updated_at=?3
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, current.id, now],
        )?;
        tx.execute(
            "UPDATE bot_team_workers SET status='running', updated_at=?3
             WHERE thread_id=?1 AND id=?2",
            params![thread_id, worker_id, now],
        )?;
        tx.commit()?;
        current.id
    };
    let conn = store.lock()?;
    find_dispatch(&conn, thread_id, &dispatch_id)
}

/// Takes the queued reply for a worker's next turn.
pub(crate) fn take_pending_message(
    store: &BotStore,
    thread_id: &str,
    worker_id: &str,
) -> Result<Option<String>, BotError> {
    let mut conn = store.lock()?;
    let tx = conn.transaction()?;
    let text: Option<String> = tx
        .query_row(
            "SELECT text FROM bot_team_worker_inbox WHERE thread_id=?1 AND worker_id=?2",
            params![thread_id, worker_id],
            |row| row.get(0),
        )
        .optional()?;
    tx.execute(
        "DELETE FROM bot_team_worker_inbox WHERE thread_id=?1 AND worker_id=?2",
        params![thread_id, worker_id],
    )?;
    tx.commit()?;
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use app_core::test_support::TempDir;
    use std::fs;
    use std::path::PathBuf;

    fn commit(root: &Path, file: &str) {
        fs::write(root.join(file), file).unwrap();
        git(root, &["add", file]).unwrap();
        git(
            root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                file,
            ],
        )
        .unwrap();
    }

    /// A repo with one committed base file; returns the base commit.
    fn repo(temp: &TempDir) -> (PathBuf, String) {
        let root = temp.path().to_path_buf();
        git(&root, &["init", "-q"]).unwrap();
        commit(&root, "base.txt");
        let base = git(&root, &["rev-parse", "HEAD"])
            .unwrap()
            .trim()
            .to_owned();
        (root, base)
    }

    #[test]
    fn a_committed_new_file_counts_once_and_the_tree_is_clean() {
        let temp = TempDir::new("observe-committed");
        let (root, base) = repo(&temp);
        commit(&root, "new.txt");
        let facts = observe(&root, "b", &base);
        assert_eq!(facts["changed"], 1, "{facts}");
        assert_eq!(facts["clean"], true, "{facts}");
    }

    #[test]
    fn one_more_uncommitted_file_makes_two_and_the_tree_dirty() {
        let temp = TempDir::new("observe-uncommitted");
        let (root, base) = repo(&temp);
        commit(&root, "new.txt");
        fs::write(root.join("extra.txt"), "extra").unwrap();
        let facts = observe(&root, "b", &base);
        assert_eq!(facts["changed"], 2, "{facts}");
        assert_eq!(facts["clean"], false, "{facts}");
    }

    #[test]
    fn a_file_committed_then_modified_counts_once() {
        let temp = TempDir::new("observe-modified");
        let (root, base) = repo(&temp);
        commit(&root, "new.txt");
        fs::write(root.join("new.txt"), "changed again").unwrap();
        let facts = observe(&root, "b", &base);
        assert_eq!(facts["changed"], 1, "{facts}");
        assert_eq!(facts["clean"], false, "{facts}");
    }
}
