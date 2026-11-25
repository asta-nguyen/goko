//! Owner-facing Teams records. A preset is not a run or a launch spec.

use crate::bot::{BotChatHistory, TurnStatus};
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
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TeamThread {
    pub id: String,
    pub team_id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_seq: i64,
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
    /// A lead's final `goko-task` block, parsed when the post is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_brief: Option<String>,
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
    },
    ConfirmImport {
        request_id: String,
        team: Box<PortableTeam>,
    },
}
