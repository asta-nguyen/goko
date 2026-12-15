//! ACP-specific launch, session options, and turn data.

use crate::error::BotError;
use crate::launch::Launch;
use crate::project_skills::NativeSkills;
use crate::store::BotRecord;
use app_core::acp::{
    AcpError, AcpSpec, ConfigOption, Connection, PermissionRequest, SessionHandle,
};
use app_core::error::{BridgeError, Code};
use protocol::bot::{BotUsage, MessageKind, PermissionMode};
use protocol::message::ErrorCode;
use serde_json::{json, Value};
use std::path::Path;

pub(crate) struct LiveSession {
    pub connection: Connection,
    pub session: SessionHandle,
    launch: AcpSpec,
    pub agent: String,
    loaded_without_options: bool,
    defaults: [Option<String>; 2],
    configured: [bool; 2],
    native: Option<NativeSkills>,
    /// A hash of the skills index this session was last prompted with.
    pub sent_skills: Option<u64>,
    /// Why the stored session could not be reloaded, when this session is a
    /// new one opened in its place. Taken once, by the turn that reports it.
    pub reload_failed: Option<String>,
}

const OWNER_OPTIONS: [(&str, &str); 2] = [("model", "model"), ("thought_level", "effort")];

impl LiveSession {
    pub fn matches(&self, agent: &str, spec: &AcpSpec) -> bool {
        self.agent == agent
            && self.launch.program == spec.program
            && self.launch.args == spec.args
            && self.launch.env == spec.env
    }

    /// The skill-only root this live Claude session was opened with.
    pub fn native_fingerprint(&self) -> Option<u64> {
        self.native
            .as_ref()
            .and_then(|native| native.current_fingerprint())
    }

    pub async fn close(self) {
        self.session.close().await;
        self.connection.shutdown().await;
    }
}

pub(crate) async fn start(
    agent: &str,
    launch: &Launch,
    cwd: &Path,
    stored_session: Option<&str>,
    env: Option<[(String, String); 6]>,
    native: Option<NativeSkills>,
) -> Result<(LiveSession, bool), AcpError> {
    let meta = native
        .as_ref()
        .and_then(NativeSkills::root)
        .map(|root| json!({ "additionalRoots": [root.to_string_lossy()] }));
    let mut spec = launch.spec.clone();
    let connection = if let Some(env) = env {
        spec.env.extend(env);
        Connection::connect_in(&spec, cwd).await?
    } else {
        Connection::connect_project_worker(&spec, cwd).await?
    };
    let mut reload_failed = None;
    let loaded = if connection.supports_load_session() {
        match stored_session {
            Some(id) => match connection
                .load_session_with_meta(id, cwd, meta.clone())
                .await
            {
                Ok(session) => Some(session),
                Err(error) => {
                    tracing::warn!(
                        "bot agent {agent}: could not reload session {id}, starting a new one: {error}"
                    );
                    reload_failed = Some(error.to_string());
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    let fresh = loaded.is_none();
    let session = match loaded {
        Some(session) => session,
        None => connection.open_session_with_meta(cwd, meta).await?,
    };
    let loaded_without_options = !fresh && session.config_options().is_empty();
    let defaults = if fresh {
        OWNER_OPTIONS.map(|(category, _)| {
            option(session.config_options(), category).map(|option| option.current.clone())
        })
    } else {
        [None, None]
    };
    Ok((
        LiveSession {
            connection,
            session,
            launch: launch.spec.clone(),
            agent: agent.into(),
            loaded_without_options,
            defaults,
            configured: [false; 2],
            native,
            sent_skills: None,
            reload_failed,
        },
        fresh,
    ))
}

pub(crate) fn option<'a>(options: &'a [ConfigOption], category: &str) -> Option<&'a ConfigOption> {
    options
        .iter()
        .find(|option| option.category.as_deref() == Some(category))
}

pub(crate) async fn apply_options(
    live: &mut LiveSession,
    bot: &BotRecord,
    mode_value: Option<&str>,
    cwd: &Path,
    mut warn: impl FnMut(String) -> Result<(), BotError>,
) -> Result<(), BotError> {
    // With no option metadata from load, discover IDs in an unprompted
    // session from the same agent. Only the loaded session's reply can
    // confirm that a setting actually took effect there.
    let values = [bot.model.as_deref(), bot.effort.as_deref()];
    let unknown_options = live.loaded_without_options && live.session.config_options().is_empty();
    let mut catalog = None;
    let needs_defaults = (0..values.len())
        .any(|i| values[i].is_none() && live.configured[i] && live.defaults[i].is_none());
    if needs_defaults
        || (unknown_options && (values.iter().any(Option::is_some) || mode_value.is_some()))
    {
        if let Ok(Ok(probe)) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            live.connection.open_session(cwd),
        )
        .await
        {
            let config = probe.config_options();
            if unknown_options {
                catalog = Some(config.to_vec());
            }
            for (i, (category, _)) in OWNER_OPTIONS.iter().enumerate() {
                if live.defaults[i].is_none() {
                    live.defaults[i] =
                        option(config, category).map(|option| option.current.clone());
                }
            }
            probe.close().await;
            probe.delete().await;
        }
    }
    let session = &mut live.session;
    for (i, (category, label)) in OWNER_OPTIONS.into_iter().enumerate() {
        if let Some(value) = values[i] {
            if set_option(session, catalog.as_deref(), category, value).await {
                live.configured[i] = true;
            } else {
                warn(format!(
                    "{} does not offer {label} {value}; the agent's default is used.",
                    bot.agent_label
                ))?;
            }
        } else if live.configured[i] {
            let reset = match live.defaults[i].as_deref() {
                Some(default) => set_option(session, catalog.as_deref(), category, default).await,
                None => false,
            };
            if reset {
                live.configured[i] = false;
            } else {
                warn(format!("Could not restore the agent's default {label}."))?;
            }
        }
    }
    if let Some(value) = mode_value {
        if !set_option(session, catalog.as_deref(), "mode", value).await
            && bot.permission_mode != PermissionMode::FullAccess
        {
            return Err(BotError::invalid(format!(
                "Could not set {} to {}; nothing was sent.",
                bot.agent_label,
                bot.permission_mode.as_str()
            )));
        }
    }
    Ok(())
}

async fn set_option(
    session: &mut SessionHandle,
    catalog: Option<&[ConfigOption]>,
    category: &str,
    value: &str,
) -> bool {
    let Some(config) = option(session.config_options(), category)
        .or_else(|| option(catalog.unwrap_or_default(), category))
    else {
        return false;
    };
    if catalog.is_none() && config.current == value {
        return true;
    }
    if !config.values.iter().any(|choice| choice.value == value) {
        return false;
    }
    let id = config.id.clone();
    session
        .set_config_option(&id, value)
        .await
        .is_ok_and(|options| {
            option(&options, category).is_some_and(|option| option.current == value)
        })
}

pub(crate) enum Update {
    Text(String),
    Message(MessageKind, Value),
    Config,
    Usage(BotUsage),
    /// The agent says it compacted its history.
    Compacted,
    Ignore,
}

/// What an agent's ACP adapter writes into the reply when it compacts. None
/// of them has an ACP update of its own for it, so these whole chunks are the
/// signal: `@zed-industries/claude-agent-acp` sends "Compacting..." while
/// Claude Code compacts and "\n\nCompacting completed." at its compact
/// boundary; `@zed-industries/codex-acp` sends "Context compacted" when Codex
/// reports the context compacted. Each chunk is matched whole and only for its
/// own agent, so a reply that mentions compacting stays text.
const COMPACTION_NOTES: [(&str, &str, bool); 3] = [
    ("claude", "Compacting...", false),
    ("claude", "Compacting completed.", true),
    ("codex", "Context compacted", true),
];

/// Whether `agent` tells goko when it compacts, so a smaller context alone
/// does not mean that it did. Only Claude's adapter is known to send its note
/// every time; for every other agent the context shrinking stays the sign.
pub(crate) fn reports_compaction(agent: &str) -> bool {
    agent == "claude"
}

fn compaction_note(agent: &str, text: &str) -> Option<bool> {
    let text = text.trim();
    COMPACTION_NOTES
        .iter()
        .find(|(owner, note, _)| *owner == agent && *note == text)
        .map(|&(_, _, done)| done)
}

pub(crate) fn translate(agent: &str, update: &Value) -> Update {
    let chunk = || {
        let content = &update["content"];
        (content["type"].as_str()? == "text")
            .then(|| content["text"].as_str())
            .flatten()
    };
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => match chunk() {
            None => Update::Ignore,
            Some(text) => match compaction_note(agent, text) {
                Some(true) => Update::Compacted,
                Some(false) => Update::Ignore,
                None => Update::Text(text.into()),
            },
        },
        Some("agent_thought_chunk") => chunk().map_or(Update::Ignore, |s| {
            Update::Message(MessageKind::Thought, json!({ "text": s }))
        }),
        Some("tool_call") => Update::Message(MessageKind::ToolCall, update.clone()),
        Some("tool_call_update") => Update::Message(MessageKind::ToolResult, update.clone()),
        Some("config_option_update") => Update::Config,
        Some("usage_update") => {
            serde_json::from_value(update.clone()).map_or(Update::Ignore, Update::Usage)
        }
        _ => Update::Message(MessageKind::Unknown, update.clone()),
    }
}

pub(crate) enum Permission<'a> {
    AskOwner,
    Answer(Option<&'a str>),
}

pub(crate) fn answer_mode(mode: PermissionMode, request: &PermissionRequest) -> Permission<'_> {
    let prefix = match mode {
        PermissionMode::Ask | PermissionMode::AcceptEdits | PermissionMode::Auto => {
            return Permission::AskOwner
        }
        PermissionMode::FullAccess => "allow",
        PermissionMode::ReadOnly => match request.tool_call["kind"].as_str() {
            Some("read" | "search" | "think" | "fetch") => "allow",
            _ => "reject",
        },
    };
    Permission::Answer(
        request
            .options
            .iter()
            .find(|option| option.kind.starts_with(prefix))
            .map(|option| option.option_id.as_str()),
    )
}

pub(crate) fn acp_error(error: AcpError) -> BotError {
    let bridge = BridgeError::from(error);
    BotError {
        code: match bridge.code {
            Code::Daemon(code) => code,
            _ => ErrorCode::Internal,
        },
        message: bridge.message,
        hint: bridge.hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compaction_note_counts_only_whole_and_from_its_own_agent() {
        let chunk = |text: &str| {
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            })
        };
        let kind = |agent: &str, text: &str| match translate(agent, &chunk(text)) {
            Update::Compacted => "compacted",
            Update::Ignore => "ignored",
            Update::Text(_) => "text",
            _ => "other",
        };
        assert_eq!(kind("claude", "\n\nCompacting completed."), "compacted");
        assert_eq!(kind("claude", "Compacting..."), "ignored");
        assert_eq!(kind("codex", "Context compacted\n"), "compacted");
        assert_eq!(kind("codex", "Compacting completed."), "text");
        assert_eq!(kind("opencode", "Context compacted"), "text");
        assert_eq!(kind("claude", "Compacting completed. Next I will"), "text");
    }
}
