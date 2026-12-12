use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::bot::{
    BotAgent, BotInfo, BotItem, BotMessage, BotPermission, BotProjectRun, BotProjectRunInput,
    BotRequestPurpose, BotTurn, BotUsage, ItemStatus, PermissionMode,
};
use crate::session::{SessionId, SessionInfo};
use crate::team::{
    BotTeamRunInput, TeamCheck, TeamDispatchOutcome, TeamPresetAction, TeamRunAction,
    TeamWorkerAction, TeamWorkerStartInput,
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Hello {
    pub protocol_version: u32,
    pub token: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HelloOk {
    pub daemon_version: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Request {
    #[serde(rename = "system.shutdown")]
    SystemShutdown { id: u64 },
    #[serde(rename = "system.health")]
    SystemHealth { id: u64 },
    #[serde(rename = "system.version")]
    SystemVersion { id: u64 },
    #[serde(rename = "events.subscribe")]
    EventsSubscribe {
        id: u64,
        /// Event families this connection opts into. `"bots"` adds the
        /// `bot.*` events; an empty list keeps the session-only stream an
        /// older client expects.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    #[serde(rename = "session.create")]
    SessionCreate {
        id: u64,
        argv: Vec<String>,
        cwd: String,
        cols: u16,
        rows: u16,
        title: String,
    },
    #[serde(rename = "session.list")]
    SessionList { id: u64 },
    /// Each live session's output progress ([`crate::session::SessionOutput`]),
    /// answered as `{ "sessions": [...] }`.
    #[serde(rename = "session.output")]
    SessionOutput { id: u64 },
    #[serde(rename = "session.get")]
    SessionGet { id: u64, session_id: SessionId },
    #[serde(rename = "session.stop")]
    SessionStop {
        id: u64,
        session_id: SessionId,
        force: bool,
    },
    #[serde(rename = "session.delete")]
    SessionDelete { id: u64, session_id: SessionId },
    #[serde(rename = "terminal.write")]
    TerminalWrite {
        id: u64,
        session_id: SessionId,
        data_b64: String,
    },
    #[serde(rename = "terminal.resize")]
    TerminalResize {
        id: u64,
        session_id: SessionId,
        cols: u16,
        rows: u16,
    },
    #[serde(rename = "terminal.subscribe")]
    TerminalSubscribe {
        id: u64,
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "is_false")]
        flow: bool,
        /// Start the stream with a first paint of the daemon's terminal
        /// instead of the retained raw output.
        #[serde(default, skip_serializing_if = "is_false")]
        paint: bool,
    },
    #[serde(rename = "terminal.unsubscribe")]
    TerminalUnsubscribe { id: u64, session_id: SessionId },
    #[serde(rename = "terminal.ack")]
    TerminalAck {
        id: u64,
        session_id: SessionId,
        upto_seq: u64,
    },
    #[serde(rename = "bot.list")]
    BotList { id: u64 },
    #[serde(rename = "bot.create")]
    BotCreate {
        id: u64,
        name: String,
        purpose: String,
        agent: BotAgent,
        extra_args: Vec<String>,
        permission_mode: PermissionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    #[serde(rename = "bot.update")]
    BotUpdate {
        id: u64,
        bot_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<BotAgent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_args: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<PermissionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paused: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    #[serde(rename = "bot.agent.options")]
    BotAgentOptions {
        id: u64,
        agent: BotAgent,
        #[serde(default)]
        refresh: bool,
    },
    #[serde(rename = "bot.delete")]
    BotDelete {
        id: u64,
        bot_id: String,
        delete_home: bool,
    },
    #[serde(rename = "bot.chat.open")]
    BotChatOpen { id: u64, bot_id: String },
    #[serde(rename = "bot.project_run.start")]
    BotProjectRunStart {
        id: u64,
        #[serde(flatten)]
        input: BotProjectRunInput,
    },
    #[serde(rename = "bot.project_run.list")]
    BotProjectRunList { id: u64, bot_id: String },
    #[serde(rename = "bot.project_run.open")]
    BotProjectRunOpen {
        id: u64,
        bot_id: String,
        run_id: String,
    },
    #[serde(rename = "bot.team_run.start")]
    BotTeamRunStart { id: u64, input: BotTeamRunInput },
    #[serde(rename = "bot.team_run.list")]
    BotTeamRunList { id: u64, before: Option<i64> },
    #[serde(rename = "bot.team_run.open")]
    BotTeamRunOpen {
        id: u64,
        run_id: String,
        attempt_id: Option<String>,
        before_seq: Option<i64>,
        check_index: Option<u32>,
        #[serde(default)]
        diff: bool,
    },
    #[serde(rename = "bot.team_run.act")]
    BotTeamRunAct {
        id: u64,
        request_id: String,
        run_id: String,
        revision: u64,
        action: TeamRunAction,
    },
    #[serde(rename = "bot.team_preset.list")]
    BotTeamPresetList { id: u64, before: Option<i64> },
    #[serde(rename = "bot.team_preset.act")]
    BotTeamPresetAct {
        id: u64,
        action: Box<TeamPresetAction>,
    },
    #[serde(rename = "bot.team_thread.list")]
    BotTeamThreadList {
        id: u64,
        team_id: String,
        before: Option<i64>,
    },
    #[serde(rename = "bot.team_thread.open")]
    BotTeamThreadOpen {
        id: u64,
        thread_id: String,
        before_seq: Option<i64>,
    },
    #[serde(rename = "bot.team_thread.post")]
    BotTeamThreadPost {
        id: u64,
        team_id: String,
        thread_id: Option<String>,
        message_id: String,
        text: String,
        /// The project a new thread is pinned to; `None` is General chat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
        /// A new thread starts with its project skills off when true.
        #[serde(default, skip_serializing_if = "is_false")]
        project_skills_disabled: bool,
    },
    #[serde(rename = "bot.skill_projects.list")]
    BotSkillProjectsList {
        id: u64,
        bot_id: String,
        /// A registered project to preview without linking it.
        #[serde(default)]
        project_id: Option<String>,
    },
    #[serde(rename = "bot.skill_projects.set")]
    BotSkillProjectsSet {
        id: u64,
        bot_id: String,
        project_id: String,
        linked: bool,
    },
    #[serde(rename = "bot.team_thread.preview_skill_project")]
    BotTeamThreadPreviewSkillProject { id: u64, project_id: String },
    #[serde(rename = "bot.team_thread.set_project_skills")]
    BotTeamThreadSetProjectSkills {
        id: u64,
        thread_id: String,
        enabled: bool,
    },
    #[serde(rename = "bot.team_thread.stop")]
    BotTeamThreadStop { id: u64, thread_id: String },
    #[serde(rename = "bot.team_thread.start_settings")]
    BotTeamThreadStartSettings {
        id: u64,
        team_id: String,
        project_id: Option<String>,
    },
    #[serde(rename = "bot.team_thread.set_target")]
    BotTeamThreadSetTarget {
        id: u64,
        team_id: String,
        thread_id: String,
        project_id: String,
        base_ref: String,
        checks: Vec<TeamCheck>,
        trust: bool,
    },
    #[serde(rename = "bot.team_task.create")]
    BotTeamTaskCreate {
        id: u64,
        title: String,
        spec: String,
        depends_on: Vec<String>,
    },
    #[serde(rename = "bot.team_task.list")]
    BotTeamTaskList { id: u64 },
    #[serde(rename = "bot.team_task.show")]
    BotTeamTaskShow { id: u64, task_id: String },
    #[serde(rename = "bot.team_task.update")]
    BotTeamTaskUpdate {
        id: u64,
        task_id: String,
        /// `Some` blocks the task with that reason; `None` clears a lead block.
        block_reason: Option<String>,
    },
    #[serde(rename = "bot.team_gate.create")]
    BotTeamGateCreate {
        id: u64,
        task_id: String,
        question: String,
        options: Vec<String>,
    },
    #[serde(rename = "bot.team_gate.resolve")]
    BotTeamGateResolve {
        id: u64,
        /// An owner names the thread; a lead's thread comes from its capability.
        #[serde(default)]
        thread_id: Option<String>,
        gate_id: String,
        resolution: String,
    },
    #[serde(rename = "bot.team_worker.start")]
    BotTeamWorkerStart {
        id: u64,
        #[serde(flatten)]
        start: TeamWorkerStartInput,
    },
    #[serde(rename = "bot.team_worker.list")]
    BotTeamWorkerList { id: u64 },
    #[serde(rename = "bot.team_worker.show")]
    BotTeamWorkerShow { id: u64, worker_id: String },
    #[serde(rename = "bot.team_worker.read")]
    BotTeamWorkerRead { id: u64, worker_id: String },
    #[serde(rename = "bot.team_worker.follow_up")]
    BotTeamWorkerFollowUp {
        id: u64,
        worker_id: String,
        message: String,
        request_id: String,
    },
    #[serde(rename = "bot.team_worker.send")]
    BotTeamWorkerSend {
        id: u64,
        to: String,
        message: String,
        request_id: String,
    },
    #[serde(rename = "bot.team_worker.stop")]
    BotTeamWorkerStop { id: u64, worker_id: String },
    #[serde(rename = "bot.team_worker.abandon")]
    BotTeamWorkerAbandon { id: u64, worker_id: String },
    #[serde(rename = "bot.team_worker.verify")]
    BotTeamWorkerVerify { id: u64, worker_id: String },
    #[serde(rename = "bot.team_worker.approve")]
    BotTeamWorkerApprove {
        id: u64,
        worker_id: String,
        prompt_id: String,
        #[serde(default)]
        reason: String,
    },
    #[serde(rename = "bot.team_worker.deny")]
    BotTeamWorkerDeny {
        id: u64,
        worker_id: String,
        prompt_id: String,
        #[serde(default)]
        reason: String,
    },
    #[serde(rename = "bot.team_worker.open")]
    BotTeamWorkerOpen {
        id: u64,
        /// An owner names the thread; a lead's thread comes from its capability.
        #[serde(default)]
        thread_id: Option<String>,
        worker_id: String,
        #[serde(default)]
        before_seq: Option<i64>,
        #[serde(default)]
        diff: bool,
    },
    #[serde(rename = "bot.team_worker.act")]
    BotTeamWorkerAct {
        id: u64,
        /// An owner names the thread; only owner connections may act here.
        #[serde(default)]
        thread_id: Option<String>,
        worker_id: String,
        action: TeamWorkerAction,
    },
    #[serde(rename = "bot.team_worker.reply")]
    BotTeamWorkerReply {
        id: u64,
        question_id: String,
        body: String,
    },
    #[serde(rename = "bot.team_dispatch.done")]
    BotTeamDispatchDone {
        id: u64,
        outcome: TeamDispatchOutcome,
        summary: String,
    },
    #[serde(rename = "bot.team_dispatch.ask")]
    BotTeamDispatchAsk {
        id: u64,
        question: String,
        options: Vec<String>,
    },
    #[serde(rename = "bot.chat.history")]
    BotChatHistory {
        id: u64,
        bot_id: String,
        chat_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_seq: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    #[serde(rename = "bot.chat.send")]
    BotChatSend {
        id: u64,
        bot_id: String,
        chat_id: String,
        text: String,
    },
    #[serde(rename = "bot.chat.cancel")]
    BotChatCancel {
        id: u64,
        bot_id: String,
        chat_id: String,
    },
    #[serde(rename = "bot.permission.answer")]
    BotPermissionAnswer {
        id: u64,
        bot_id: String,
        chat_id: String,
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option_id: Option<String>,
        /// Also allow the identical later request from this worker.
        #[serde(default, skip_serializing_if = "is_false")]
        for_worker: bool,
    },
    #[serde(rename = "bot.item.list")]
    BotItemList {
        id: u64,
        bot_id: String,
        #[serde(default, skip_serializing_if = "is_false")]
        include_closed: bool,
    },
    #[serde(rename = "bot.item.get")]
    BotItemGet {
        id: u64,
        bot_id: String,
        number: i64,
    },
    #[serde(rename = "bot.item.add")]
    BotItemAdd {
        id: u64,
        bot_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        done_means: Option<String>,
    },
    #[serde(rename = "bot.item.set")]
    BotItemSet {
        id: u64,
        bot_id: String,
        number: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<ItemStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
    },
    #[serde(rename = "bot.item.comment")]
    BotItemComment {
        id: u64,
        bot_id: String,
        number: i64,
        text: String,
    },
    #[serde(rename = "bot.memory.list")]
    BotMemoryList { id: u64, bot_id: String },
    #[serde(rename = "bot.memory.forget")]
    BotMemoryForget {
        id: u64,
        bot_id: String,
        fact: String,
    },
    #[serde(rename = "bot.cli.status")]
    BotCliStatus { id: u64 },
    #[serde(rename = "bot.request.send")]
    BotRequestSend {
        id: u64,
        to: String,
        purpose: BotRequestPurpose,
        text: String,
    },
    #[serde(rename = "bot.cli.list")]
    BotCliList { id: u64 },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: ResponseOutcome,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ResponseOutcome {
    Result { result: Value },
    Error { error: ProtoError },
}

impl<'de> Deserialize<'de> for ResponseOutcome {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OutcomeVisitor;

        impl<'de> Visitor<'de> for OutcomeVisitor {
            type Value = ResponseOutcome;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an object containing exactly one of `result` or `error`")
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut result = None;
                let mut error = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "result" if result.is_none() => result = Some(map.next_value()?),
                        "error" if error.is_none() => error = Some(map.next_value()?),
                        "result" | "error" => {
                            return Err(de::Error::duplicate_field(if key == "result" {
                                "result"
                            } else {
                                "error"
                            }));
                        }
                        _ => return Err(de::Error::unknown_field(&key, &["result", "error"])),
                    }
                }

                match (result, error) {
                    (Some(result), None) => Ok(ResponseOutcome::Result { result }),
                    (None, Some(error)) => Ok(ResponseOutcome::Error { error }),
                    _ => Err(de::Error::custom(
                        "response must contain exactly one of `result` or `error`",
                    )),
                }
            }
        }

        deserializer.deserialize_map(OutcomeVisitor)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "session.updated")]
    SessionUpdated { session: SessionInfo },
    #[serde(rename = "session.exited")]
    SessionExited {
        session_id: SessionId,
        exit_code: Option<i32>,
    },
    #[serde(rename = "terminal.lagged")]
    TerminalLagged { session_id: SessionId },
    #[serde(rename = "bot.updated")]
    BotUpdated { bot: BotInfo },
    #[serde(rename = "bot.chat.message")]
    BotChatMessage {
        chat_id: String,
        message: BotMessage,
    },
    #[serde(rename = "bot.chat.delta")]
    BotChatDelta {
        chat_id: String,
        message_id: String,
        text: String,
    },
    #[serde(rename = "bot.chat.turn")]
    BotChatTurn { chat_id: String, turn: BotTurn },
    #[serde(rename = "bot.chat.usage")]
    BotChatUsage { chat_id: String, usage: BotUsage },
    #[serde(rename = "bot.permission.request")]
    BotPermissionRequest {
        chat_id: String,
        request: BotPermission,
    },
    #[serde(rename = "bot.permission.closed")]
    BotPermissionClosed { chat_id: String, request_id: String },
    #[serde(rename = "bot.project_run.changed")]
    BotProjectRunChanged { run: BotProjectRun },
    #[serde(rename = "bot.team_run.changed")]
    BotTeamRunChanged { run_id: String, revision: u64 },
    #[serde(rename = "bot.team_thread.changed")]
    BotTeamThreadChanged {
        thread_id: String,
        team_id: String,
        seq: i64,
    },
    #[serde(rename = "bot.item.updated")]
    BotItemUpdated { item: BotItem },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    AuthFailed,
    VersionUnsupported,
    FrameTooLarge,
    Malformed,
    InvalidArgument,
    NotFound,
    SpawnFailed,
    Internal,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProtoError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{ErrorCode, Event, Hello, HelloOk, ProtoError, Request, Response, ResponseOutcome};
    use crate::bot::{
        BotAgent, BotCliBot, BotCliRoster, BotInfo, BotItem, BotMessage, BotPermission,
        BotRequestPurpose, BotRequestReceipt, BotRequestStatus, BotTurn, BotUsage, ItemStatus,
        PermissionMode, TurnStatus,
    };
    use crate::session::{SessionId, SessionInfo, SessionState};
    use crate::team::{TeamDispatchOutcome, TeamWorkerAction, TeamWorkerStartInput};
    use serde::de::DeserializeOwned;
    use serde::Serialize;

    fn assert_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).unwrap();
        assert_eq!(serde_json::from_str::<T>(&json).unwrap(), *value);
    }

    fn session() -> SessionInfo {
        SessionInfo {
            id: SessionId::new(),
            title: "shell".into(),
            argv: vec!["sh".into()],
            cwd: "/tmp".into(),
            state: SessionState::Running,
            pid: None,
            exit_code: None,
            error: None,
            started_at: 1_700_000_000_000,
            ended_at: None,
        }
    }

    #[test]
    fn hello_and_hello_ok_round_trip() {
        assert_round_trip(&Hello {
            protocol_version: 1,
            token: "token".into(),
        });
        assert_round_trip(&HelloOk {
            daemon_version: "0.1.0".into(),
        });
    }

    #[test]
    fn every_request_round_trips_with_numeric_id() {
        let session_id = SessionId::new();
        let agent = BotAgent {
            id: "claude".into(),
            label: "Claude".into(),
            command: "claude --acp".into(),
        };
        let requests = [
            Request::SystemShutdown { id: 1 },
            Request::SystemHealth { id: 2 },
            Request::SystemVersion { id: 3 },
            Request::EventsSubscribe {
                id: 4,
                features: vec!["bots".into()],
            },
            Request::SessionCreate {
                id: 5,
                argv: vec!["sh".into()],
                cwd: "/tmp".into(),
                cols: 80,
                rows: 24,
                title: "shell".into(),
            },
            Request::SessionList { id: 6 },
            Request::SessionGet { id: 7, session_id },
            Request::SessionStop {
                id: 8,
                session_id,
                force: false,
            },
            Request::SessionDelete { id: 13, session_id },
            Request::TerminalWrite {
                id: 9,
                session_id,
                data_b64: "aGVsbG8=".into(),
            },
            Request::TerminalResize {
                id: 10,
                session_id,
                cols: 100,
                rows: 30,
            },
            Request::TerminalSubscribe {
                id: 11,
                session_id,
                flow: false,
                paint: false,
            },
            Request::TerminalUnsubscribe { id: 12, session_id },
            Request::TerminalAck {
                id: 14,
                session_id,
                upto_seq: 512,
            },
            Request::SessionOutput { id: 15 },
            Request::BotList { id: 16 },
            Request::BotCreate {
                id: 17,
                name: "Scout".into(),
                purpose: "Watch the repo".into(),
                agent: agent.clone(),
                extra_args: vec!["--model".into(), "fast".into()],
                permission_mode: PermissionMode::Ask,
                model: Some("fast".into()),
                effort: Some("high".into()),
            },
            Request::BotUpdate {
                id: 18,
                bot_id: "b1".into(),
                name: Some("Scout 2".into()),
                purpose: Some("Watch more".into()),
                agent: Some(agent.clone()),
                extra_args: Some(vec!["--model".into()]),
                permission_mode: Some(PermissionMode::ReadOnly),
                paused: Some(true),
                model: Some(String::new()),
                effort: None,
            },
            Request::BotAgentOptions {
                id: 33,
                agent,
                refresh: true,
            },
            Request::BotDelete {
                id: 19,
                bot_id: "b1".into(),
                delete_home: true,
            },
            Request::BotChatOpen {
                id: 20,
                bot_id: "b1".into(),
            },
            Request::BotChatHistory {
                id: 21,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                before_seq: Some(40),
                limit: Some(100),
            },
            Request::BotChatSend {
                id: 22,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                text: "hello".into(),
            },
            Request::BotChatCancel {
                id: 23,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
            },
            Request::BotPermissionAnswer {
                id: 24,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                request_id: "r1".into(),
                option_id: Some("allow_once".into()),
                for_worker: true,
            },
            Request::BotItemList {
                id: 25,
                bot_id: "b1".into(),
                include_closed: true,
            },
            Request::BotItemGet {
                id: 26,
                bot_id: "b1".into(),
                number: 3,
            },
            Request::BotItemAdd {
                id: 27,
                bot_id: "b1".into(),
                title: "Check CI".into(),
                description: Some("all green".into()),
                done_means: Some("CI passes".into()),
            },
            Request::BotItemSet {
                id: 28,
                bot_id: "b1".into(),
                number: 3,
                status: Some(ItemStatus::NeedsYou),
                comment: Some("need a token".into()),
            },
            Request::BotItemComment {
                id: 29,
                bot_id: "b1".into(),
                number: 3,
                text: "thanks".into(),
            },
            Request::BotMemoryList {
                id: 30,
                bot_id: "b1".into(),
            },
            Request::BotMemoryForget {
                id: 31,
                bot_id: "b1".into(),
                fact: "old fact".into(),
            },
            Request::BotCliStatus { id: 32 },
            Request::BotRequestSend {
                id: 34,
                to: "Scout".into(),
                purpose: BotRequestPurpose::Handoff,
                text: "take the CI job".into(),
            },
            Request::BotCliList { id: 35 },
            Request::BotTeamTaskCreate {
                id: 36,
                title: "Parser".into(),
                spec: "Write the parser".into(),
                depends_on: vec!["t0".into()],
            },
            Request::BotTeamTaskList { id: 37 },
            Request::BotTeamTaskShow {
                id: 38,
                task_id: "t1".into(),
            },
            Request::BotTeamTaskUpdate {
                id: 39,
                task_id: "t1".into(),
                block_reason: Some("waiting on API".into()),
            },
            Request::BotTeamGateCreate {
                id: 40,
                task_id: "t1".into(),
                question: "Ship it?".into(),
                options: vec!["yes".into(), "no".into()],
            },
            Request::BotTeamGateResolve {
                id: 41,
                thread_id: None,
                gate_id: "g1".into(),
                resolution: "yes".into(),
            },
            Request::BotTeamWorkerStart {
                id: 42,
                start: TeamWorkerStartInput {
                    request_id: "req-1".into(),
                    member: None,
                    agent: Some("claude".into()),
                    model: Some("fast".into()),
                    effort: None,
                    task: None,
                    spec: Some("Do the thing".into()),
                    from: None,
                    retry_of: None,
                },
            },
            Request::BotTeamWorkerReply {
                id: 43,
                question_id: "q1".into(),
                body: "Use the cache".into(),
            },
            Request::BotTeamDispatchDone {
                id: 44,
                outcome: TeamDispatchOutcome::Succeeded,
                summary: "done".into(),
            },
            Request::BotTeamDispatchAsk {
                id: 45,
                question: "Which branch?".into(),
                options: vec!["main".into()],
            },
            Request::BotTeamWorkerList { id: 46 },
            Request::BotTeamWorkerShow {
                id: 47,
                worker_id: "W1".into(),
            },
            Request::BotTeamWorkerRead {
                id: 48,
                worker_id: "W1".into(),
            },
            Request::BotTeamWorkerFollowUp {
                id: 49,
                worker_id: "W1".into(),
                message: "Add tests".into(),
                request_id: "follow-1".into(),
            },
            Request::BotTeamWorkerSend {
                id: 50,
                to: "@all".into(),
                message: "Status?".into(),
                request_id: "send-1".into(),
            },
            Request::BotTeamWorkerStop {
                id: 51,
                worker_id: "W1".into(),
            },
            Request::BotTeamWorkerAbandon {
                id: 52,
                worker_id: "W1".into(),
            },
            Request::BotTeamWorkerVerify {
                id: 55,
                worker_id: "W1".into(),
            },
            Request::BotTeamWorkerApprove {
                id: 56,
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: String::new(),
            },
            Request::BotTeamWorkerDeny {
                id: 57,
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: "no".into(),
            },
            Request::BotTeamWorkerOpen {
                id: 53,
                thread_id: Some("th1".into()),
                worker_id: "W1".into(),
                before_seq: None,
                diff: true,
            },
            Request::BotTeamWorkerAct {
                id: 54,
                thread_id: None,
                worker_id: "W1".into(),
                action: TeamWorkerAction::Stop,
            },
        ];

        for request in requests {
            assert_round_trip(&request);
        }
    }

    #[test]
    fn bot_request_types_round_trip() {
        for status in [
            BotRequestStatus::Queued,
            BotRequestStatus::Running,
            BotRequestStatus::Delivered,
            BotRequestStatus::Answered,
            BotRequestStatus::Failed,
        ] {
            assert_round_trip(&BotRequestReceipt {
                request_id: "q1".into(),
                to: "Coder 1".into(),
                purpose: BotRequestPurpose::Question,
                status,
            });
            assert_eq!(BotRequestStatus::parse(status.as_str()), Some(status));
        }
        for purpose in [
            BotRequestPurpose::Status,
            BotRequestPurpose::Question,
            BotRequestPurpose::Handoff,
        ] {
            assert_eq!(BotRequestPurpose::parse(purpose.as_str()), Some(purpose));
        }
        assert_eq!(BotRequestPurpose::parse("other"), None);
        assert_eq!(BotRequestStatus::parse("other"), None);

        let roster = BotCliRoster {
            bots: vec![
                BotCliBot {
                    name: "Scout".into(),
                    agent_label: "Claude".into(),
                    paused: false,
                    turn: Some(TurnStatus::Running),
                    needs_you: 2,
                },
                BotCliBot {
                    name: "Coder 1".into(),
                    agent_label: "Codex".into(),
                    paused: true,
                    turn: None,
                    needs_you: 0,
                },
            ],
        };
        assert_round_trip(&roster);
        let value = serde_json::to_value(&roster).unwrap();
        assert_eq!(value["bots"][0]["turn"], "running");
        assert!(!value["bots"][1].as_object().unwrap().contains_key("turn"));
    }

    #[test]
    fn team_worker_start_ignores_unknown_fields_like_the_other_requests() {
        // `flatten` collects unknown keys into the outer request, so the inner
        // `deny_unknown_fields` does not refuse them; the daemon reads only known fields.
        let request = serde_json::json!({
            "type": "bot.team_worker.start",
            "id": 1,
            "request_id": "r1",
            "agent": "claude",
            "spec": "x",
            "permission_mode": "ask",
        });
        let Request::BotTeamWorkerStart { start, .. } =
            serde_json::from_value::<Request>(request).unwrap()
        else {
            panic!("expected bot.team_worker.start");
        };
        assert_eq!(start.agent.as_deref(), Some("claude"));
        assert_eq!(start.spec.as_deref(), Some("x"));
    }

    #[test]
    fn events_subscribe_without_features_parses_as_before() {
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "events.subscribe",
            "id": 1,
        }))
        .unwrap();
        assert_eq!(
            request,
            Request::EventsSubscribe {
                id: 1,
                features: Vec::new(),
            }
        );
        let value = serde_json::to_value(&request).unwrap();
        assert!(!value.as_object().unwrap().contains_key("features"));
    }

    #[test]
    fn terminal_ack_uses_terminal_ack_wire_type() {
        let session_id = SessionId::new();
        let request = Request::TerminalAck {
            id: 7,
            session_id,
            upto_seq: 512,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], "terminal.ack");
        assert_eq!(value["upto_seq"], 512);
        assert_eq!(serde_json::from_value::<Request>(value).unwrap(), request);
    }

    #[test]
    fn terminal_subscribe_without_flow_decodes_as_false() {
        let session_id = SessionId::new();
        let request: Request = serde_json::from_value(serde_json::json!({
            "type": "terminal.subscribe",
            "id": 1,
            "session_id": session_id,
        }))
        .unwrap();
        assert_eq!(
            request,
            Request::TerminalSubscribe {
                id: 1,
                session_id,
                flow: false,
                paint: false,
            }
        );
    }

    #[test]
    fn terminal_subscribe_flow_is_omitted_when_false_and_kept_when_true() {
        let session_id = SessionId::new();
        let request = Request::TerminalSubscribe {
            id: 3,
            session_id,
            flow: false,
            paint: false,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert!(!value.as_object().unwrap().contains_key("flow"));
        assert!(!value.as_object().unwrap().contains_key("paint"));
        assert_eq!(serde_json::from_value::<Request>(value).unwrap(), request);

        let request = Request::TerminalSubscribe {
            id: 3,
            session_id,
            flow: true,
            paint: true,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["flow"], true);
        assert_eq!(value["paint"], true);
        assert_eq!(serde_json::from_value::<Request>(value).unwrap(), request);
    }

    #[test]
    fn request_requires_id_and_rejects_unknown_type() {
        assert!(serde_json::from_str::<Request>(r#"{"type":"system.health"}"#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"type":"other.call","id":1}"#).is_err());
    }

    #[test]
    fn response_result_and_error_round_trip_and_echo_numeric_id() {
        for response in [
            Response {
                id: 42,
                outcome: ResponseOutcome::Result {
                    result: serde_json::json!({"uptime_seconds": 2}),
                },
            },
            Response {
                id: 43,
                outcome: ResponseOutcome::Error {
                    error: ProtoError {
                        code: ErrorCode::NotFound,
                        message: "missing".into(),
                        hint: Some("check the session id".into()),
                    },
                },
            },
        ] {
            assert_round_trip(&response);
            let value: serde_json::Value = serde_json::to_value(&response).unwrap();
            assert_eq!(value["id"].as_u64(), Some(response.id));
        }
    }

    #[test]
    fn response_rejects_both_or_neither_outcome_fields() {
        assert!(serde_json::from_str::<Response>(
            r#"{"id":1,"result":{},"error":{"code":"internal","message":"failed"}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<Response>(r#"{"id":1}"#).is_err());
    }

    #[test]
    fn every_event_round_trips() {
        let session = session();
        let bot = BotInfo {
            id: "b1".into(),
            name: "Scout".into(),
            slug: "scout".into(),
            purpose: "Watch the repo".into(),
            agent_id: "claude".into(),
            agent_label: "Claude".into(),
            extra_args: Vec::new(),
            permission_mode: PermissionMode::Ask,
            model: None,
            effort: None,
            paused: false,
            home_path: "/home/bots/scout".into(),
            chat_id: "c1".into(),
            created_at: 1,
            updated_at: 2,
        };
        let item = BotItem {
            id: "i1".into(),
            number: 1,
            title: "Check CI".into(),
            description: String::new(),
            done_means: "green".into(),
            status: ItemStatus::NeedsYou,
            created_at: 1,
            updated_at: 2,
            closed_at: None,
        };
        let message = BotMessage {
            id: "m1".into(),
            seq: 1,
            role: crate::bot::MessageRole::Assistant,
            kind: crate::bot::MessageKind::Text,
            body: serde_json::json!({"text": "hi"}),
            created_at: 3,
        };
        let turn = BotTurn {
            turn_id: "t1".into(),
            status: crate::bot::TurnStatus::Running,
            message: None,
            started_at: 4,
            ended_at: None,
        };
        let permission = BotPermission {
            request_id: "r1".into(),
            chat_id: "c1".into(),
            tool_call: serde_json::json!({"title": "Edit"}),
            options: Vec::new(),
        };
        let events = [
            Event::SessionUpdated {
                session: session.clone(),
            },
            Event::SessionExited {
                session_id: session.id,
                exit_code: Some(7),
            },
            Event::TerminalLagged {
                session_id: session.id,
            },
            Event::BotUpdated { bot },
            Event::BotChatMessage {
                chat_id: "c1".into(),
                message,
            },
            Event::BotChatDelta {
                chat_id: "c1".into(),
                message_id: "m1".into(),
                text: "hi".into(),
            },
            Event::BotChatTurn {
                chat_id: "c1".into(),
                turn,
            },
            Event::BotChatUsage {
                chat_id: "c1".into(),
                usage: BotUsage {
                    used: 15022,
                    size: 200000,
                    cost: None,
                },
            },
            Event::BotChatUsage {
                chat_id: "c1".into(),
                usage: BotUsage {
                    used: 15022,
                    size: 200000,
                    cost: Some(crate::bot::BotCost {
                        amount: 0.03,
                        currency: "USD".into(),
                    }),
                },
            },
            Event::BotPermissionRequest {
                chat_id: "c1".into(),
                request: permission,
            },
            Event::BotPermissionClosed {
                chat_id: "c1".into(),
                request_id: "r1".into(),
            },
            Event::BotItemUpdated { item },
        ];

        for event in events {
            assert_round_trip(&event);
        }
    }

    #[test]
    fn optional_bot_request_fields_default_when_absent() {
        use serde_json::{from_value, json};
        let agent = json!({ "id": "claude", "label": "Claude", "command": "" });
        assert!(matches!(
            from_value::<Request>(json!({
                "type": "bot.agent.options", "id": 1, "agent": agent
            }))
            .unwrap(),
            Request::BotAgentOptions { refresh: false, .. }
        ));
        assert!(matches!(
            from_value::<Request>(json!({
                "type": "bot.create", "id": 2, "agent": agent, "name": "Scout",
                "purpose": "", "extra_args": [], "permission_mode": "ask"
            }))
            .unwrap(),
            Request::BotCreate {
                model: None,
                effort: None,
                ..
            }
        ));
        assert!(matches!(
            from_value::<Request>(json!({
                "type": "bot.update", "id": 3, "bot_id": "b1"
            }))
            .unwrap(),
            Request::BotUpdate {
                model: None,
                effort: None,
                ..
            }
        ));
    }

    #[test]
    fn permission_modes_use_the_same_wire_and_storage_values() {
        for (mode, text) in [
            (PermissionMode::Ask, "ask"),
            (PermissionMode::AcceptEdits, "accept-edits"),
            (PermissionMode::Auto, "auto"),
            (PermissionMode::FullAccess, "full-access"),
            (PermissionMode::ReadOnly, "read-only"),
        ] {
            assert_eq!(mode.as_str(), text);
            assert_eq!(PermissionMode::parse(text), Some(mode));
            assert_eq!(serde_json::to_value(mode).unwrap(), text);
            assert_round_trip(&mode);
        }
    }

    #[test]
    fn chat_usage_round_trips_and_old_chats_still_parse() {
        let mut data = serde_json::json!({
            "chat": { "id": "c1", "bot_id": "b1", "title": "Home", "kind": "home",
                "created_at": 1, "updated_at": 1 },
            "messages": []
        });
        let chat: crate::bot::BotChat = serde_json::from_value(data.clone()).unwrap();
        assert_eq!(chat.usage, None);
        data["usage"] = serde_json::json!({"used": 12, "size": 100});
        let chat: crate::bot::BotChat = serde_json::from_value(data).unwrap();
        assert_eq!(chat.usage.as_ref().unwrap().used, 12);
        assert_round_trip(&chat);
    }

    #[test]
    fn error_codes_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::AuthFailed).unwrap(),
            "\"auth_failed\""
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::FrameTooLarge).unwrap(),
            "\"frame_too_large\""
        );
    }
}
