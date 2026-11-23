use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::bot::{
    BotAgent, BotInfo, BotItem, BotItemStatus, BotMessage, BotPermission, BotPermissionMode,
    BotTurn,
};
use crate::session::{SessionId, SessionInfo};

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
        /// `"bots"` opts this connection into the bot events.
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
        permission_mode: BotPermissionMode,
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
        permission_mode: Option<BotPermissionMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paused: Option<bool>,
    },
    #[serde(rename = "bot.delete")]
    BotDelete {
        id: u64,
        bot_id: String,
        delete_home: bool,
    },
    #[serde(rename = "bot.chat.open")]
    BotChatOpen { id: u64, bot_id: String },
    #[serde(rename = "bot.chat.history")]
    BotChatHistory {
        id: u64,
        bot_id: String,
        chat_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_seq: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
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
    },
    #[serde(rename = "bot.item.list")]
    BotItemList {
        id: u64,
        bot_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        include_closed: Option<bool>,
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
        status: Option<BotItemStatus>,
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
    #[serde(rename = "bot.permission.request")]
    BotPermissionRequest {
        chat_id: String,
        request: BotPermission,
    },
    #[serde(rename = "bot.permission.closed")]
    BotPermissionClosed { chat_id: String, request_id: String },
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
        BotAgent, BotInfo, BotItem, BotItemStatus, BotMessage, BotPermission, BotPermissionMode,
        BotTurn, BotTurnStatus,
    };
    use crate::session::{SessionId, SessionInfo, SessionState};
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use serde_json::json;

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
        let requests = [
            Request::SystemShutdown { id: 1 },
            Request::SystemHealth { id: 2 },
            Request::SystemVersion { id: 3 },
            Request::EventsSubscribe {
                id: 4,
                features: vec![],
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
        ];

        for request in requests {
            assert_round_trip(&request);
        }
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
        ];

        for event in events {
            assert_round_trip(&event);
        }
    }

    #[test]
    fn every_bot_request_round_trips() {
        let agent = BotAgent {
            id: "claude".into(),
            label: "Claude Code".into(),
            command: "claude".into(),
        };
        let requests = vec![
            Request::BotList { id: 1 },
            Request::BotCreate {
                id: 2,
                name: "Scout".into(),
                purpose: "watch".into(),
                agent: agent.clone(),
                extra_args: vec!["--model".into(), "x".into()],
                permission_mode: BotPermissionMode::Ask,
            },
            Request::BotUpdate {
                id: 3,
                bot_id: "b1".into(),
                name: Some("Scout".into()),
                purpose: Some("watch".into()),
                agent: Some(agent.clone()),
                extra_args: Some(vec![]),
                permission_mode: Some(BotPermissionMode::ReadOnly),
                paused: Some(true),
            },
            Request::BotDelete {
                id: 4,
                bot_id: "b1".into(),
                delete_home: true,
            },
            Request::BotChatOpen {
                id: 5,
                bot_id: "b1".into(),
            },
            Request::BotChatHistory {
                id: 6,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                before_seq: Some(10),
                limit: Some(50),
            },
            Request::BotChatSend {
                id: 7,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                text: "hello".into(),
            },
            Request::BotChatCancel {
                id: 8,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
            },
            Request::BotPermissionAnswer {
                id: 9,
                bot_id: "b1".into(),
                chat_id: "c1".into(),
                request_id: "p1".into(),
                option_id: Some("allow".into()),
            },
            Request::BotItemList {
                id: 10,
                bot_id: "b1".into(),
                include_closed: Some(true),
            },
            Request::BotItemGet {
                id: 11,
                bot_id: "b1".into(),
                number: 3,
            },
            Request::BotItemAdd {
                id: 12,
                bot_id: "b1".into(),
                title: "task".into(),
                description: Some("details".into()),
                done_means: Some("green".into()),
            },
            Request::BotItemSet {
                id: 13,
                bot_id: "b1".into(),
                number: 3,
                status: Some(BotItemStatus::Done),
                comment: Some("done".into()),
            },
            Request::BotItemComment {
                id: 14,
                bot_id: "b1".into(),
                number: 3,
                text: "note".into(),
            },
            Request::BotMemoryList {
                id: 15,
                bot_id: "b1".into(),
            },
            Request::BotMemoryForget {
                id: 16,
                bot_id: "b1".into(),
                fact: "old fact".into(),
            },
            Request::BotCliStatus { id: 17 },
        ];

        for request in requests {
            assert_round_trip(&request);
        }
    }

    #[test]
    fn every_bot_event_round_trips() {
        let bot = BotInfo {
            id: "b1".into(),
            name: "Scout".into(),
            slug: "scout".into(),
            agent_id: "claude".into(),
            agent_label: "Claude Code".into(),
            extra_args: vec![],
            permission_mode: BotPermissionMode::Ask,
            paused: false,
            home_path: "/tmp/scout".into(),
            chat_id: "c1".into(),
            created_at: 1,
            updated_at: 1,
        };
        let message = BotMessage {
            id: "m1".into(),
            seq: 1,
            role: "assistant".into(),
            kind: "text".into(),
            body: json!({ "text": "hi" }),
            created_at: 1,
        };
        let turn = BotTurn {
            turn_id: "t1".into(),
            status: BotTurnStatus::Running,
            message: None,
            started_at: 1,
            ended_at: None,
        };
        let item = BotItem {
            id: "i1".into(),
            number: 1,
            title: "task".into(),
            description: String::new(),
            done_means: String::new(),
            status: BotItemStatus::Planned,
            created_at: 1,
            updated_at: 1,
            closed_at: None,
        };
        let permission = BotPermission {
            request_id: "p1".into(),
            chat_id: "c1".into(),
            tool_call: json!({ "title": "ls" }),
            options: vec![],
        };
        let events = vec![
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
            Event::BotPermissionRequest {
                chat_id: "c1".into(),
                request: permission,
            },
            Event::BotPermissionClosed {
                chat_id: "c1".into(),
                request_id: "p1".into(),
            },
            Event::BotItemUpdated { item },
        ];

        for event in events {
            assert_round_trip(&event);
        }
    }

    #[test]
    fn events_subscribe_with_bots_feature_round_trips() {
        let request = Request::EventsSubscribe {
            id: 4,
            features: vec!["bots".into()],
        };
        assert_round_trip(&request);
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["type"], "events.subscribe");
        assert_eq!(value["features"][0], "bots");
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
