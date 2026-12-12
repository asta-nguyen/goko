//! `gokoc`'s commands: build one daemon request, print its answer.

use crate::args::{Command, TeamCommand};
use goko_client::{Client, ClientError};
use protocol::bot::{
    BotCliBot, BotCliRoster, BotCliStatus, BotItem, BotItemDetail, BotMemory, BotMemoryForget,
    BotRequestReceipt,
};
use protocol::message::Request;
use protocol::team::TeamWorkerStartInput;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
struct Items {
    items: Vec<BotItem>,
}

pub async fn run(home: PathBuf, token: String, command: Command) -> Result<(), ClientError> {
    let mut client = Client::connect(&home, &token).await?;
    match command {
        Command::Status => {
            let result = client.call(|id| Request::BotCliStatus { id }).await?;
            let status: BotCliStatus = fit(result)?;
            println!("{} ({})", status.bot.name, status.bot.slug);
            println!("agent: {}", status.bot.agent_label);
            println!("chat: {}", status.chat_id);
            println!("turn: {}", status.turn_id);
        }
        Command::ItemAdd {
            title,
            description,
            done_means,
        } => {
            let result = client
                .call(|id| Request::BotItemAdd {
                    id,
                    bot_id: String::new(),
                    title,
                    description,
                    done_means,
                })
                .await?;
            print_item(&fit::<BotItem>(result)?);
        }
        Command::ItemList { all, json } => {
            let result = client
                .call(|id| Request::BotItemList {
                    id,
                    bot_id: String::new(),
                    include_closed: all,
                })
                .await?;
            if json {
                print_json(&result)?;
            } else {
                for item in fit::<Items>(result)?.items {
                    print_item(&item);
                }
            }
        }
        Command::ItemShow { number, json } => {
            let result = client
                .call(|id| Request::BotItemGet {
                    id,
                    bot_id: String::new(),
                    number,
                })
                .await?;
            if json {
                print_json(&result)?;
            } else {
                let detail: BotItemDetail = fit(result)?;
                print_item(&detail.item);
                if !detail.item.description.is_empty() {
                    println!("{}", detail.item.description);
                }
                if !detail.item.done_means.is_empty() {
                    println!("done means: {}", detail.item.done_means);
                }
                for event in detail.events {
                    println!(
                        "{} by {}: {}",
                        event.kind.as_str(),
                        event.author.as_str(),
                        event.body
                    );
                }
            }
        }
        Command::ItemSet {
            number,
            status,
            comment,
        } => {
            let result = client
                .call(|id| Request::BotItemSet {
                    id,
                    bot_id: String::new(),
                    number,
                    status: Some(status),
                    comment,
                })
                .await?;
            print_item(&fit::<BotItem>(result)?);
        }
        Command::ItemComment { number, text } => {
            let result = client
                .call(|id| Request::BotItemComment {
                    id,
                    bot_id: String::new(),
                    number,
                    text,
                })
                .await?;
            print_item(&fit::<BotItem>(result)?);
        }
        Command::MemoryList => {
            let result = client
                .call(|id| Request::BotMemoryList {
                    id,
                    bot_id: String::new(),
                })
                .await?;
            let memory: BotMemory = fit(result)?;
            print!("{}", memory.text);
            if !memory.text.ends_with('\n') {
                println!();
            }
        }
        Command::MemoryForget { fact } => {
            let result = client
                .call(|id| Request::BotMemoryForget {
                    id,
                    bot_id: String::new(),
                    fact,
                })
                .await?;
            let forgotten: BotMemoryForget = fit(result)?;
            println!("removed: {}", forgotten.removed);
        }
        Command::BotList { json } => {
            let result = client.call(|id| Request::BotCliList { id }).await?;
            if json {
                print_json(&result)?;
            } else {
                for bot in fit::<BotCliRoster>(result)?.bots {
                    print_bot(&bot);
                }
            }
        }
        Command::Send {
            to,
            purpose,
            text,
            json,
        } => {
            let result = client
                .call(|id| Request::BotRequestSend {
                    id,
                    to,
                    purpose,
                    text,
                })
                .await?;
            if json {
                print_json(&result)?;
            } else {
                let receipt: BotRequestReceipt = fit(result)?;
                println!(
                    "request {} to {} ({}) {}",
                    receipt.request_id,
                    receipt.to,
                    receipt.purpose.as_str(),
                    receipt.status.as_str()
                );
            }
        }
        Command::Team(command) => {
            let request_id = new_request_id();
            if matches!(command, TeamCommand::WorkerStart { .. }) {
                // Printed before the send so a lost answer still shows what was asked.
                println!("request {request_id}");
            }
            let result = client
                .call(|id| team_request(command, id, &request_id))
                .await?;
            print_json(&result)?;
        }
    }
    Ok(())
}

/// The daemon request for one `gokoc team` command.
pub fn team_request(command: TeamCommand, id: u64, request_id: &str) -> Request {
    match command {
        TeamCommand::TaskCreate {
            title,
            spec,
            depends_on,
        } => Request::BotTeamTaskCreate {
            id,
            title,
            spec,
            depends_on,
        },
        TeamCommand::TaskList => Request::BotTeamTaskList { id },
        TeamCommand::TaskShow { task_id } => Request::BotTeamTaskShow { id, task_id },
        TeamCommand::TaskUpdate {
            task_id,
            block_reason,
        } => Request::BotTeamTaskUpdate {
            id,
            task_id,
            block_reason,
        },
        TeamCommand::GateCreate {
            task_id,
            question,
            options,
        } => Request::BotTeamGateCreate {
            id,
            task_id,
            question,
            options,
        },
        TeamCommand::GateResolve {
            gate_id,
            resolution,
        } => Request::BotTeamGateResolve {
            id,
            thread_id: None,
            gate_id,
            resolution,
        },
        TeamCommand::WorkerStart { start } => Request::BotTeamWorkerStart {
            id,
            start: TeamWorkerStartInput {
                request_id: request_id.to_owned(),
                ..start
            },
        },
        TeamCommand::WorkerList => Request::BotTeamWorkerList { id },
        TeamCommand::WorkerShow { worker_id } => Request::BotTeamWorkerShow { id, worker_id },
        TeamCommand::WorkerRead { worker_id } => Request::BotTeamWorkerRead { id, worker_id },
        TeamCommand::WorkerFollowUp { worker_id, message } => Request::BotTeamWorkerFollowUp {
            id,
            worker_id,
            message,
            request_id: request_id.to_owned(),
        },
        TeamCommand::WorkerSend { to, message } => Request::BotTeamWorkerSend {
            id,
            to,
            message,
            request_id: request_id.to_owned(),
        },
        TeamCommand::WorkerStop { worker_id } => Request::BotTeamWorkerStop { id, worker_id },
        TeamCommand::WorkerAbandon { worker_id } => Request::BotTeamWorkerAbandon { id, worker_id },
        TeamCommand::WorkerVerify { worker_id } => Request::BotTeamWorkerVerify { id, worker_id },
        TeamCommand::WorkerApprove {
            worker_id,
            prompt_id,
            reason,
        } => Request::BotTeamWorkerApprove {
            id,
            worker_id,
            prompt_id,
            reason,
        },
        TeamCommand::WorkerDeny {
            worker_id,
            prompt_id,
            reason,
        } => Request::BotTeamWorkerDeny {
            id,
            worker_id,
            prompt_id,
            reason,
        },
        TeamCommand::WorkerReply { question_id, body } => Request::BotTeamWorkerReply {
            id,
            question_id,
            body,
        },
        TeamCommand::Done { outcome, summary } => Request::BotTeamDispatchDone {
            id,
            outcome,
            summary,
        },
        TeamCommand::Ask { question, options } => Request::BotTeamDispatchAsk {
            id,
            question,
            options,
        },
    }
}

/// Unique per invocation: the process id, the clock and a per-process counter.
fn new_request_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "gokoc-{}-{nanos:x}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn print_bot(bot: &BotCliBot) {
    let paused = if bot.paused { " paused" } else { "" };
    let turn = bot
        .turn
        .map(|turn| format!(" [{}]", turn.as_str()))
        .unwrap_or_default();
    let needs = if bot.needs_you > 0 {
        format!(" needs you: {}", bot.needs_you)
    } else {
        String::new()
    };
    println!("{} ({}){paused}{turn}{needs}", bot.name, bot.agent_label);
}

fn print_item(item: &BotItem) {
    println!("#{} [{}] {}", item.number, item.status.as_str(), item.title);
}

fn print_json(value: &Value) -> Result<(), ClientError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| ClientError::new(format!("cannot print the answer: {error}")))?;
    println!("{text}");
    Ok(())
}

fn fit<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ClientError> {
    serde_json::from_value(value).map_err(|error| {
        ClientError::new(format!(
            "the daemon's answer did not fit the expected shape: {error}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::{new_request_id, team_request};
    use crate::args::{parse, Command, TeamCommand};
    use protocol::message::Request;
    use protocol::team::{TeamDispatchOutcome, TeamWorkerStartInput};

    fn team(text: &str) -> TeamCommand {
        let words: Vec<String> = format!("team {text}")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        match parse(&words).unwrap() {
            Command::Team(command) => command,
            other => panic!("not a team command: {other:?}"),
        }
    }

    #[test]
    fn team_requests_match_the_protocol_fields() {
        assert_eq!(
            team_request(
                team("task create --title Parser --spec Write --depends-on t0"),
                1,
                "r"
            ),
            Request::BotTeamTaskCreate {
                id: 1,
                title: "Parser".into(),
                spec: "Write".into(),
                depends_on: vec!["t0".into()],
            }
        );
        assert_eq!(
            team_request(team("task list"), 2, "r"),
            Request::BotTeamTaskList { id: 2 }
        );
        assert_eq!(
            team_request(team("task show t1"), 3, "r"),
            Request::BotTeamTaskShow {
                id: 3,
                task_id: "t1".into(),
            }
        );
        assert_eq!(
            team_request(team("task update t1 --clear"), 4, "r"),
            Request::BotTeamTaskUpdate {
                id: 4,
                task_id: "t1".into(),
                block_reason: None,
            }
        );
        assert_eq!(
            team_request(
                team("gate create --task t1 --question Ship --options yes,no"),
                5,
                "r"
            ),
            Request::BotTeamGateCreate {
                id: 5,
                task_id: "t1".into(),
                question: "Ship".into(),
                options: vec!["yes".into(), "no".into()],
            }
        );
        assert_eq!(
            team_request(team("gate resolve g1 --resolution yes"), 6, "r"),
            Request::BotTeamGateResolve {
                id: 6,
                thread_id: None,
                gate_id: "g1".into(),
                resolution: "yes".into(),
            }
        );
        assert_eq!(
            team_request(team("worker reply q1 --body cache"), 7, "r"),
            Request::BotTeamWorkerReply {
                id: 7,
                question_id: "q1".into(),
                body: "cache".into(),
            }
        );
        assert_eq!(
            team_request(team("worker list"), 71, "r"),
            Request::BotTeamWorkerList { id: 71 }
        );
        assert_eq!(
            team_request(team("worker show W1"), 72, "r"),
            Request::BotTeamWorkerShow {
                id: 72,
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker read W1"), 73, "r"),
            Request::BotTeamWorkerRead {
                id: 73,
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker follow-up W1 --message check"), 74, "req-1"),
            Request::BotTeamWorkerFollowUp {
                id: 74,
                worker_id: "W1".into(),
                message: "check".into(),
                request_id: "req-1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker send --to @all --message status"), 75, "req-2"),
            Request::BotTeamWorkerSend {
                id: 75,
                to: "@all".into(),
                message: "status".into(),
                request_id: "req-2".into(),
            }
        );
        assert_eq!(
            team_request(team("worker stop W1"), 76, "r"),
            Request::BotTeamWorkerStop {
                id: 76,
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker abandon W1"), 77, "r"),
            Request::BotTeamWorkerAbandon {
                id: 77,
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker verify W1"), 78, "r"),
            Request::BotTeamWorkerVerify {
                id: 78,
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team_request(team("worker approve W1 --prompt p1"), 79, "r"),
            Request::BotTeamWorkerApprove {
                id: 79,
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: String::new(),
            }
        );
        assert_eq!(
            team_request(team("worker deny W1 --prompt p1 --reason no"), 80, "r"),
            Request::BotTeamWorkerDeny {
                id: 80,
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: "no".into(),
            }
        );
        assert_eq!(
            team_request(team("done --outcome succeeded --summary ok"), 8, "r"),
            Request::BotTeamDispatchDone {
                id: 8,
                outcome: TeamDispatchOutcome::Succeeded,
                summary: "ok".into(),
            }
        );
        assert_eq!(
            team_request(team("ask --question Which --options main"), 9, "r"),
            Request::BotTeamDispatchAsk {
                id: 9,
                question: "Which".into(),
                options: vec!["main".into()],
            }
        );
    }

    #[test]
    fn worker_start_carries_the_generated_request_id_and_file_spec() {
        let path =
            std::env::temp_dir().join(format!("gokoc-test-{}-worker-spec.txt", std::process::id()));
        std::fs::write(&path, "Do it from a file").unwrap();
        let command = team(
            "worker start --agent claude --model fast --effort high --task t1 --from w0 --retry-of w9",
        );
        let spec_command = team(&format!(
            "worker start --member Coder --spec-file {}",
            path.display()
        ));
        std::fs::remove_file(&path).unwrap();

        let request_id = new_request_id();
        assert_eq!(
            team_request(command, 10, &request_id),
            Request::BotTeamWorkerStart {
                id: 10,
                start: TeamWorkerStartInput {
                    request_id: request_id.clone(),
                    member: None,
                    agent: Some("claude".into()),
                    model: Some("fast".into()),
                    effort: Some("high".into()),
                    task: Some("t1".into()),
                    spec: None,
                    from: Some("w0".into()),
                    retry_of: Some("w9".into()),
                },
            }
        );
        assert_eq!(
            team_request(spec_command, 11, &request_id),
            Request::BotTeamWorkerStart {
                id: 11,
                start: TeamWorkerStartInput {
                    request_id,
                    member: Some("Coder".into()),
                    agent: None,
                    model: None,
                    effort: None,
                    task: None,
                    spec: Some("Do it from a file".into()),
                    from: None,
                    retry_of: None,
                },
            }
        );
    }

    #[test]
    fn request_ids_are_unique_between_invocations() {
        let first = new_request_id();
        let second = new_request_id();
        assert!(first.starts_with("gokoc-"));
        assert_ne!(first, second);
    }
}
