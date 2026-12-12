//! Disposable ACP probes, shared by owner requests for the same launch.

use crate::error::BotError;
use crate::{acp_driver, launch};
use app_core::acp::{AcpError, Connection};
use protocol::bot::{BotAgent, BotAgentOptions, BotChoice};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};

const TTL: Duration = Duration::from_secs(600);
type Key = (String, String);
type Reply = oneshot::Sender<BotAgentOptions>;

struct Flight {
    task: JoinHandle<()>,
    waiters: Vec<Reply>,
}

#[derive(Default)]
struct State {
    closed: bool,
    cache: HashMap<Key, (Instant, BotAgentOptions)>,
    running: HashMap<Key, Flight>,
}

pub(crate) struct OptionsProbe {
    state: Arc<Mutex<State>>,
    deadline: Duration,
}

impl Default for OptionsProbe {
    fn default() -> Self {
        Self::new(Duration::from_secs(60))
    }
}

impl OptionsProbe {
    fn new(deadline: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            deadline,
        }
    }

    pub async fn get(&self, agent: BotAgent, refresh: bool) -> Result<BotAgentOptions, BotError> {
        let spec = launch::spec_for(&agent.id)
            .ok_or_else(|| BotError::invalid(format!("Unknown agent {}", agent.id)))?;
        let key = (agent.id.clone(), agent.command.clone());
        let (send, reply) = oneshot::channel();
        {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Err(BotError::internal("the options probe is shutting down"));
            }
            state.cache.retain(|_, (at, _)| at.elapsed() < TTL);
            if let Some(flight) = state.running.get_mut(&key) {
                flight.waiters.push(send);
            } else if let Some((_, cached)) = state.cache.get(&key).filter(|_| !refresh) {
                return Ok(cached.clone());
            } else {
                let state_ref = Arc::clone(&self.state);
                let task_key = key.clone();
                let deadline = self.deadline;
                let task = tokio::spawn(async move {
                    let result = read_options(agent, spec, deadline).await;
                    let mut state = state_ref.lock().unwrap();
                    if let Some(flight) = state.running.remove(&task_key) {
                        if result.error.is_none() {
                            state
                                .cache
                                .insert(task_key, (Instant::now(), result.clone()));
                        }
                        for waiter in flight.waiters {
                            let _ = waiter.send(result.clone());
                        }
                    }
                });
                state.running.insert(
                    key,
                    Flight {
                        task,
                        waiters: vec![send],
                    },
                );
            }
        }
        reply
            .await
            .map_err(|_| BotError::internal("the options probe was stopped"))
    }

    pub async fn shutdown(&self) {
        let tasks = self.stop();
        for task in tasks {
            let _ = task.await;
        }
    }

    fn stop(&self) -> Vec<JoinHandle<()>> {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.cache.clear();
        state
            .running
            .drain()
            .map(|(_, flight)| {
                flight.task.abort();
                flight.task
            })
            .collect()
    }
}

impl Drop for OptionsProbe {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn read_options(
    agent: BotAgent,
    spec: &launch::LaunchSpec,
    deadline: Duration,
) -> BotAgentOptions {
    let mut options = BotAgentOptions {
        agent_id: agent.id.clone(),
        models: Vec::new(),
        current_model: None,
        efforts: Vec::new(),
        current_effort: None,
        permission_modes: spec.offered_modes().collect(),
        default_permission_mode: spec.default_mode(),
        error: None,
        hint: None,
    };
    let launch = launch::resolve_agent(&agent.id, &agent.command, spec.default_mode(), &[]);
    let result = match launch {
        Ok(launch) => match timeout(deadline, async {
            let (connection, session) = Connection::probe_session(&launch.spec).await?;
            let config = session.config_options().to_vec();
            session.close().await;
            session.delete().await;
            connection.shutdown().await;
            Ok::<_, AcpError>(config)
        })
        .await
        {
            Ok(result) => result.map_err(acp_driver::acp_error),
            Err(_) => Err(BotError::internal(
                "The agent did not report its options in time.",
            )),
        },
        Err(error) => Err(error),
    };
    let config = match result {
        Ok(config) => config,
        Err(error) => {
            let missing = error.message.ends_with("not on your PATH");
            options.error = Some(error.message);
            options.hint = error.hint.or_else(|| {
                Some(if missing {
                    "Install it, or set its command in Settings → ACP agents, then try again."
                        .into()
                } else {
                    "Check the agent command and sign-in in a terminal, then try again.".into()
                })
            });
            return options;
        }
    };
    let choices = |category| match acp_driver::option(&config, category) {
        Some(option) => (
            option
                .values
                .iter()
                .map(|value| BotChoice {
                    value: value.value.clone(),
                    name: value.name.clone(),
                    description: value.description.clone(),
                })
                .collect(),
            Some(option.current.clone()),
        ),
        None => (Vec::new(), None),
    };
    (options.models, options.current_model) = choices("model");
    (options.efforts, options.current_effort) = choices("thought_level");
    options.permission_modes.retain(|mode| {
        spec.application(*mode)
            .and_then(launch::ModeApply::mode_value)
            .is_none_or(|value| {
                acp_driver::option(&config, "mode")
                    .is_some_and(|mode| mode.values.iter().any(|choice| choice.value == value))
            })
    });
    if !options
        .permission_modes
        .contains(&options.default_permission_mode)
    {
        if let Some(mode) = options.permission_modes.first() {
            options.default_permission_mode = *mode;
        }
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::test_support::TempDir;
    use protocol::bot::PermissionMode::{Ask, FullAccess, ReadOnly};
    use serde_json::Value;
    use std::path::Path;

    fn fake(case: &str, dir: &Path) -> BotAgent {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../app-core/tests/fixtures/fake_acp_agent.py");
        BotAgent {
            id: "claude".into(),
            label: "Claude".into(),
            command: format!(
                "GOKO_BOT_CAPABILITY=never-in-probe FAKE_ACP_CASE={case} \
                 FAKE_ACP_LOG='{}' FAKE_ACP_PIDFILE='{}' python3 '{}'",
                dir.join("agent.log").display(),
                dir.join("agent.pid").display(),
                fixture.display(),
            ),
        }
    }

    fn log(dir: &Path) -> Vec<Value> {
        std::fs::read_to_string(dir.join("agent.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn count(dir: &Path, event: &str) -> usize {
        log(dir)
            .iter()
            .filter(|line| line["event"] == event)
            .count()
    }

    #[tokio::test]
    async fn options_list_models_efforts_and_modes_and_clean_up() {
        let dir = TempDir::new("bot-probe-options");
        let probe = OptionsProbe::default();
        let options = probe.get(fake("config", dir.path()), false).await.unwrap();
        assert_eq!(options.error, None);
        assert_eq!(options.models.len(), 4);
        assert_eq!(options.current_model.as_deref(), Some("default-model"));
        assert_eq!(options.efforts.len(), 2);
        assert_eq!(options.current_effort.as_deref(), Some("low"));
        assert_eq!(options.permission_modes, [Ask, ReadOnly]);
        assert_eq!(options.default_permission_mode, Ask);
        let log = log(dir.path());
        let cwd = log
            .iter()
            .find(|line| line["event"] == "session_new")
            .unwrap()["cwd"]
            .as_str()
            .unwrap();
        assert!(!Path::new(cwd).exists(), "probe cwd must be removed");
        assert!(log.iter().any(|line| line["event"] == "session_delete"));
        let env = log.iter().find(|line| line["event"] == "env").unwrap();
        assert!(env["GOKO_BOT_CAPABILITY"].is_null());
    }

    #[tokio::test]
    async fn concurrent_calls_share_one_probe_then_cache_unless_refreshed() {
        let dir = TempDir::new("bot-probe-cache");
        let probe = OptionsProbe::default();
        let agent = fake("config", dir.path());
        let (a, b) = tokio::join!(
            probe.get(agent.clone(), false),
            probe.get(agent.clone(), true)
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(count(dir.path(), "session_new"), 1);
        probe.get(agent.clone(), false).await.unwrap();
        assert_eq!(count(dir.path(), "session_new"), 1);
        probe.get(agent, true).await.unwrap();
        assert_eq!(count(dir.path(), "session_new"), 2);
    }

    #[tokio::test]
    async fn a_probe_timeout_returns_an_error_with_modes() {
        let dir = TempDir::new("bot-probe-timeout");
        let probe = OptionsProbe::new(Duration::from_millis(750));
        let result = probe
            .get(fake("hang_new", dir.path()), false)
            .await
            .unwrap();
        assert!(result.error.unwrap().contains("in time"));
        assert!(result.hint.is_some());
        assert_eq!(result.permission_modes.len(), 4);
        assert_eq!(result.default_permission_mode, FullAccess);
        let log = log(dir.path());
        let cwd = log
            .iter()
            .find(|line| line["event"] == "session_new")
            .unwrap()["cwd"]
            .as_str()
            .unwrap();
        assert!(!Path::new(cwd).exists());
    }

    #[tokio::test]
    async fn shutdown_kills_a_running_probe() {
        let dir = TempDir::new("bot-probe-shutdown");
        let probe = Arc::new(OptionsProbe::default());
        let running = tokio::spawn({
            let probe = probe.clone();
            let agent = fake("hang_new", dir.path());
            async move { probe.get(agent, false).await }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while count(dir.path(), "session_new") == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        probe.shutdown().await;
        assert!(running.await.unwrap().is_err());
        let log = log(dir.path());
        let cwd = log
            .iter()
            .find(|line| line["event"] == "session_new")
            .unwrap()["cwd"]
            .as_str()
            .unwrap();
        assert!(!Path::new(cwd).exists());
        #[cfg(unix)]
        {
            let pid = std::fs::read_to_string(dir.path().join("agent.pid"))
                .unwrap()
                .parse()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while unsafe { libc::kill(pid, 0) } == 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("probe process should have exited");
        }
    }
}
