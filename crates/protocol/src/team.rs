//! Owner-facing Teams records. A preset is not a run or a launch spec.

use crate::bot::{BotChatHistory, PermissionMode, TurnStatus};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Pm,
    Dev,
    Qa,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamRoles<T> {
    pub pm: T,
    pub dev: T,
    pub qa: T,
}

impl<T> TeamRoles<T> {
    pub fn get(&self, role: TeamRole) -> &T {
        match role {
            TeamRole::Pm => &self.pm,
            TeamRole::Dev => &self.dev,
            TeamRole::Qa => &self.qa,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (TeamRole, &T)> {
        [
            (TeamRole::Pm, &self.pm),
            (TeamRole::Dev, &self.dev),
            (TeamRole::Qa, &self.qa),
        ]
        .into_iter()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamSelection {
    AdHoc { bots: TeamRoles<String> },
    Preset { preset_id: String, revision: u64 },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamRoleSnapshot {
    pub bot_id: String,
    pub name: String,
    pub guidance: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamPresetSource {
    pub id: String,
    pub name: String,
    pub revision: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamCheck {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotTeamRunInput {
    pub request_id: String,
    pub project_id: String,
    pub base_ref: String,
    pub team: TeamSelection,
    pub brief: String,
    pub checks: Vec<TeamCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRunStatus {
    Preparing,
    Running,
    NeedsYou,
    Stopping,
    Interrupted,
    ReadyForReview,
    Accepted,
    Cancelled,
}

impl TeamRunStatus {
    /// A run in this status keeps its thread from starting another task.
    pub fn occupies_thread(self) -> bool {
        matches!(
            self,
            Self::Preparing
                | Self::Running
                | Self::NeedsYou
                | Self::Stopping
                | Self::ReadyForReview
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamCandidate {
    pub sha: String,
    pub branch: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamQuestion {
    pub id: String,
    pub questions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotTeamRun {
    pub id: String,
    pub revision: u64,
    pub status: TeamRunStatus,
    pub project_id: String,
    pub base_ref: String,
    pub base_sha: String,
    pub roles: TeamRoles<TeamRoleSnapshot>,
    pub preset: Option<TeamPresetSource>,
    pub question: Option<TeamQuestion>,
    pub candidate: Option<TeamCandidate>,
    pub can_continue: bool,
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamRunAction {
    Answer { question_id: String, text: String },
    Continue,
    Stop,
    Accept { sha: String },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamStage {
    Pm,
    Dev,
    Checks,
    Qa,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamAttempt {
    pub id: String,
    pub stage: TeamStage,
    pub bot_id: String,
    pub chat_id: Option<String>,
    pub status: TurnStatus,
    pub path: String,
    pub sha: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamCheckOutcome {
    Exited { code: i32 },
    Signalled,
    ResultLost { reason: String },
    TimedOut,
    SpawnFailed { reason: String },
    CheckoutChanged { reason: String },
    Cancelled,
    NotRun,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamCheckResult {
    pub command: TeamCheck,
    pub executable: Option<String>,
    pub sha: String,
    pub outcome: TeamCheckOutcome,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotTeamRunDetail {
    pub run: BotTeamRun,
    pub brief: String,
    pub checks: Vec<TeamCheck>,
    pub attempts: Vec<TeamAttempt>,
    pub plan: Option<TeamBrief>,
    pub answers: Vec<(Vec<String>, String)>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamBrief {
    pub brief: String,
    pub criteria: Vec<String>,
    pub use_cases: Vec<String>,
    pub assumptions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TeamAttemptEvidence {
    pub attempt: TeamAttempt,
    pub history: Option<BotChatHistory>,
    pub check: Option<TeamCheckResult>,
    pub more_checks: bool,
    pub turn: Option<crate::bot::BotTurn>,
    pub permissions: Vec<crate::bot::BotPermission>,
}

/// One bot in a team, with the role it plays for this team only.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamMember {
    pub bot_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// This member's own instructions in team chat. Empty means the app's
    /// default for the member's place in the team (see
    /// [`default_member_instructions`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
}

/// Largest saved per-member instructions, in bytes.
pub const MEMBER_INSTRUCTIONS_CAP: usize = 4 * 1024;

/// What every team member is told by default about how to reply.
pub const DEFAULT_MEMBER_INSTRUCTIONS: &str = "\
Write @Name only when you need that member to do something or answer a question now.
Never @mention a member to acknowledge, thank, agree, confirm, or say you are standing by. If no one else needs to act, reply without any @mention.
Keep replies short and address the owner when the discussion reaches a conclusion.
Reply to the latest post that addresses you.";

/// The lead's default: the member default plus how it plans and hands out
/// code work.
pub const DEFAULT_LEAD_INSTRUCTIONS: &str = "\
Write @Name only when you need that member to do something or answer a question now.
Never @mention a member to acknowledge, thank, agree, confirm, or say you are standing by. If no one else needs to act, reply without any @mention.
Keep replies short and address the owner when the discussion reaches a conclusion.
Reply to the latest post that addresses you.
When the request needs code changes, plan it, then create tasks and start workers with the commands in the lead-workers section. \
If that section says workers are unavailable, ask the owner to press Set target in this thread's top bar and pick the project, base branch and checks.";

/// The default instructions for a member, by whether it leads the team.
pub fn default_member_instructions(lead: bool) -> &'static str {
    if lead {
        DEFAULT_LEAD_INSTRUCTIONS
    } else {
        DEFAULT_MEMBER_INSTRUCTIONS
    }
}

impl TeamMember {
    /// The instructions this member gets: its own text, or the default.
    pub fn instructions_or_default(&self, lead: bool) -> &str {
        if self.instructions.trim().is_empty() {
            default_member_instructions(lead)
        } else {
            self.instructions.trim()
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamPreset {
    pub id: String,
    pub revision: u64,
    pub name: String,
    pub roles: TeamRoles<TeamRoleSnapshot>,
    #[serde(default)]
    pub members: Vec<TeamMember>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
    #[serde(default)]
    pub lead_runs_workers: bool,
    #[serde(default)]
    pub lead_answers_prompts: bool,
    #[serde(default)]
    pub worker_agent_id: String,
    #[serde(default)]
    pub worker_model: Option<String>,
    #[serde(default)]
    pub worker_effort: Option<String>,
    #[serde(default)]
    pub worker_permission: Option<PermissionMode>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortableTeam {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub roles: TeamRoles<PortableRole>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PortableRole {
    pub name: String,
    pub purpose: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guidance: String,
    /// The member's own instructions in team chat. Empty, or missing from an
    /// older file, means the app's default for the slot.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub instructions: String,
}

impl TeamRole {
    /// The member role an imported or starter team gives this slot, which the
    /// team chat prompt shows. The owner can change it in the team settings.
    pub fn default_member_role(self) -> &'static str {
        match self {
            TeamRole::Pm => "Lead and PM: plans the work, splits it into tasks and assigns them",
            TeamRole::Dev => "Developer: makes the code changes and checks them",
            TeamRole::Qa => "QA: reviews changes and test results and reports problems",
        }
    }
}

/// The built-in starter team: a lead who also acts as PM, a developer and QA.
/// It goes through the same review and import as a team file, so every name,
/// agent, model and effort can be changed before any bot is created, and every
/// bot and member can be edited or removed afterwards.
pub fn starter_team(agent: &str) -> PortableTeam {
    let role = |name: &str, purpose: &str, guidance: &str| PortableRole {
        name: name.into(),
        purpose: purpose.into(),
        agent_id: agent.into(),
        model: None,
        effort: None,
        guidance: guidance.into(),
        instructions: String::new(),
    };
    PortableTeam {
        format: "goko-team".into(),
        version: 1,
        name: "Starter team".into(),
        roles: TeamRoles {
            pm: role(
                "Lead",
                "Leads the team and acts as its PM: turns the owner's request into small, checkable tasks, assigns them to Dev and QA, and reports the outcome.",
                "Make the goal and how to check it clear before planning. Split the work into small tasks, each with a way to check it. Do not edit code yourself. Summarize what was done and what is still open for the owner.",
            ),
            dev: role(
                "Dev",
                "Makes the code changes the lead assigns and checks them before handing them on.",
                "Keep each change small and limited to its task. Run the project's build and tests before saying a task is done. Tell the lead what changed and anything left open.",
            ),
            qa: role(
                "QA",
                "Reviews changes and their test results, and reports problems before work is called done.",
                "Check each change against its task and look for missed cases. Run or read the checks yourself instead of trusting a summary. Report what passed, what failed and how to reproduce it. Do not fix code yourself.",
            ),
        },
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamThread {
    pub id: String,
    pub team_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<TeamTarget>,
    /// The registered project fixed at the first post; `None` is General.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The owner turned this project thread's skills off.
    #[serde(default)]
    pub project_skills_disabled: bool,
}

/// The project, base branch and checks a thread's runs use.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamTarget {
    pub project_id: String,
    pub base_ref: String,
    pub checks: Vec<TeamCheck>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamPostKind {
    Owner,
    Member,
    System,
}

impl TeamPostKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
            Self::System => "system",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "owner" => Some(Self::Owner),
            "member" => Some(Self::Member),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamPostStatus {
    Done,
    Running,
    Error,
    Interrupted,
    Cancelled,
}

impl TeamPostStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Running => "running",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "done" => Some(Self::Done),
            "running" => Some(Self::Running),
            "error" => Some(Self::Error),
            "interrupted" => Some(Self::Interrupted),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

impl From<TurnStatus> for TeamPostStatus {
    fn from(status: TurnStatus) -> Self {
        match status {
            TurnStatus::Done | TurnStatus::WaitingPermission => Self::Done,
            TurnStatus::Cancelled => Self::Cancelled,
            TurnStatus::Error => Self::Error,
            TurnStatus::Interrupted => Self::Interrupted,
            TurnStatus::Running => Self::Running,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamPost {
    pub id: String,
    pub thread_id: String,
    pub seq: i64,
    pub kind: TeamPostKind,
    pub bot_id: Option<String>,
    pub name: String,
    pub text: String,
    pub chat_id: Option<String>,
    pub status: TeamPostStatus,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The worker whose reply or report this post carries, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    /// How full the member's context was when this reply finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
}

/// How much of an agent's context window a chat uses, as the agent last
/// reported it. Size is the whole window, in tokens.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ContextUsage {
    pub used: u64,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamThreadDetail {
    pub thread: TeamThread,
    pub posts: Vec<TeamPost>,
    pub has_more: bool,
    /// Member names queued for a turn in this thread right now.
    pub waiting: Vec<String>,
    /// Runs linked to this thread, oldest first.
    pub runs: Vec<BotTeamRun>,
    /// The linked run that keeps this thread from starting another task.
    pub active_run: Option<String>,
    pub target: Option<TeamTarget>,
    /// Tasks in this thread, oldest first.
    #[serde(default)]
    pub tasks: Vec<TeamTask>,
    /// Gates in this thread, oldest first.
    #[serde(default)]
    pub gates: Vec<TeamGate>,
    /// Workers in this thread, oldest first.
    #[serde(default)]
    pub workers: Vec<TeamWorker>,
    /// Dispatches in this thread, oldest first.
    #[serde(default)]
    pub dispatches: Vec<TeamDispatch>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamTaskStatus {
    Pending,
    Ready,
    Dispatched,
    Completed,
    Failed,
    Blocked,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamTask {
    /// Per-thread label such as `T1`.
    pub id: String,
    pub thread_id: String,
    pub title: String,
    pub spec: String,
    /// Derived from the stored state, dependencies, and open gates.
    pub status: TeamTaskStatus,
    /// Why the lead blocked the task; `None` unless blocked by the lead.
    #[serde(default)]
    pub block_reason: Option<String>,
    /// Task ids that must complete before this task can dispatch.
    pub depends_on: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamGate {
    pub id: String,
    pub thread_id: String,
    pub task_id: String,
    pub question: String,
    pub options: Vec<String>,
    /// `None` while the gate is open; the first resolution wins.
    pub resolution: Option<String>,
    pub created_at: i64,
    pub resolved_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamWorkerStatus {
    Running,
    WaitingForLead,
    WaitingForYou,
    Stopping,
    Done,
    Failed,
    Stopped,
    Interrupted,
    Abandoned,
}

/// A worker runs one task in its own worktree. `label` is per-thread (`W1`).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamWorker {
    pub id: String,
    pub thread_id: String,
    pub label: String,
    pub task_id: String,
    pub bot_id: String,
    /// `true` for a hidden bot the lead did not pick from the roster.
    #[serde(default)]
    pub ad_hoc: bool,
    /// Agent identity for the ad-hoc worker, whose hidden bot is not in the roster.
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub agent_label: String,
    pub chat_id: Option<String>,
    pub branch: String,
    pub path: String,
    pub base_sha: String,
    pub status: TeamWorkerStatus,
    /// Hidden from the tray and header after Clear failed; its card stays.
    #[serde(default)]
    pub cleared: bool,
    /// The commit the owner accepted; `None` until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_sha: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// How full the worker's context was when its agent last reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUsage>,
}

/// What an owner does to a worker from its card. `Verify` and `Accept` are
/// implemented with the check evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamWorkerAction {
    Stop,
    Abandon,
    Clear,
    Verify,
    Accept { sha: String },
}

/// A worker's transcript page, its pinned diff and its recorded checks.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TeamWorkerOpen {
    pub worker: TeamWorker,
    pub dispatches: Vec<TeamDispatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<BotChatHistory>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Check evidence keyed to the worker's current commit, newest first.
    #[serde(default)]
    pub checks: Vec<TeamCheckResult>,
}

/// The answer to a queued verification: the worker and the exact commit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamWorkerVerifyReceipt {
    pub worker: TeamWorker,
    pub sha: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamDispatchStatus {
    Running,
    WaitingForLead,
    Succeeded,
    Failed,
    Ended,
}

/// One attempt of a worker on a task. `outcome` is set once by a done or failed call.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamDispatch {
    pub id: String,
    pub thread_id: String,
    pub worker_id: String,
    pub task_id: String,
    pub attempt: i64,
    pub status: TeamDispatchStatus,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    /// Facts observed by the daemon when the attempt settled (git state, checks).
    pub facts: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A worker's `done` outcome. The wire form is `succeeded` or `failed`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamDispatchOutcome {
    Succeeded,
    Failed,
}

/// The lead's `bot.team_worker.start` fields. The daemon takes the thread from the
/// lead's capability; exactly one of `member`/`agent` and one of `task`/`spec` is required.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TeamWorkerStartInput {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamPresetAction {
    Save {
        preset_id: Option<String>,
        revision: Option<u64>,
        name: String,
        roles: Box<TeamRoles<TeamRoleSnapshot>>,
        #[serde(default)]
        members: Vec<TeamMember>,
        #[serde(default)]
        instructions: String,
        #[serde(default)]
        lead_runs_workers: bool,
        #[serde(default)]
        lead_answers_prompts: bool,
        #[serde(default)]
        worker_agent_id: String,
        #[serde(default)]
        worker_model: Option<String>,
        #[serde(default)]
        worker_effort: Option<String>,
        #[serde(default)]
        worker_permission: Option<PermissionMode>,
    },
    Remove {
        preset_id: String,
        revision: u64,
    },
    Export {
        preset_id: String,
        revision: u64,
    },
    PreviewImport {
        text: String,
        /// The built-in starter team: each bot gets its agent's usual default
        /// mode (Full access where offered) instead of a team file's safe mode.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        starter: bool,
    },
    ConfirmImport {
        request_id: String,
        team: Box<PortableTeam>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        starter: bool,
    },
}
