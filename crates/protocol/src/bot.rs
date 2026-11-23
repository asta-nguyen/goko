//! Bot protocol types shared by the daemon, the app, and `gokoc`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotPermissionMode {
    Ask,
    Auto,
    #[serde(rename = "read-only")]
    ReadOnly,
}

impl BotPermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Auto => "auto",
            Self::ReadOnly => "read-only",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotItemStatus {
    Planned,
    InProgress,
    NeedsYou,
    Waiting,
    Done,
    Cancelled,
}

impl BotItemStatus {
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
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotTurnStatus {
    Running,
    WaitingPermission,
    Done,
    Cancelled,
    Error,
    Interrupted,
}

impl BotTurnStatus {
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
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub agent_id: String,
    pub agent_label: String,
    pub extra_args: Vec<String>,
    pub permission_mode: BotPermissionMode,
    pub paused: bool,
    pub home_path: String,
    pub chat_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotTurn {
    pub turn_id: String,
    pub status: BotTurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotListEntry {
    pub bot: BotInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<BotTurn>,
    pub needs_you: u32,
    pub last_activity_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotChatInfo {
    pub id: String,
    pub bot_id: String,
    pub title: String,
    pub kind: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotMessage {
    pub id: String,
    pub seq: i64,
    pub role: String,
    pub kind: String,
    pub body: Value,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotChat {
    pub chat: BotChatInfo,
    pub messages: Vec<BotMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<BotTurn>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotHistory {
    pub messages: Vec<BotMessage>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotItem {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub description: String,
    pub done_means: String,
    pub status: BotItemStatus,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotItemEvent {
    pub id: String,
    pub item_id: String,
    pub kind: String,
    pub body: String,
    pub author: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotItemDetail {
    pub item: BotItem,
    pub events: Vec<BotItemEvent>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotPermission {
    pub request_id: String,
    pub chat_id: String,
    pub tool_call: Value,
    pub options: Vec<BotPermissionOption>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotAgent {
    pub id: String,
    pub label: String,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotCreate {
    pub name: String,
    pub purpose: String,
    pub agent: BotAgent,
    pub extra_args: Vec<String>,
    pub permission_mode: BotPermissionMode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<BotAgent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_args: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<BotPermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BotCliStatus {
    pub bot: BotInfo,
    pub chat_id: String,
    pub turn_id: String,
}
