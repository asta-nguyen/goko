//! The daemon's bot service: admin, Home chat, items, memory, and the
//! capability handshake.

use crate::capability::{BotCaller, CallerScope, CapabilityRegistry};
use crate::chat::ChatManager;
use crate::error::BotError;
use crate::home::{self, BotsHome};
use crate::item;
use crate::launch;
use crate::options::OptionsProbe;
use crate::project_runs::ProjectRuns;
use crate::store::{BotChanges, BotRecord, BotStore, NewBot};
use crate::team_chat::TeamChat;
use crate::team_dispatch;
pub use crate::team_dispatch::DispatchOutcome;
use crate::team_presets::TeamPresets;
use crate::team_runs::TeamRuns;
use crate::team_tasks;
use crate::team_workers;
pub use crate::team_workers::{WorkerFollowUp, WorkerReceipt, WorkerStart, WorkerWhat, WorkerWho};
use protocol::bot::{
    Author, BotAgent, BotAgentOptions, BotChat, BotChatHistory, BotCliBot, BotCliRoster,
    BotCliStatus, BotCreate, BotInfo, BotItem, BotItemDetail, BotListEntry, BotRequestPurpose,
    BotRequestReceipt, BotSkillProject, BotSkillProjectsView, BotUpdate, ItemStatus,
};
use protocol::bot::{BotProjectRun, BotProjectRunDetail, BotProjectRunInput, BotProjectRunStatus};
use protocol::message::Event;
use protocol::team::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

/// How long a delete waits for the agent to exit before killing its tree.
const DELETE_WAIT: Duration = Duration::from_secs(5);

pub struct BotService {
    pub(crate) home: PathBuf,
    pub(crate) project_admission: tokio::sync::Mutex<()>,
    pub(crate) worker_admission: tokio::sync::Mutex<()>,
    pub(crate) shutting_down: AtomicBool,
    pub(crate) bots_root: PathBuf,
    pub(crate) name_admission: std::sync::Mutex<()>,
    pub(crate) store: Arc<BotStore>,
    capabilities: Arc<CapabilityRegistry>,
    events: broadcast::Sender<Event>,
    pub(crate) chats: ChatManager,
    pub(crate) team_chat: TeamChat,
    pub(crate) options: OptionsProbe,
    /// How long a stop waits for the turn end before it is unconfirmed.
    pub(crate) stop_confirm_ms: std::sync::atomic::AtomicU64,
    /// A worker turn's active time before it is interrupted.
    pub(crate) active_limit_ms: std::sync::atomic::AtomicU64,
    /// How often the active-time monitor looks at the worker's state.
    pub(crate) active_poll_ms: std::sync::atomic::AtomicU64,
    /// How long a running worker may show no activity before the lead hears.
    pub(crate) silent_limit_ms: std::sync::atomic::AtomicU64,
    /// Threads waiting for an ad-hoc home sweep, and whether a sweeper runs.
    pub(crate) sweeps: std::sync::Mutex<(bool, std::collections::BTreeSet<String>)>,
}

impl BotService {
    /// Open `bot.db` and the bot homes. A database that cannot be opened
    /// returns its error; the daemon then serves terminals with bots
    /// unavailable, and nothing is deleted.
    pub fn open(home: &Path) -> Result<Self, BotError> {
        Self::open_with_timings(
            home,
            crate::chat::DEFAULT_IDLE,
            crate::chat::DEFAULT_CAPABILITY_GRACE,
        )
    }

    /// Test hook: shorten the idle close and capability grace.
    pub fn open_with_timings(
        home: &Path,
        idle_timeout: Duration,
        capability_grace: Duration,
    ) -> Result<Self, BotError> {
        let store = Arc::new(BotStore::open(home)?);
        let bots_root = home.join("bots");
        app_core::platform::create_private_dir(&bots_root).map_err(|error| {
            BotError::internal(format!("cannot create {}: {error}", bots_root.display()))
        })?;
        let (events, _) = broadcast::channel(512);
        let capabilities = Arc::new(CapabilityRegistry::new());
        let chats = ChatManager::new(
            Arc::clone(&store),
            home.to_path_buf(),
            events.clone(),
            Arc::clone(&capabilities),
        )
        .with_timings(idle_timeout, capability_grace);
        let service = Self {
            home: home.to_owned(),
            project_admission: tokio::sync::Mutex::new(()),
            worker_admission: tokio::sync::Mutex::new(()),
            name_admission: std::sync::Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            bots_root,
            store,
            capabilities,
            events,
            chats,
            team_chat: TeamChat::new(),
            options: OptionsProbe::default(),
            stop_confirm_ms: std::sync::atomic::AtomicU64::new(30_000),
            active_limit_ms: std::sync::atomic::AtomicU64::new(30 * 60 * 1000),
            active_poll_ms: std::sync::atomic::AtomicU64::new(1_000),
            silent_limit_ms: std::sync::atomic::AtomicU64::new(10 * 60 * 1000),
            sweeps: std::sync::Mutex::new((false, std::collections::BTreeSet::new())),
        };
        service.chats.mark_interrupted()?;
        ProjectRuns::recover(&service.store)?;
        TeamRuns::recover(&service.store)?;
        TeamChat::recover(&service.store)?;
        team_workers::recover(&service.store)?;
        team_workers::sweep_ad_hoc_homes(&service, None);
        team_workers::sweep_check_checkouts(&service.home);
        Ok(service)
    }

    /// The bot-event stream the daemon forwards to opted-in connections.
    pub fn events(&self) -> broadcast::Sender<Event> {
        self.events.clone()
    }

    pub fn store(&self) -> &Arc<BotStore> {
        &self.store
    }

    pub fn chats(&self) -> &ChatManager {
        &self.chats
    }

    pub fn authenticate(&self, token: &str) -> Option<BotCaller> {
        self.capabilities.authenticate(token)
    }

    /// Mint a run-scoped capability. The chat runtime does this per turn; the
    /// method is also the seam the daemon tests use.
    pub fn issue_capability(&self, bot_id: &str, chat_id: &str, turn_id: &str) -> String {
        self.capabilities.issue(bot_id, chat_id, turn_id)
    }

    /// Mint a capability limited to a team scope. The daemon tests use it as
    /// the seam to act as a team lead or worker.
    pub fn issue_scoped_capability(
        &self,
        bot_id: &str,
        chat_id: &str,
        turn_id: &str,
        scope: CallerScope,
    ) -> String {
        self.capabilities
            .issue_scoped(bot_id, chat_id, turn_id, scope)
    }

    pub fn revoke_capability(&self, token: &str) {
        self.capabilities.revoke(token);
    }

    /// Re-arm a held capability for a new turn; the daemon tests use it as the seam.
    pub fn rearm_capability(&self, token: &str, turn_id: &str) -> bool {
        self.capabilities.rearm(token, turn_id)
    }

    pub fn expire_capability_after(&self, token: &str, grace: Duration) {
        self.capabilities.expire_after(token, grace);
    }

    pub(crate) fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    pub fn bot(&self, bot_id: &str) -> Result<BotRecord, BotError> {
        self.store
            .bot(bot_id)?
            .ok_or_else(|| BotError::not_found(format!("bot {bot_id} not found")))
    }

    pub fn list(&self) -> Result<Vec<BotListEntry>, BotError> {
        let mut entries = self.chats.list(self.store.bots()?);
        for entry in &mut entries {
            entry.bot.purpose = self.purpose(&entry.bot);
        }
        Ok(entries)
    }

    /// A bot whose name matches `name` after Unicode normalization and
    /// lowercasing, ignoring `except`.
    fn duplicate_name(
        &self,
        name: &str,
        except: Option<&str>,
    ) -> Result<Option<BotRecord>, BotError> {
        let wanted = normalized_name(name);
        Ok(self
            .store
            .bots()?
            .into_iter()
            .find(|bot| Some(bot.id.as_str()) != except && normalized_name(&bot.name) == wanted))
    }

    /// The purpose line of a bot's `SOUL.md`, empty when it has none.
    pub(crate) fn purpose(&self, info: &BotInfo) -> String {
        let purpose = BotsHome::at(&info.home_path)
            .and_then(|home| home.read_purpose())
            .unwrap_or_default();
        if purpose == home::NO_PURPOSE {
            String::new()
        } else {
            purpose
        }
    }

    pub fn create(&self, create: BotCreate) -> Result<BotInfo, BotError> {
        let _names = self.name_admission.lock().unwrap();
        home::validate_name(&create.name)?;
        home::validate_purpose(&create.purpose)?;
        if self.duplicate_name(&create.name, None)?.is_some() {
            return Err(BotError::invalid(format!(
                "a bot named '{}' already exists",
                create.name
            )));
        }
        validate_command(&create.agent.command)?;
        validate_option("model", create.model.as_deref())?;
        validate_option("effort", create.effort.as_deref())?;
        let slugs = self.store.slugs()?;
        let slug = home::slug_for(&create.name, |candidate| {
            slugs
                .iter()
                .any(|slug| slug.eq_ignore_ascii_case(candidate))
                || self.bots_root.join(candidate).symlink_metadata().is_ok()
        });
        let root = self.bots_root.join(&slug);
        let bots_home = BotsHome::create_exclusive(&root, &create.name, &create.purpose)?;
        let record = match self.store.create_bot(NewBot {
            name: create.name,
            slug,
            agent_id: create.agent.id,
            agent_label: create.agent.label,
            agent_command: create.agent.command,
            extra_args: create.extra_args,
            permission_mode: create.permission_mode,
            model: create.model,
            effort: create.effort,
            home_path: root.display().to_string(),
            created_at: 0,
        }) {
            Ok(record) => record,
            Err(error) => {
                let _ = bots_home.remove();
                return Err(error);
            }
        };
        let mut info = record.info();
        info.purpose = self.purpose(&info);
        self.emit(Event::BotUpdated { bot: info.clone() });
        Ok(info)
    }

    pub fn update(&self, update: BotUpdate) -> Result<BotInfo, BotError> {
        let _names = self.name_admission.lock().unwrap();
        let record = self.bot(&update.bot_id)?;
        if let Some(name) = &update.name {
            home::validate_name(name)?;
            if self.duplicate_name(name, Some(&record.id))?.is_some() {
                return Err(BotError::invalid(format!(
                    "a bot named '{name}' already exists"
                )));
            }
        }
        if let Some(purpose) = &update.purpose {
            home::validate_purpose(purpose)?;
        }
        if let Some(agent) = &update.agent {
            validate_command(&agent.command)?;
        }
        validate_option("model", update.model.as_deref())?;
        validate_option("effort", update.effort.as_deref())?;
        // Write the file first so a failed write leaves the record unchanged.
        if update.name.is_some() || update.purpose.is_some() {
            let bots_home = BotsHome::at(&record.home_path)?;
            if let Some(purpose) = &update.purpose {
                let name = update.name.as_deref().unwrap_or(&record.name);
                let purpose = if purpose == home::NO_PURPOSE {
                    ""
                } else {
                    purpose
                };
                bots_home.write_soul(name, purpose)?;
            } else if let Some(name) = &update.name {
                bots_home.rename_soul(name)?;
            }
        }
        let changes = BotChanges {
            name: update.name.clone(),
            agent_id: update.agent.as_ref().map(|agent| agent.id.clone()),
            agent_label: update.agent.as_ref().map(|agent| agent.label.clone()),
            agent_command: update.agent.as_ref().map(|agent| agent.command.clone()),
            extra_args: update.extra_args,
            permission_mode: update.permission_mode,
            model: update.model,
            effort: update.effort,
            paused: update.paused,
        };
        let updated = self.store.update_bot(&record.id, changes)?;
        let launch_mode_changed = record.permission_mode != updated.permission_mode
            && launch::spec_for(&updated.agent_id).is_some_and(|spec| {
                [record.permission_mode, updated.permission_mode]
                    .into_iter()
                    .any(|mode| {
                        spec.application(mode)
                            .is_some_and(launch::ModeApply::at_launch)
                    })
            });
        if record.agent_id != updated.agent_id
            || record.agent_command != updated.agent_command
            || record.extra_args != updated.extra_args
            || launch_mode_changed
        {
            self.chats.restart_bot(&updated)?;
        }
        if record.paused && !updated.paused {
            self.chats.resume_requests_for(&updated)?;
        }
        let mut info = updated.info();
        info.purpose = self.purpose(&info);
        self.emit(Event::BotUpdated { bot: info.clone() });
        Ok(info)
    }

    /// Stop the bot's turns, optionally remove its home, then remove the
    /// record. A failed home removal keeps the record so the delete can be
    /// retried.
    pub async fn delete(&self, bot_id: &str, delete_home: bool) -> Result<(), BotError> {
        let _admission = self.project_admission.lock().await;
        let record = self.bot(bot_id)?;
        if TeamRuns::bot_referenced(&self.store, bot_id)? {
            return Err(BotError::invalid(
                "stop the active team run before deleting this bot",
            ));
        }
        if ProjectRuns::by_bot(&self.store, bot_id)?
            .iter()
            .any(|run| run.status.active())
        {
            return Err(BotError::invalid(
                "stop the active project run before deleting this bot",
            ));
        }
        self.chats.fail_requests_to(bot_id, "the bot was deleted")?;
        self.chats.stop_bot(bot_id, DELETE_WAIT).await;
        if delete_home {
            let bots_home = BotsHome::at(&record.home_path)?;
            bots_home.remove()?;
        }
        self.store.delete_bot(bot_id)?;
        // The empty folder its team chat agent ran in.
        let _ = std::fs::remove_dir_all(self.home.join("bot-team-members").join(bot_id));
        Ok(())
    }

    pub fn chat_open(&self, bot_id: &str) -> Result<BotChat, BotError> {
        let bot = self.bot(bot_id)?;
        self.chats.open_chat(&bot)
    }

    pub async fn start_project_run(
        self: &Arc<Self>,
        input: BotProjectRunInput,
    ) -> Result<BotProjectRun, BotError> {
        let _admission = self.project_admission.lock().await;
        if let Some(run) = ProjectRuns::replay(&self.store, &input)? {
            return Ok(run);
        }
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(BotError::internal("the daemon is shutting down"));
        }
        let bot = ProjectRuns::effective_bot(self.bot(&input.bot_id)?)?;
        if TeamRuns::bot_claimed(&self.store, &input.bot_id)? {
            return Err(BotError::invalid("this bot is executing a team stage"));
        }
        if bot.paused {
            return Err(BotError::invalid("the bot is paused"));
        }
        let home = self.home.clone();
        let target = input.clone();
        let checkout = tokio::task::spawn_blocking(move || ProjectRuns::resolve(&home, &target))
            .await
            .map_err(|e| BotError::internal(e.to_string()))??;
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(BotError::internal("the daemon is shutting down"));
        }
        let run = ProjectRuns::reserve(&self.store, &self.home, &input, &checkout.base_sha)?;
        self.emit(Event::BotProjectRunChanged { run: run.clone() });
        let worker_run = run.clone();
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let setup_run = worker_run.clone();
            let home = service.home.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                ProjectRuns::create_checkout(&home, &checkout, &setup_run)
            })
            .await
            .map_err(|e| BotError::internal(e.to_string()))
            .and_then(|result| result);
            let _admission = service.project_admission.lock().await;
            if service.shutting_down.load(Ordering::Acquire) {
                return;
            }
            let started = prepared.and_then(|()| {
                service.chats.start_project(
                    bot,
                    worker_run.clone(),
                    format!("{}\n\nDone means: {}", input.brief, input.done_means),
                )
            });
            if let Err(error) = started {
                if let Ok(run) = ProjectRuns::transition(
                    &service.store,
                    &worker_run,
                    BotProjectRunStatus::Failed,
                    Some(error.message),
                ) {
                    service.emit(Event::BotProjectRunChanged { run });
                }
            }
        });
        Ok(run)
    }

    pub fn project_runs(&self, bot_id: &str) -> Result<Vec<BotProjectRun>, BotError> {
        self.bot(bot_id)?;
        ProjectRuns::by_bot(&self.store, bot_id)
    }

    pub(crate) fn check_team_shutdown(&self) -> Result<(), BotError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(BotError::internal("the daemon is shutting down"));
        }
        Ok(())
    }

    pub(crate) fn resolve_team_selection(
        &self,
        team: &TeamSelection,
    ) -> Result<(TeamRoles<TeamRoleSnapshot>, Option<TeamPresetSource>), BotError> {
        let TeamSelection::AdHoc { bots } = team else {
            let TeamSelection::Preset {
                preset_id,
                revision,
            } = team
            else {
                unreachable!()
            };
            let preset = TeamPresets::read(&self.store, preset_id, *revision)?;
            if preset.roles.iter().any(|(_, role)| role.bot_id.is_empty()) {
                return Err(BotError::invalid(
                    "assign a lead, Dev and QA in the team before starting a task",
                ));
            }
            return Ok((
                preset.roles,
                Some(TeamPresetSource {
                    id: preset.id,
                    name: preset.name,
                    revision: preset.revision,
                }),
            ));
        };
        let role = |id: &str| -> Result<TeamRoleSnapshot, BotError> {
            let bot = self.bot(id)?;
            Ok(TeamRoleSnapshot {
                bot_id: bot.id,
                name: bot.name,
                guidance: String::new(),
            })
        };
        Ok((
            TeamRoles {
                pm: role(&bots.pm)?,
                dev: role(&bots.dev)?,
                qa: role(&bots.qa)?,
            },
            None,
        ))
    }

    pub async fn start_team_run(
        self: &Arc<Self>,
        input: BotTeamRunInput,
    ) -> Result<BotTeamRun, BotError> {
        TeamRuns::start(self, input).await
    }

    pub fn team_runs(&self, before: Option<i64>) -> Result<serde_json::Value, BotError> {
        TeamRuns::list(&self.store, before)
    }

    pub fn team_run(
        &self,
        id: &str,
        attempt: Option<&str>,
        before: Option<i64>,
        index: Option<u32>,
        diff: bool,
    ) -> Result<serde_json::Value, BotError> {
        use serde_json::json;
        if diff {
            return Ok(json!(TeamRuns::diff(&self.store, id)?));
        }
        match attempt {
            Some(attempt) => Ok(json!(TeamRuns::evidence(
                self,
                id,
                attempt,
                before,
                index.unwrap_or_default()
            )?)),
            None => Ok(json!(TeamRuns::detail(&self.store, id)?)),
        }
    }

    pub async fn act_on_team_run(
        self: &Arc<Self>,
        key: String,
        id: String,
        revision: u64,
        action: TeamRunAction,
    ) -> Result<BotTeamRun, BotError> {
        TeamRuns::act(self, key, id, revision, action).await
    }

    pub fn team_presets(&self, before: Option<i64>) -> Result<serde_json::Value, BotError> {
        TeamPresets::list(self, before)
    }

    pub async fn act_on_team_preset(
        &self,
        action: TeamPresetAction,
    ) -> Result<serde_json::Value, BotError> {
        let _admission = self.project_admission.lock().await;
        let _names = self.name_admission.lock().unwrap();
        self.check_team_shutdown()?;
        TeamPresets::act(self, action)
    }

    pub fn team_threads(
        &self,
        team_id: &str,
        before: Option<i64>,
    ) -> Result<serde_json::Value, BotError> {
        TeamChat::list(&self.store, team_id, before)
    }

    /// The bot's linked projects and an optional preview of a registered project.
    pub fn skill_projects(
        &self,
        bot_id: &str,
        preview: Option<&str>,
    ) -> Result<BotSkillProjectsView, BotError> {
        let bot = self.bot(bot_id)?;
        crate::project_skills::view(&self.store, &self.home, &bot, preview)
    }

    /// One atomic link or unlink, answered with the updated view.
    pub fn set_skill_project(
        &self,
        bot_id: &str,
        project_id: &str,
        linked: bool,
    ) -> Result<BotSkillProjectsView, BotError> {
        let bot = self.bot(bot_id)?;
        crate::project_skills::set(&self.store, &self.home, &bot.id, project_id, linked)?;
        crate::project_skills::view(&self.store, &self.home, &bot, None)
    }

    /// A project's skill metadata for a thread draft, without saving anything.
    pub fn preview_thread_skill_project(
        &self,
        project_id: &str,
    ) -> Result<BotSkillProject, BotError> {
        crate::project_skills::preview_thread_project(&self.home, project_id)
    }

    /// Turns a project thread's skills on or off and announces the thread change.
    pub fn team_thread_set_project_skills(
        &self,
        thread_id: &str,
        enabled: bool,
    ) -> Result<TeamThread, BotError> {
        let thread = TeamChat::set_project_skills(&self.store, thread_id, enabled)?;
        self.emit_thread(thread_id);
        Ok(thread)
    }

    pub fn team_thread(
        &self,
        thread_id: &str,
        before_seq: Option<i64>,
    ) -> Result<TeamThreadDetail, BotError> {
        self.team_chat.open(&self.store, thread_id, before_seq)
    }

    pub fn team_worker_list(&self, thread_id: &str) -> Result<Vec<TeamWorker>, BotError> {
        crate::team_chat::read_thread(&self.store, thread_id)?;
        team_workers::list_workers(&self.store, thread_id)
    }

    pub fn team_worker_show(
        &self,
        thread_id: &str,
        worker_ref: &str,
    ) -> Result<(TeamWorker, Vec<TeamDispatch>), BotError> {
        let worker = team_workers::worker_by_ref(&self.store, thread_id, worker_ref)?;
        let dispatches = team_workers::list_dispatches(&self.store, thread_id)?
            .into_iter()
            .filter(|dispatch| dispatch.worker_id == worker.id)
            .collect();
        Ok((worker, dispatches))
    }

    pub fn team_worker_read(&self, thread_id: &str, worker_ref: &str) -> Result<String, BotError> {
        team_workers::read_worker_output(&self.store, thread_id, worker_ref)
    }

    pub fn team_worker_send(
        self: &Arc<Self>,
        thread_id: &str,
        to: &str,
        message: &str,
        request_id: &str,
    ) -> Result<Vec<TeamWorker>, BotError> {
        let workers = team_workers::team_worker_send(self, thread_id, to, message, request_id)?;
        self.emit_thread(thread_id);
        Ok(workers)
    }

    pub fn team_worker_follow_up(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
        message: &str,
        request_id: &str,
    ) -> Result<WorkerFollowUp, BotError> {
        let follow_up =
            team_workers::team_worker_follow_up(self, thread_id, worker_ref, message, request_id)?;
        self.emit_thread(thread_id);
        Ok(follow_up)
    }

    pub fn team_task_create(
        &self,
        thread_id: &str,
        title: &str,
        spec: &str,
        depends_on: &[String],
    ) -> Result<TeamTask, BotError> {
        let task = team_tasks::create(&self.store, thread_id, title, spec, depends_on)?;
        self.emit_thread(thread_id);
        Ok(task)
    }

    pub fn team_task_list(&self, thread_id: &str) -> Result<Vec<TeamTask>, BotError> {
        team_tasks::list_tasks(&self.store, thread_id)
    }

    pub fn team_task_show(&self, thread_id: &str, task_id: &str) -> Result<TeamTask, BotError> {
        team_tasks::show_task(&self.store, thread_id, task_id)
    }

    /// `Some(reason)` blocks an open task; `None` clears a lead block.
    pub fn team_task_update(
        &self,
        thread_id: &str,
        task_id: &str,
        block_reason: Option<String>,
    ) -> Result<TeamTask, BotError> {
        let task = team_tasks::update(&self.store, thread_id, task_id, block_reason)?;
        self.emit_thread(thread_id);
        Ok(task)
    }

    // Internal stored-state changes for the dispatcher; no caller until it lands.
    #[allow(dead_code)]
    pub(crate) fn team_task_mark_dispatched(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<TeamTask, BotError> {
        self.team_task_step(thread_id, task_id, team_tasks::Move::Dispatch)
    }

    #[allow(dead_code)]
    pub(crate) fn team_task_mark_completed(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<TeamTask, BotError> {
        self.team_task_step(thread_id, task_id, team_tasks::Move::Complete)
    }

    #[allow(dead_code)]
    pub(crate) fn team_task_mark_failed(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<TeamTask, BotError> {
        self.team_task_step(thread_id, task_id, team_tasks::Move::Fail)
    }

    #[allow(dead_code)]
    pub(crate) fn team_task_return_to_ready(
        &self,
        thread_id: &str,
        task_id: &str,
    ) -> Result<TeamTask, BotError> {
        self.team_task_step(thread_id, task_id, team_tasks::Move::Requeue)
    }

    #[allow(dead_code)]
    fn team_task_step(
        &self,
        thread_id: &str,
        task_id: &str,
        step: team_tasks::Move,
    ) -> Result<TeamTask, BotError> {
        let task = team_tasks::transition(&self.store, thread_id, task_id, step)?;
        self.emit_thread(thread_id);
        Ok(task)
    }

    pub fn team_gate_create(
        &self,
        thread_id: &str,
        task_id: &str,
        question: &str,
        options: &[String],
    ) -> Result<TeamGate, BotError> {
        let gate = team_tasks::create_gate(&self.store, thread_id, task_id, question, options)?;
        self.emit_thread(thread_id);
        Ok(gate)
    }

    pub fn team_gate_resolve(
        &self,
        thread_id: &str,
        gate_id: &str,
        resolution: &str,
    ) -> Result<TeamGate, BotError> {
        let gate = team_tasks::resolve_gate(&self.store, thread_id, gate_id, resolution)?;
        self.emit_thread(thread_id);
        Ok(gate)
    }

    pub async fn team_worker_start(&self, start: WorkerStart) -> Result<WorkerReceipt, BotError> {
        let thread_id = start.thread_id.clone();
        let receipt = team_workers::team_worker_start(self, start).await?;
        self.emit_thread(&thread_id);
        Ok(receipt)
    }

    fn dispatch_status(&self, thread_id: &str, dispatch_id: &str) -> Option<TeamDispatchStatus> {
        let conn = self.store.lock().ok()?;
        team_dispatch::find_dispatch(&conn, thread_id, dispatch_id)
            .ok()
            .map(|dispatch| dispatch.status)
    }

    /// Wakes the lead once when a worker leaves an open status (running or waiting).
    fn wake_lead_after(
        self: &Arc<Self>,
        thread_id: &str,
        dispatch: &protocol::team::TeamDispatch,
        before: Option<TeamDispatchStatus>,
    ) {
        let open = matches!(
            before,
            Some(TeamDispatchStatus::Running | TeamDispatchStatus::WaitingForLead)
        );
        if open && before != Some(dispatch.status) {
            crate::team_chat::wake_lead(self, thread_id, &dispatch.worker_id);
        }
    }

    pub fn team_dispatch_done(
        self: &Arc<Self>,
        thread_id: &str,
        dispatch_id: &str,
        outcome: DispatchOutcome,
        summary: &str,
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let before = self.dispatch_status(thread_id, dispatch_id);
        let (dispatch, settled) =
            team_dispatch::report_done(&self.store, thread_id, dispatch_id, outcome, summary)?;
        self.emit_thread(thread_id);
        team_workers::sweep_ad_hoc_homes_soon(self, thread_id);
        if settled && dispatch.status == TeamDispatchStatus::Succeeded {
            self.team_chat
                .credit_completed(thread_id, &dispatch.worker_id);
        }
        self.wake_lead_after(thread_id, &dispatch, before);
        Ok(dispatch)
    }

    pub fn team_dispatch_ended_without_report(
        self: &Arc<Self>,
        thread_id: &str,
        dispatch_id: &str,
        final_text: &str,
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let before = self.dispatch_status(thread_id, dispatch_id);
        let dispatch = team_dispatch::team_dispatch_ended_without_report(
            &self.store,
            thread_id,
            dispatch_id,
            final_text,
        )?;
        self.emit_thread(thread_id);
        team_workers::sweep_ad_hoc_homes_soon(self, thread_id);
        self.wake_lead_after(thread_id, &dispatch, before);
        Ok(dispatch)
    }

    pub fn team_dispatch_ask(
        self: &Arc<Self>,
        thread_id: &str,
        dispatch_id: &str,
        question: &str,
        options: &[String],
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let before = self.dispatch_status(thread_id, dispatch_id);
        let dispatch = team_dispatch::team_dispatch_ask(
            &self.store,
            thread_id,
            dispatch_id,
            question,
            options,
        )?;
        self.emit_thread(thread_id);
        self.wake_lead_after(thread_id, &dispatch, before);
        Ok(dispatch)
    }

    /// The worker whose open question `question_id` is, in `thread_id`.
    pub fn team_question_worker(
        &self,
        thread_id: &str,
        question_id: &str,
    ) -> Result<String, BotError> {
        let conn = self.store.lock()?;
        let found = rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT d.worker_id FROM bot_team_questions q
             JOIN bot_team_dispatches d ON d.thread_id=q.thread_id AND d.id=q.dispatch_id
             WHERE q.thread_id=?1 AND q.id=?2 AND q.answer IS NULL",
            rusqlite::params![thread_id, question_id],
            |row| row.get::<_, String>(0),
        ))?;
        found.ok_or_else(|| BotError::not_found(format!("question {question_id} is not open")))
    }

    pub fn team_worker_reply(
        self: &Arc<Self>,
        thread_id: &str,
        worker_id: &str,
        answer: &str,
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let dispatch = crate::team_workers::team_worker_reply(self, thread_id, worker_id, answer)?;
        self.emit_thread(thread_id);
        Ok(dispatch)
    }

    pub fn team_worker_launch(
        self: &Arc<Self>,
        thread_id: &str,
        worker_id: &str,
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let dispatch = crate::team_workers::team_worker_launch(self, thread_id, worker_id)?;
        self.emit_thread(thread_id);
        Ok(dispatch)
    }

    /// Settles a dispatch the daemon ended itself; never wakes the lead.
    pub(crate) fn team_dispatch_ended(
        self: &Arc<Self>,
        thread_id: &str,
        dispatch_id: &str,
        ended: crate::team_dispatch::Ended,
        note: &str,
    ) -> Result<protocol::team::TeamDispatch, BotError> {
        let dispatch =
            team_dispatch::team_dispatch_ended(&self.store, thread_id, dispatch_id, ended, note)?;
        self.emit_thread(thread_id);
        team_workers::sweep_ad_hoc_homes_soon(self, thread_id);
        Ok(dispatch)
    }

    pub fn team_worker_stop(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
    ) -> Result<TeamWorker, BotError> {
        let worker = crate::team_workers::team_worker_stop(self, thread_id, worker_ref)?;
        self.emit_thread(thread_id);
        Ok(worker)
    }

    pub fn team_worker_abandon(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
    ) -> Result<TeamWorker, BotError> {
        let worker = crate::team_workers::team_worker_abandon(self, thread_id, worker_ref)?;
        self.emit_thread(thread_id);
        team_workers::sweep_ad_hoc_homes_soon(self, thread_id);
        Ok(worker)
    }

    pub fn team_worker_clear(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
    ) -> Result<TeamWorker, BotError> {
        let worker = crate::team_workers::team_worker_clear(self, thread_id, worker_ref)?;
        self.emit_thread(thread_id);
        Ok(worker)
    }

    pub fn team_worker_open(
        &self,
        thread_id: &str,
        worker_ref: &str,
        before_seq: Option<i64>,
        diff: bool,
    ) -> Result<TeamWorkerOpen, BotError> {
        crate::team_workers::team_worker_open(
            &self.home,
            &self.store,
            thread_id,
            worker_ref,
            before_seq,
            diff,
        )
    }

    pub fn team_worker_verify(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
    ) -> Result<TeamWorkerVerifyReceipt, BotError> {
        let receipt = crate::team_workers::team_worker_verify(self, thread_id, worker_ref)?;
        self.emit_thread(thread_id);
        Ok(receipt)
    }

    pub fn team_worker_accept(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
        sha: &str,
    ) -> Result<TeamWorker, BotError> {
        let worker = crate::team_workers::team_worker_accept(self, thread_id, worker_ref, sha)?;
        self.emit_thread(thread_id);
        Ok(worker)
    }

    pub fn team_worker_permission_answer(
        self: &Arc<Self>,
        thread_id: &str,
        worker_ref: &str,
        prompt_id: &str,
        allow: bool,
        reason: &str,
    ) -> Result<(), BotError> {
        crate::team_workers::team_worker_permission_answer(
            self, thread_id, worker_ref, prompt_id, allow, reason,
        )?;
        self.emit_thread(thread_id);
        Ok(())
    }

    /// Queues one lead turn after an owner gate resolution, on the window of the
    /// owner post that started the task's worker.
    pub fn wake_lead_for_task(self: &Arc<Self>, thread_id: &str, task_id: &str) {
        crate::team_chat::TeamChat::wake_lead_for_task(self, thread_id, task_id);
    }

    fn emit_thread(&self, thread_id: &str) {
        if let Some(event) = TeamChat::thread_event(&self.store, thread_id) {
            self.emit(event);
        }
    }

    pub fn team_thread_post(
        self: &Arc<Self>,
        team_id: &str,
        thread_id: Option<&str>,
        message_id: &str,
        text: &str,
        project_id: Option<&str>,
        project_skills_disabled: bool,
    ) -> Result<serde_json::Value, BotError> {
        TeamChat::post(
            self,
            team_id,
            thread_id,
            message_id,
            text,
            project_id,
            project_skills_disabled,
        )
    }

    pub fn team_thread_stop(self: &Arc<Self>, thread_id: &str) -> Result<(), BotError> {
        TeamChat::stop(self, thread_id)
    }

    pub fn team_thread_set_target(
        &self,
        team_id: &str,
        thread_id: &str,
        target: &TeamTarget,
        trust: bool,
    ) -> Result<TeamThreadDetail, BotError> {
        self.team_chat
            .set_target(self, team_id, thread_id, target, trust)
    }

    pub fn team_thread_start_settings(
        &self,
        team_id: &str,
        project_id: Option<&str>,
    ) -> Result<serde_json::Value, BotError> {
        TeamChat::start_settings(self, team_id, project_id)
    }

    /// The thread event that accompanies a linked run's change, so a client
    /// watching only the thread refreshes it too.
    pub fn team_run_thread_event(&self, run_id: &str) -> Option<Event> {
        let thread_id = TeamRuns::thread_id(&self.store, run_id).ok()??;
        TeamChat::thread_event(&self.store, &thread_id)
    }

    pub fn project_run(&self, bot_id: &str, id: &str) -> Result<BotProjectRunDetail, BotError> {
        let run = ProjectRuns::read(&self.store, bot_id, id)?;
        let chat = self.chats.open_chat_at(&self.bot(bot_id)?, &run.chat_id)?;
        Ok(BotProjectRunDetail { run, chat })
    }

    pub fn chat_history(
        &self,
        bot_id: &str,
        chat_id: &str,
        before_seq: Option<i64>,
        limit: Option<u32>,
    ) -> Result<BotChatHistory, BotError> {
        let bot = self.bot(bot_id)?;
        self.chats.history(&bot, chat_id, before_seq, limit)
    }

    pub fn chat_send(&self, bot_id: &str, chat_id: &str, text: &str) -> Result<String, BotError> {
        let bot = self.bot(bot_id)?;
        self.chats.send(&bot, chat_id, text)
    }

    pub fn chat_cancel(&self, bot_id: &str, chat_id: &str) -> Result<(), BotError> {
        let bot = self.bot(bot_id)?;
        self.chats.cancel(&bot, chat_id)
    }

    pub fn permission_answer(
        &self,
        bot_id: &str,
        chat_id: &str,
        request_id: &str,
        option_id: Option<&str>,
        for_worker: bool,
    ) -> Result<(), BotError> {
        let bot = self.bot(bot_id)?;
        if for_worker {
            self.chats
                .answer_for_worker(&bot, chat_id, request_id, option_id)
        } else {
            self.chats.answer(&bot, chat_id, request_id, option_id)
        }
    }

    pub fn items(&self, bot_id: &str, include_closed: bool) -> Result<Vec<BotItem>, BotError> {
        self.bot(bot_id)?;
        self.store.items(bot_id, include_closed)
    }

    pub fn item_detail(&self, bot_id: &str, number: i64) -> Result<BotItemDetail, BotError> {
        self.bot(bot_id)?;
        item::detail(&self.store, bot_id, number)
    }

    pub fn add_item(
        &self,
        bot_id: &str,
        title: &str,
        description: Option<&str>,
        done_means: Option<&str>,
        author: Author,
    ) -> Result<BotItem, BotError> {
        self.bot(bot_id)?;
        let item = item::add(
            &self.store,
            bot_id,
            title,
            description.unwrap_or(""),
            done_means.unwrap_or(""),
            author,
        )?;
        self.emit(Event::BotItemUpdated { item: item.clone() });
        Ok(item)
    }

    pub fn set_item(
        &self,
        bot_id: &str,
        number: i64,
        status: Option<ItemStatus>,
        comment: Option<&str>,
        author: Author,
    ) -> Result<BotItem, BotError> {
        self.bot(bot_id)?;
        let item = item::set(&self.store, bot_id, number, status, comment, author)?;
        self.emit(Event::BotItemUpdated { item: item.clone() });
        Ok(item)
    }

    pub fn comment_item(
        &self,
        bot_id: &str,
        number: i64,
        text: &str,
        author: Author,
    ) -> Result<BotItem, BotError> {
        self.bot(bot_id)?;
        let item = item::comment(&self.store, bot_id, number, text, author)?;
        self.emit(Event::BotItemUpdated { item: item.clone() });
        Ok(item)
    }

    fn home_of(&self, bot_id: &str) -> Result<BotsHome, BotError> {
        let bot = self.bot(bot_id)?;
        BotsHome::at(&bot.home_path)
    }

    pub fn memory_list(&self, bot_id: &str) -> Result<String, BotError> {
        item::memory_list(&self.home_of(bot_id)?)
    }

    pub fn memory_forget(&self, bot_id: &str, fact: &str) -> Result<String, BotError> {
        item::memory_forget(&self.home_of(bot_id)?, fact)
    }

    /// The capability's bot and turn, for `gokoc bot status`.
    pub fn cli_status(&self, caller: &BotCaller) -> Result<BotCliStatus, BotError> {
        let bot = self.bot(&caller.bot_id)?;
        let mut info = bot.info();
        info.purpose = self.purpose(&info);
        Ok(BotCliStatus {
            bot: info,
            chat_id: caller.chat_id.clone(),
            turn_id: caller.turn_id.clone(),
        })
    }

    /// Send a request from a bot turn to the bot `to` names.
    pub fn request_send(
        &self,
        caller: &BotCaller,
        to: &str,
        purpose: BotRequestPurpose,
        text: &str,
    ) -> Result<BotRequestReceipt, BotError> {
        let sender = self.bot(&caller.bot_id)?;
        let target = crate::request::resolve_target(&self.store.bots()?, to)?.clone();
        self.chats.send_request(
            &sender,
            &caller.chat_id,
            &caller.turn_id,
            &target,
            purpose,
            text,
        )
    }

    /// The roster `gokoc bot list` prints: no home paths, commands, or tokens.
    pub fn cli_roster(&self) -> Result<BotCliRoster, BotError> {
        let bots = self
            .store
            .bots()?
            .into_iter()
            .map(|bot| {
                let turn = self.chats.turn(&bot.chat_id).map(|turn| turn.status);
                let needs_you = self.chats.needs_you(&bot);
                BotCliBot {
                    name: bot.name,
                    agent_label: bot.agent_label,
                    paused: bot.paused,
                    turn,
                    needs_you,
                }
            })
            .collect();
        Ok(BotCliRoster { bots })
    }

    /// Start the queued requests a previous daemon left behind.
    pub fn resume_requests(&self) -> Result<(), BotError> {
        self.chats.resume_requests()
    }

    pub async fn agent_options(
        &self,
        agent: BotAgent,
        refresh: bool,
    ) -> Result<BotAgentOptions, BotError> {
        self.options.get(agent, refresh).await
    }

    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        drop(self.project_admission.lock().await);
        self.options.shutdown().await;
        self.chats.shutdown().await;
        TeamRuns::drain_on_shutdown(&self.store).await;
    }
}

fn validate_command(command: &str) -> Result<(), BotError> {
    if !command.is_empty() {
        app_core::acp::parse_command(command).map_err(|error| {
            BotError::invalid(format!("the agent command is invalid: {}", error.message))
        })?;
    }
    Ok(())
}

pub(crate) fn validate_option(label: &str, value: Option<&str>) -> Result<(), BotError> {
    if value.is_some_and(|value| value.len() > 256 || value.chars().any(char::is_control)) {
        return Err(BotError::invalid(format!(
            "{label} must not exceed 256 bytes or contain control characters"
        )));
    }
    Ok(())
}

pub(crate) fn normalized_name(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.to_lowercase().nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::BotService;
    use crate::capability::BotCaller;
    use crate::home::BotsHome;
    use crate::store::BotChanges;
    use app_core::test_support::TempDir;
    use protocol::bot::{
        Author, BotAgent, BotCreate, BotRequestPurpose, BotUpdate, ItemStatus, PermissionMode,
    };
    use protocol::message::ErrorCode;
    use std::path::Path;
    #[cfg(unix)]
    use std::time::Duration;

    fn create(name: &str) -> BotCreate {
        BotCreate {
            name: name.into(),
            purpose: "Watch the repo".into(),
            agent: BotAgent {
                id: "codex".into(),
                label: "Fake".into(),
                command: "python3 fake".into(),
            },
            extra_args: vec![],
            permission_mode: PermissionMode::Ask,
            model: None,
            effort: None,
        }
    }

    fn service(temp: &TempDir) -> BotService {
        BotService::open(temp.path()).unwrap()
    }

    #[test]
    fn a_duplicate_name_is_refused_and_a_slug_collision_gets_a_suffix() {
        let temp = TempDir::new("bot-service-names");
        let service = service(&temp);
        let first = service.create(create("Scout")).unwrap();
        assert_eq!(first.slug, "scout");
        let duplicate = service.create(create("scout")).unwrap_err();
        assert!(duplicate.message.contains("already exists"));

        let second = create("Scout!");
        // "Scout!" and "Scout" both slugify to scout; the name differs so the
        // record is allowed and the folder gets -2.
        let second = service.create(second).unwrap();
        assert_eq!(second.slug, "scout-2");
        assert!(Path::new(&second.home_path).is_dir());
        assert!(Path::new(&first.home_path).is_dir());
    }

    #[test]
    fn duplicate_names_are_compared_after_unicode_normalization() {
        let temp = TempDir::new("bot-service-unicode");
        let service = service(&temp);
        service.create(create("Élodie")).unwrap();
        let case = service.create(create("élodie")).unwrap_err();
        assert!(case.message.contains("already exists"));
        let decomposed = service.create(create("E\u{301}lodie")).unwrap_err();
        assert!(decomposed.message.contains("already exists"));
    }

    #[test]
    fn an_invalid_agent_command_is_refused() {
        let temp = TempDir::new("bot-service-command");
        let service = service(&temp);
        let mut create = create("Scout");
        create.agent.command = "python3 \"unbalanced".into();
        let error = service.create(create).unwrap_err();
        assert!(error.message.contains("invalid"));
        assert!(service.list().unwrap().is_empty());
    }

    #[test]
    fn create_writes_the_record_chat_and_home_together() {
        let temp = TempDir::new("bot-service-create");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        let record = service.bot(&info.id).unwrap();
        assert_eq!(record.name, "Scout");
        let chat = service.store().home_chat(&info.id).unwrap().unwrap();
        assert_eq!(chat.id, info.chat_id);
        assert!(BotsHome::at(&info.home_path)
            .unwrap()
            .read_soul()
            .unwrap()
            .contains("Scout"));
        assert!(service.store().path().is_file());
    }

    #[test]
    fn update_rewrites_the_soul_and_follows_an_agent_command() {
        let temp = TempDir::new("bot-service-update");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        let updated = service
            .update(BotUpdate {
                bot_id: info.id.clone(),
                name: Some("Scout Two".into()),
                purpose: Some("Watch more".into()),
                agent: Some(BotAgent {
                    id: "codex".into(),
                    label: "Fake".into(),
                    command: "python3 fake --new".into(),
                }),
                extra_args: Some(vec!["--flag".into()]),
                permission_mode: Some(PermissionMode::ReadOnly),
                paused: Some(true),
                model: None,
                effort: None,
            })
            .unwrap();
        assert_eq!(updated.name, "Scout Two");
        assert!(updated.paused);
        assert_eq!(updated.extra_args, vec!["--flag".to_owned()]);
        let home = BotsHome::at(&updated.home_path).unwrap();
        assert!(home.read_soul().unwrap().contains("# Scout Two"));
        assert!(home.read_soul().unwrap().contains("Watch more"));
        assert_eq!(
            service.bot(&info.id).unwrap().agent_command,
            "python3 fake --new"
        );
        let other = service.create(create("Other")).unwrap();
        let duplicate = service
            .update(BotUpdate {
                bot_id: info.id,
                name: Some(other.name.clone()),
                ..BotUpdate::default()
            })
            .unwrap_err();
        assert!(duplicate.message.contains("already exists"));
    }

    #[test]
    fn a_rename_keeps_a_multi_paragraph_soul_body() {
        let temp = TempDir::new("bot-service-rename-soul");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        let home = BotsHome::at(&info.home_path).unwrap();
        let soul = format!("# Scout\n\n{}\n", "First paragraph.\n\nSecond paragraph.");
        std::fs::write(home.soul_path().unwrap(), &soul).unwrap();
        let renamed = service
            .update(BotUpdate {
                bot_id: info.id.clone(),
                name: Some("Scout Two".into()),
                ..BotUpdate::default()
            })
            .unwrap();
        assert_eq!(renamed.name, "Scout Two");
        assert_eq!(
            home.read_soul().unwrap(),
            "# Scout Two\n\nFirst paragraph.\n\nSecond paragraph.\n"
        );
    }

    #[test]
    fn items_and_memory_round_trip_through_the_service() {
        let temp = TempDir::new("bot-service-items");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        let item = service
            .add_item(
                &info.id,
                "Check CI",
                Some("all green"),
                Some("CI passes"),
                Author::Bot,
            )
            .unwrap();
        service
            .set_item(
                &info.id,
                item.number,
                Some(ItemStatus::NeedsYou),
                None,
                Author::Bot,
            )
            .unwrap();
        let list = service.list().unwrap();
        assert_eq!(list[0].needs_you, 1);
        service
            .comment_item(&info.id, item.number, "owner note", Author::Owner)
            .unwrap();
        let detail = service.item_detail(&info.id, item.number).unwrap();
        assert_eq!(detail.events.len(), 3);
        service
            .memory_forget(&info.id, "absent")
            .expect_err("nothing to forget");

        let home = BotsHome::at(&info.home_path).unwrap();
        home.write_memory("a fact\n").unwrap();
        assert_eq!(service.memory_list(&info.id).unwrap(), "a fact\n");
        assert_eq!(service.memory_forget(&info.id, "fact").unwrap(), "a fact");
    }

    #[tokio::test]
    async fn delete_keeps_the_record_when_the_home_cannot_be_removed() {
        let temp = TempDir::new("bot-service-delete");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        // Replace the home folder with a file: removal fails, the record stays.
        std::fs::remove_dir_all(&info.home_path).unwrap();
        std::fs::write(&info.home_path, "not a folder").unwrap();
        let error = service.delete(&info.id, true).await.unwrap_err();
        assert!(error.message.contains("not a folder") || error.message.contains("cannot remove"));
        assert!(service.bot(&info.id).is_ok());

        // Without deleting the home, the record goes.
        service.delete(&info.id, false).await.unwrap();
        assert!(service.bot(&info.id).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_stops_a_live_turn() {
        let temp = TempDir::new("bot-service-delete-turn");
        let service = service(&temp);
        let mut create = create("Scout");
        create.agent.command = format!(
            "FAKE_ACP_CASE=cancel_once python3 {}",
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../app-core/tests/fixtures/fake_acp_agent.py")
                .display()
        );
        let info = service.create(create).unwrap();
        let _ = service.chat_send(&info.id, &info.chat_id, "hello").unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        service.delete(&info.id, false).await.unwrap();
        assert!(service.bot(&info.id).is_err());
        assert!(service.chats().turn(&info.chat_id).is_none());
    }

    #[test]
    fn request_send_resolves_the_target_by_name() {
        let temp = TempDir::new("bot-service-request-send");
        let service = service(&temp);
        let sender = service.create(create("Scout")).unwrap();
        service.create(create("Coder 1")).unwrap();
        let caller = BotCaller {
            bot_id: sender.id.clone(),
            chat_id: sender.chat_id.clone(),
            turn_id: "turn-1".into(),
            scope: crate::capability::CallerScope::Home,
        };

        let error = service
            .request_send(&caller, "coder 1", BotRequestPurpose::Question, "Fix it")
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert_eq!(error.message, "the sending bot's turn is not running");

        let error = service
            .request_send(&caller, "Nobody", BotRequestPurpose::Question, "Fix it")
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(
            error.message,
            "there is no bot named Nobody; the bots are: Scout, Coder 1"
        );
    }

    #[test]
    fn cli_roster_lists_every_bot_without_paths() {
        let temp = TempDir::new("bot-service-roster");
        let service = service(&temp);
        service.create(create("Scout")).unwrap();
        service.create(create("Coder 1")).unwrap();

        let roster = service.cli_roster().unwrap();
        assert_eq!(roster.bots.len(), 2);
        assert_eq!(roster.bots[0].name, "Scout");
        assert_eq!(roster.bots[0].agent_label, "Fake");
        assert!(!roster.bots[0].paused);
        assert!(roster.bots[0].turn.is_none());
        assert_eq!(roster.bots[0].needs_you, 0);
        assert_eq!(roster.bots[1].name, "Coder 1");

        let json = serde_json::to_string(&roster).unwrap();
        assert!(!json.contains("home_path"));
        assert!(!json.contains("agent_command"));
    }

    #[test]
    fn a_paused_bot_is_a_store_field_the_chat_refuses() {
        let temp = TempDir::new("bot-service-paused");
        let service = service(&temp);
        let info = service.create(create("Scout")).unwrap();
        service
            .store()
            .update_bot(
                &info.id,
                BotChanges {
                    paused: Some(true),
                    ..BotChanges::default()
                },
            )
            .unwrap();
        assert!(service.bot(&info.id).unwrap().paused);
    }
}
