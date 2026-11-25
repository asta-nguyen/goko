//! Durable reservation and checkout policy for owner-started project runs.

use crate::error::BotError;
use crate::store::{now_ms, BotRecord, BotStore};
use app_core::{projects, store::Store, worktrees};
use protocol::bot::{
    BotProjectRun, BotProjectRunInput, BotProjectRunStatus as Status, PermissionMode, TurnStatus,
};
use protocol::message::ErrorCode;
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::path::{Path, PathBuf};

pub(crate) struct ProjectRuns;

pub(crate) struct Checkout {
    pub root: PathBuf,
    pub base_sha: String,
}

fn json_error(error: serde_json::Error) -> BotError {
    BotError::internal(format!("project run record: {error}"))
}

pub(crate) fn bridge(error: app_core::error::BridgeError) -> BotError {
    use app_core::error::Code;
    let code = match error.code {
        Code::Daemon(code) => code,
        _ => ErrorCode::Internal,
    };
    BotError::new(code, error.message)
}

impl ProjectRuns {
    pub(crate) fn replay(
        store: &BotStore,
        input: &BotProjectRunInput,
    ) -> Result<Option<BotProjectRun>, BotError> {
        let row: Option<(String, String)> = store
            .lock()?
            .query_row(
                "SELECT input, run FROM bot_project_runs WHERE id = ?1",
                [&input.request_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((saved, run)) = row else {
            return Ok(None);
        };
        if serde_json::from_str::<BotProjectRunInput>(&saved).map_err(json_error)? != *input {
            return Err(BotError::invalid(
                "this request ID already has a different project run",
            ));
        }
        Ok(Some(serde_json::from_str(&run).map_err(json_error)?))
    }

    pub(crate) fn effective_bot(mut bot: BotRecord) -> Result<BotRecord, BotError> {
        if bot.permission_mode == PermissionMode::FullAccess {
            let supports_ask = crate::launch::spec_for(&bot.agent_id)
                .is_some_and(|spec| spec.offered_modes().any(|mode| mode == PermissionMode::Ask));
            if !supports_ask {
                return Err(BotError::invalid(
                    "choose a less permissive mode before running on a project",
                ));
            }
            bot.permission_mode = PermissionMode::Ask;
        }
        crate::launch::resolve(&bot)?;
        Ok(bot)
    }

    pub(crate) fn resolve(home: &Path, input: &BotProjectRunInput) -> Result<Checkout, BotError> {
        let id = uuid::Uuid::parse_str(&input.request_id)
            .map_err(|_| BotError::invalid("expected a UUID request ID"))?;
        if id.to_string() != input.request_id {
            return Err(BotError::invalid("expected a canonical UUID request ID"));
        }
        if input.brief.trim().is_empty()
            || input.done_means.trim().is_empty()
            || input.brief.len().saturating_add(input.done_means.len()) > crate::chat::TEXT_CAP
        {
            return Err(BotError::invalid(
                "enter a task and acceptance criteria totaling at most 64 KiB",
            ));
        }
        Self::resolve_base(home, &input.project_id, &input.base_ref)
    }

    pub(crate) fn resolve_base(
        home: &Path,
        project_id: &str,
        reference: &str,
    ) -> Result<Checkout, BotError> {
        let registry = Store::open(home).map_err(bridge)?;
        let root = projects::project_root(&registry, project_id).map_err(bridge)?;
        let root = PathBuf::from(root);
        if !worktrees::list(&root).map_err(bridge)?.repo {
            return Err(BotError::invalid(
                "the selected project is not a Git worktree",
            ));
        }
        if !(reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/")) {
            return Err(BotError::invalid(
                "select a local or remote-tracking branch",
            ));
        }
        worktrees::git(&root, &["check-ref-format", reference])
            .map_err(|_| BotError::invalid("invalid base branch"))?;
        worktrees::git(&root, &["show-ref", "--verify", "--quiet", "--", reference])
            .map_err(|_| BotError::invalid("the base branch no longer exists"))?;
        let oid = worktrees::git(
            &root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{reference}^{{commit}}"),
            ],
        )
        .map_err(|_| BotError::invalid("the base branch does not resolve to a commit"))?;
        let base_sha = String::from_utf8_lossy(&oid).trim().to_owned();
        Ok(Checkout { root, base_sha })
    }

    pub(crate) fn reserve(
        store: &BotStore,
        home: &Path,
        input: &BotProjectRunInput,
        base_sha: &str,
    ) -> Result<BotProjectRun, BotError> {
        let mut conn = store.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let paused: bool = tx
            .query_row(
                "SELECT paused FROM bots WHERE id=?1",
                [&input.bot_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| BotError::not_found("bot not found"))?;
        if paused {
            return Err(BotError::invalid("the bot is paused"));
        }
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_project_runs WHERE bot_id=?1 AND active=1)",
            [&input.bot_id],
            |row| row.get(0),
        )?;
        if active {
            return Err(BotError::invalid(
                "this bot already has an active project run",
            ));
        }
        let id = &input.request_id;
        let path = home.canonicalize()?.join("bot-worktrees").join(id);
        let run = BotProjectRun {
            id: id.clone(),
            bot_id: input.bot_id.clone(),
            chat_id: uuid::Uuid::new_v4().to_string(),
            project_id: input.project_id.clone(),
            base_ref: input.base_ref.clone(),
            base_sha: base_sha.to_owned(),
            branch: format!("goko/bot-{id}"),
            path: path
                .to_str()
                .ok_or_else(|| BotError::invalid("worktree path must be UTF-8"))?
                .to_owned(),
            status: Status::Preparing,
            error: None,
        };
        let now = now_ms();
        tx.execute("INSERT INTO bot_chats(id,bot_id,title,kind,created_at,updated_at) VALUES(?1,?2,'Project run','worker',?3,?3)",
            params![run.chat_id, run.bot_id, now])?;
        let text = format!("{}\n\nDone means: {}", input.brief, input.done_means);
        let body = serde_json::json!({ "text": text }).to_string();
        tx.execute("INSERT INTO bot_messages(id,chat_id,seq,role,kind,body,created_at) VALUES(?1,?2,1,'user','text',?3,?4)",
            params![uuid::Uuid::new_v4().to_string(), run.chat_id, body, now])?;
        tx.execute("INSERT INTO bot_project_runs(id,bot_id,chat_id,input,run,active) VALUES(?1,?2,?3,?4,?5,1)",
            params![run.id, run.bot_id, run.chat_id, serde_json::to_string(input).map_err(json_error)?,
                serde_json::to_string(&run).map_err(json_error)?])?;
        tx.commit()?;
        Ok(run)
    }

    pub(crate) fn by_bot(store: &BotStore, bot_id: &str) -> Result<Vec<BotProjectRun>, BotError> {
        let conn = store.lock()?;
        let mut stmt =
            conn.prepare("SELECT run FROM bot_project_runs WHERE bot_id=?1 ORDER BY rowid DESC")?;
        parse_rows(&mut stmt, [bot_id])
    }

    pub(crate) fn read(
        store: &BotStore,
        bot_id: &str,
        id: &str,
    ) -> Result<BotProjectRun, BotError> {
        let raw: String = store
            .lock()?
            .query_row(
                "SELECT run FROM bot_project_runs WHERE bot_id=?1 AND id=?2",
                params![bot_id, id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| BotError::not_found("project run not found"))?;
        serde_json::from_str(&raw).map_err(json_error)
    }

    pub(crate) fn transition(
        store: &BotStore,
        run: &BotProjectRun,
        status: Status,
        error: Option<String>,
    ) -> Result<BotProjectRun, BotError> {
        let mut next = run.clone();
        next.status = status;
        next.error = error;
        store.lock()?.execute(
            "UPDATE bot_project_runs SET run=?2,active=?3 WHERE id=?1 AND active=1",
            params![
                run.id,
                serde_json::to_string(&next).map_err(json_error)?,
                status.active()
            ],
        )?;
        Ok(next)
    }

    pub(crate) fn recover(store: &BotStore) -> Result<(), BotError> {
        let runs = {
            let conn = store.lock()?;
            let mut stmt = conn.prepare("SELECT run FROM bot_project_runs WHERE active=1")?;
            parse_rows(&mut stmt, [])?
        };
        for run in runs {
            let last = store.last_turn_message(&run.chat_id)?;
            let status = match last.as_ref().and_then(|m| m.body["status"].as_str()) {
                Some("done") => Status::ReadyForReview,
                Some("cancelled") => Status::Cancelled,
                Some("error") => Status::Failed,
                _ => Status::Interrupted,
            };
            let error = last.and_then(|m| m.body["error"].as_str().map(str::to_owned));
            Self::transition(store, &run, status, error)?;
        }
        Ok(())
    }

    pub(crate) fn create_checkout(
        home: &Path,
        checkout: &Checkout,
        run: &BotProjectRun,
    ) -> Result<(), BotError> {
        let parent = Path::new(&run.path).parent().expect("run path has parent");
        let hooks = home.join("bot-no-hooks");
        for dir in [parent, hooks.as_path()] {
            app_core::platform::create_private_dir(dir)?;
            if std::fs::symlink_metadata(dir)?.file_type().is_symlink() {
                return Err(BotError::invalid(
                    "project run directory must not be a symlink",
                ));
            }
        }
        if std::fs::read_dir(&hooks)?.next().is_some() {
            return Err(BotError::invalid(
                "project run hook suppression directory must be empty",
            ));
        }
        if Path::new(&run.path).symlink_metadata().is_ok() {
            return Err(BotError::invalid(
                "the planned worktree path already exists",
            ));
        }
        worktrees::create_without_hooks(
            &checkout.root,
            &run.path,
            &run.branch,
            &run.base_sha,
            &hooks,
        )
        .map_err(bridge)?;
        Ok(())
    }

    pub(crate) fn outcome(status: TurnStatus) -> Status {
        match status {
            TurnStatus::Done => Status::ReadyForReview,
            TurnStatus::Cancelled => Status::Cancelled,
            TurnStatus::Interrupted => Status::Interrupted,
            _ => Status::Failed,
        }
    }
}

fn parse_rows(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> Result<Vec<BotProjectRun>, BotError> {
    stmt.query_map(params, |row| row.get::<_, String>(0))?
        .map(|row| serde_json::from_str(&row?).map_err(json_error))
        .collect()
}
