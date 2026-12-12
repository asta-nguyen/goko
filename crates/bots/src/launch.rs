//! Bot-specific ACP launches. The commit-message ACP presets stay separate.

use crate::error::BotError;
use crate::store::BotRecord;
use app_core::acp::{parse_command, AcpSpec};
use protocol::bot::PermissionMode::{self, *};

#[derive(Clone, Copy)]
pub enum ModeApply {
    Session(&'static str),
    OpenCode {
        permissions: &'static str,
        session: Option<&'static str>,
    },
    Gemini(&'static str),
    Daemon,
}

impl ModeApply {
    pub fn mode_value(self) -> Option<&'static str> {
        match self {
            Self::Session(value) => Some(value),
            Self::OpenCode { session, .. } => session,
            _ => None,
        }
    }

    pub fn at_launch(self) -> bool {
        matches!(self, Self::OpenCode { .. } | Self::Gemini(_))
    }
}

pub struct LaunchSpec {
    command: &'static str,
    env: &'static [(&'static str, &'static str)],
    modes: &'static [(PermissionMode, ModeApply)],
}

impl LaunchSpec {
    pub fn offered_modes(&self) -> impl Iterator<Item = PermissionMode> + '_ {
        self.modes.iter().map(|&(mode, _)| mode)
    }

    pub fn default_mode(&self) -> PermissionMode {
        // Bots default to Full access when the agent offers it.
        self.offered_modes()
            .find(|mode| *mode == FullAccess)
            .unwrap_or(self.modes[0].0)
    }

    pub fn application(&self, mode: PermissionMode) -> Option<ModeApply> {
        self.modes
            .iter()
            .find_map(|&(candidate, apply)| (candidate == mode).then_some(apply))
    }
}

const fn opencode(permissions: &'static str, session: Option<&'static str>) -> ModeApply {
    ModeApply::OpenCode {
        permissions,
        session,
    }
}

pub fn spec_for(agent: &str) -> Option<&'static LaunchSpec> {
    use ModeApply::{Daemon, Gemini, Session};
    match agent {
        "devin" => Some(&LaunchSpec {
            command: "devin acp --process-model in-process",
            env: &[],
            modes: &[
                (AcceptEdits, Session("accept-edits")),
                (Auto, Session("smart")),
                (FullAccess, Session("bypass")),
                (ReadOnly, Session("ask")),
            ],
        }),
        "claude" => Some(&LaunchSpec {
            command: "npx -y @zed-industries/claude-agent-acp",
            env: &[],
            modes: &[
                (Ask, Session("default")),
                (AcceptEdits, Session("acceptEdits")),
                (FullAccess, Session("bypassPermissions")),
                (ReadOnly, Session("plan")),
            ],
        }),
        "opencode" => {
            const SPEC: LaunchSpec = LaunchSpec {
                command: "opencode acp",
                env: &[
                    ("OPENCODE_CLIENT", "acp"),
                    ("OPENCODE_ENABLE_QUESTION_TOOL", "false"),
                ],
                modes: &[
                    (
                        Ask,
                        opencode(r#"{"edit":"ask","bash":"ask","webfetch":"ask"}"#, None),
                    ),
                    (
                        AcceptEdits,
                        opencode(r#"{"edit":"allow","bash":"ask","webfetch":"ask"}"#, None),
                    ),
                    (
                        FullAccess,
                        opencode(
                            r#"{"edit":"allow","bash":"allow","webfetch":"allow"}"#,
                            None,
                        ),
                    ),
                    (
                        ReadOnly,
                        opencode(
                            r#"{"edit":"deny","bash":"deny","webfetch":"allow"}"#,
                            Some("plan"),
                        ),
                    ),
                ],
            };
            Some(&SPEC)
        }
        "gemini" => Some(&LaunchSpec {
            command: "gemini --experimental-acp",
            env: &[],
            modes: &[
                (Ask, Gemini("default")),
                (AcceptEdits, Gemini("auto_edit")),
                (FullAccess, Gemini("yolo")),
                (ReadOnly, Gemini("plan")),
            ],
        }),
        "codex" => Some(&LaunchSpec {
            command: "npx -y @zed-industries/codex-acp",
            env: &[],
            modes: &[(Ask, Daemon), (FullAccess, Daemon)],
        }),
        _ => None,
    }
}

pub struct Launch {
    pub spec: AcpSpec,
    pub mode_value: Option<&'static str>,
}

pub fn resolve(bot: &BotRecord) -> Result<Launch, BotError> {
    resolve_agent(
        &bot.agent_id,
        &bot.agent_command,
        bot.permission_mode,
        &bot.extra_args,
    )
}

pub fn resolve_agent(
    agent: &str,
    command: &str,
    mode: PermissionMode,
    extra_args: &[String],
) -> Result<Launch, BotError> {
    let unsupported = || {
        BotError::invalid(format!(
            "Agent {agent} does not offer {}; nothing was sent.",
            mode.as_str()
        ))
    };
    let launch = spec_for(agent).ok_or_else(unsupported)?;
    let apply = launch.application(mode).ok_or_else(unsupported)?;
    let built_in = command.is_empty();
    let mut spec = parse_command(if built_in { launch.command } else { command })
        .map_err(|error| BotError::invalid(error.message))?;
    if built_in {
        spec.env.extend(
            launch
                .env
                .iter()
                .map(|&(key, value)| (key.into(), value.into())),
        );
    }
    match apply {
        ModeApply::OpenCode { permissions, .. } => {
            spec.env
                .push(("OPENCODE_PERMISSION".into(), permissions.into()));
        }
        ModeApply::Gemini(value) => {
            let mode_flag = |arg: &String| {
                matches!(
                    arg.split('=').next().unwrap_or_default(),
                    "--approval-mode" | "--yolo"
                )
            };
            let direct_cli = std::path::Path::new(&spec.program)
                .file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("gemini"));
            let short_yolo = |arg: &String| arg == "-y" || arg.starts_with("-y=");
            if spec
                .args
                .iter()
                .any(|arg| arg == "--" || mode_flag(arg) || (direct_cli && short_yolo(arg)))
                || extra_args
                    .iter()
                    .any(|arg| mode_flag(arg) || short_yolo(arg))
            {
                return Err(BotError::invalid(
                    "Gemini approval is set by the bot's permission mode; remove conflicting arguments.",
                ));
            }
            spec.args.extend(["--approval-mode".into(), value.into()]);
        }
        _ => {}
    }
    spec.args.extend_from_slice(extra_args);
    Ok(Launch {
        spec,
        mode_value: apply.mode_value(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_specs_resolve_every_offered_mode() {
        let rows = [
            (
                "devin",
                "devin acp --process-model in-process",
                &[
                    (AcceptEdits, Some("accept-edits")),
                    (Auto, Some("smart")),
                    (FullAccess, Some("bypass")),
                    (ReadOnly, Some("ask")),
                ][..],
            ),
            (
                "claude",
                "npx -y @zed-industries/claude-agent-acp",
                &[
                    (Ask, Some("default")),
                    (AcceptEdits, Some("acceptEdits")),
                    (FullAccess, Some("bypassPermissions")),
                    (ReadOnly, Some("plan")),
                ],
            ),
            (
                "opencode",
                "opencode acp",
                &[
                    (Ask, None),
                    (AcceptEdits, None),
                    (FullAccess, None),
                    (ReadOnly, Some("plan")),
                ],
            ),
            (
                "gemini",
                "gemini --experimental-acp",
                &[
                    (Ask, None),
                    (AcceptEdits, None),
                    (FullAccess, None),
                    (ReadOnly, None),
                ],
            ),
            (
                "codex",
                "npx -y @zed-industries/codex-acp",
                &[(Ask, None), (FullAccess, None)],
            ),
        ];
        for (agent, command, modes) in rows {
            let spec = spec_for(agent).unwrap();
            assert_eq!(spec.default_mode(), FullAccess);
            assert!(spec.offered_modes().eq(modes.iter().map(|&(mode, _)| mode)));
            for &(mode, value) in modes {
                let Launch { spec, mode_value } = resolve_agent(agent, "", mode, &[]).unwrap();
                assert_eq!(mode_value, value);
                let base = parse_command(command).unwrap();
                assert_eq!(spec.program, base.program);
                if agent == "gemini" {
                    let flag = match mode {
                        Ask => "default",
                        AcceptEdits => "auto_edit",
                        FullAccess => "yolo",
                        ReadOnly => "plan",
                        Auto => unreachable!(),
                    };
                    assert_eq!(
                        spec.args,
                        [base.args, vec!["--approval-mode".into(), flag.into()]].concat()
                    );
                } else {
                    assert_eq!(spec.args, base.args);
                }
                if agent == "opencode" {
                    let policies = match mode {
                        Ask => ["ask", "ask", "ask"],
                        AcceptEdits => ["allow", "ask", "ask"],
                        FullAccess => ["allow", "allow", "allow"],
                        ReadOnly => ["deny", "deny", "allow"],
                        Auto => unreachable!(),
                    };
                    assert_eq!(
                        spec.env,
                        vec![
                            ("OPENCODE_CLIENT".into(), "acp".into()),
                            ("OPENCODE_ENABLE_QUESTION_TOOL".into(), "false".into()),
                            (
                                "OPENCODE_PERMISSION".into(),
                                format!(
                                    r#"{{"edit":"{}","bash":"{}","webfetch":"{}"}}"#,
                                    policies[0], policies[1], policies[2]
                                )
                            )
                        ]
                    );
                } else {
                    assert!(spec.env.is_empty());
                }
            }
        }
    }

    #[test]
    fn custom_launch_keeps_words_and_adds_mode_and_extra_arguments() {
        let Launch { spec, mode_value } = resolve_agent(
            "devin",
            "CUSTOM=1 other --acp",
            AcceptEdits,
            &["two words".into()],
        )
        .unwrap();
        assert_eq!(spec.program, "other");
        assert_eq!(spec.args, ["--acp", "two words"]);
        assert_eq!(spec.env, [("CUSTOM".into(), "1".into())]);
        assert_eq!(mode_value, Some("accept-edits"));
        let launch = resolve_agent("gemini", "other --acp", ReadOnly, &["--debug".into()]).unwrap();
        assert_eq!(
            launch.spec.args,
            ["--acp", "--approval-mode", "plan", "--debug"]
        );
    }

    #[test]
    fn unoffered_modes_are_rejected() {
        for (agent, mode) in [
            ("devin", Ask),
            ("claude", Auto),
            ("codex", ReadOnly),
            ("unknown", Ask),
        ] {
            let Err(error) = resolve_agent(agent, "", mode, &[]) else {
                panic!("allowed {agent} {}", mode.as_str());
            };
            assert!(error.message.contains(agent));
            assert!(error.message.contains(mode.as_str()));
        }
    }

    #[test]
    fn gemini_arguments_cannot_override_the_permission_mode() {
        for extra in ["--approval-mode=yolo", "--yolo", "-y"] {
            assert!(resolve_agent("gemini", "", ReadOnly, &[extra.into()]).is_err());
        }
        assert!(resolve_agent("gemini", "gemini -- --debug", ReadOnly, &[]).is_err());
    }
}
