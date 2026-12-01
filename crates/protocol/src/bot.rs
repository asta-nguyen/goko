//! Bot wire types: the daemon-owned bot records, the chat journal, items, and
//! the capability-scoped CLI view.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The bot's agent and daemon permission policy.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    Ask,
    AcceptEdits,
    Auto,
    FullAccess,
    ReadOnly,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AcceptEdits => "accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
            Self::ReadOnly => "read-only",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ask" => Some(Self::Ask),
            "accept-edits" => Some(Self::AcceptEdits),
            "auto" => Some(Self::Auto),
            "full-access" => Some(Self::FullAccess),
            "read-only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// What a chat exists for. Phase 1 writes only `Home`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    Home,
    Automation,
    Worker,
}

impl ChatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Automation => "automation",
            Self::Worker => "worker",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "home" => Some(Self::Home),
            "automation" => Some(Self::Automation),
            "worker" => Some(Self::Worker),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

impl MessageRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            "system" => Some(Self::System),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    Text,
    Thought,
    ToolCall,
    ToolResult,
    Permission,
    Context,
    Error,
    Turn,
    Unknown,
}

impl MessageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Thought => "thought",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::Permission => "permission",
            Self::Context => "context",
            Self::Error => "error",
            Self::Turn => "turn",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "text" => Some(Self::Text),
            "thought" => Some(Self::Thought),
            "tool_call" => Some(Self::ToolCall),
            "tool_result" => Some(Self::ToolResult),
            "permission" => Some(Self::Permission),
            "context" => Some(Self::Context),
            "error" => Some(Self::Error),
            "turn" => Some(Self::Turn),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    WaitingPermission,
    Done,
    Cancelled,
    Error,
    Interrupted,
}

impl TurnStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::WaitingPermission => "waiting_permission",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "running" => Some(Self::Running),
            "waiting_permission" => Some(Self::WaitingPermission),
            "done" => Some(Self::Done),
            "cancelled" => Some(Self::Cancelled),
            "error" => Some(Self::Error),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Planned,
    InProgress,
    NeedsYou,
    Waiting,
    Done,
    Cancelled,
}

impl ItemStatus {
    /// `done` and `cancelled` set `closed_at`.
    pub fn is_closed(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::InProgress => "in_progress",
            Self::NeedsYou => "needs_you",
            Self::Waiting => "waiting",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "planned" => Some(Self::Planned),
            "in_progress" => Some(Self::InProgress),
            "needs_you" => Some(Self::NeedsYou),
            "waiting" => Some(Self::Waiting),
            "done" => Some(Self::Done),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemEventKind {
    Comment,
    Status,
    Ask,
    Answer,
}

impl ItemEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Status => "status",
            Self::Ask => "ask",
            Self::Answer => "answer",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "comment" => Some(Self::Comment),
            "status" => Some(Self::Status),
            "ask" => Some(Self::Ask),
            "answer" => Some(Self::Answer),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    Bot,
    Owner,
}

impl Author {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Owner => "owner",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "bot" => Some(Self::Bot),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    pub slug: String,
    /// The purpose line of `SOUL.md`, so the edit dialog can show it.
    #[serde(default)]
    pub purpose: String,
    pub agent_id: String,
    pub agent_label: String,
    pub extra_args: Vec<String>,
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub paused: bool,
    pub home_path: String,
    pub chat_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotTurn {
    pub turn_id: String,
    pub status: TurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotListEntry {
    pub bot: BotInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<BotTurn>,
    pub needs_you: u32,
    pub last_activity_at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotChatInfo {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub kind: ChatKind,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotMessage {
    pub id: String,
    pub seq: i64,
    pub role: MessageRole,
    pub kind: MessageKind,
    pub body: Value,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotItem {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub done_means: String,
    pub status: ItemStatus,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotItemEvent {
    pub id: String,
    pub item_id: String,
    pub kind: ItemEventKind,
    pub body: String,
    pub author: Author,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotPermission {
    pub request_id: String,
    pub chat_id: String,
    pub tool_call: Value,
    pub options: Vec<BotPermissionOption>,
}

/// An ACP agent a bot can run on: the settings agent's id and label plus the
/// effective command line (empty uses the bot launch spec).
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotAgent {
    pub id: String,
    pub label: String,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotAgentOptions {
    pub agent_id: String,
    pub models: Vec<BotChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_model: Option<String>,
    pub efforts: Vec<BotChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_effort: Option<String>,
    pub permission_modes: Vec<PermissionMode>,
    pub default_permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Why one bot sends a request to another.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRequestPurpose {
    Status,
    Question,
    Handoff,
}

impl BotRequestPurpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Question => "question",
            Self::Handoff => "handoff",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "status" => Some(Self::Status),
            "question" => Some(Self::Question),
            "handoff" => Some(Self::Handoff),
            _ => None,
        }
    }
}

/// Where a request stands. A receipt carries `queued`, `running`, or
/// `delivered`; `answered` and `failed` close the request.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotRequestStatus {
    Queued,
    Running,
    Delivered,
    Answered,
    Failed,
}

impl BotRequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Delivered => "delivered",
            Self::Answered => "answered",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "delivered" => Some(Self::Delivered),
            "answered" => Some(Self::Answered),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// `bot.request.send` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotRequestReceipt {
    pub request_id: String,
    pub to: String,
    pub purpose: BotRequestPurpose,
    pub status: BotRequestStatus,
}

/// One bot as `gokoc bot list` shows it: no home paths, commands, or tokens.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotCliBot {
    pub name: String,
    pub agent_label: String,
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnStatus>,
    pub needs_you: u32,
}

/// `bot.cli.list` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotCliRoster {
    pub bots: Vec<BotCliBot>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotCost {
    pub amount: f64,
    pub currency: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotUsage {
    pub used: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<BotCost>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotCreate {
    pub name: String,
    pub purpose: String,
    pub agent: BotAgent,
    pub extra_args: Vec<String>,
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotUpdate {
    pub bot_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<BotAgent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// `bot.list` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotList {
    pub bots: Vec<BotListEntry>,
}

/// `bot.chat.open` result: the Home chat and its newest messages.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotChat {
    pub chat: BotChatInfo,
    pub messages: Vec<BotMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<BotTurn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<BotUsage>,
}

/// `bot.chat.history` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotChatHistory {
    pub messages: Vec<BotMessage>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotProjectRunInput {
    pub request_id: String,
    pub bot_id: String,
    pub project_id: String,
    pub base_ref: String,
    pub brief: String,
    pub done_means: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotProjectRunStatus {
    Preparing,
    Running,
    ReadyForReview,
    Failed,
    Cancelled,
    Interrupted,
}

impl BotProjectRunStatus {
    pub fn active(self) -> bool {
        matches!(self, Self::Preparing | Self::Running)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotProjectRun {
    pub id: String,
    pub bot_id: String,
    pub chat_id: String,
    pub project_id: String,
    pub base_ref: String,
    pub base_sha: String,
    pub branch: String,
    pub path: String,
    pub status: BotProjectRunStatus,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotProjectRunDetail {
    pub run: BotProjectRun,
    pub chat: BotChat,
}

/// `bot.item.get` result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotItemDetail {
    pub item: BotItem,
    pub events: Vec<BotItemEvent>,
}

/// One skill discovered in a project, from its `SKILL.md` frontmatter.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotProjectSkill {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSkillAvailability {
    Available,
    Unavailable,
}

/// How the selected bot's resolved adapter is offered linked skills.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSkillDelivery {
    /// The built-in Claude adapter also gets skill-only `additionalRoots`.
    Claude,
    /// The bot reads the bounded index and the `SKILL.md` on demand.
    ReadOnDemand,
}

/// A linked project, or the preview of one, with its bounded skill list.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotSkillProject {
    pub project_id: String,
    pub name: String,
    pub availability: BotSkillAvailability,
    pub truncated: bool,
    pub skills: Vec<BotProjectSkill>,
}

/// `bot.skill_projects.list` and `bot.skill_projects.set` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotSkillProjectsView {
    pub linked: Vec<BotSkillProject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<BotSkillProject>,
    pub delivery: BotSkillDelivery,
}

/// `bot.chat.send` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotSendReply {
    pub turn_id: String,
}

/// `bot.memory.list` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotMemory {
    pub text: String,
}

/// `bot.memory.forget` result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotMemoryForget {
    pub removed: String,
}

/// `bot.cli.status` result: the capability's bot and turn.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct BotCliStatus {
    pub bot: BotInfo,
    pub chat_id: String,
    pub turn_id: String,
}
