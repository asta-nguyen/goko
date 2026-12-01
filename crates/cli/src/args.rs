//! `gokoc`'s command line: the eight bot-turn commands.

use protocol::bot::{BotRequestPurpose, ItemStatus};
use protocol::team::{TeamDispatchOutcome, TeamWorkerStartInput};
use std::fs::File;
use std::io::Read;

/// Longest `--spec-file`/`--body-file` the CLI reads; larger files are refused unsent.
const TEXT_FILE_LIMIT: u64 = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Status,
    ItemAdd {
        title: String,
        description: Option<String>,
        done_means: Option<String>,
    },
    ItemList {
        all: bool,
        json: bool,
    },
    ItemShow {
        number: i64,
        json: bool,
    },
    ItemSet {
        number: i64,
        status: ItemStatus,
        comment: Option<String>,
    },
    ItemComment {
        number: i64,
        text: String,
    },
    MemoryList,
    MemoryForget {
        fact: String,
    },
    BotList {
        json: bool,
    },
    Send {
        to: String,
        purpose: BotRequestPurpose,
        text: String,
        json: bool,
    },
    Team(TeamCommand),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TeamCommand {
    TaskCreate {
        title: String,
        spec: String,
        depends_on: Vec<String>,
    },
    TaskList,
    TaskShow {
        task_id: String,
    },
    /// `None` clears a lead block; `Some` blocks the task with that reason.
    TaskUpdate {
        task_id: String,
        block_reason: Option<String>,
    },
    GateCreate {
        task_id: String,
        question: String,
        options: Vec<String>,
    },
    GateResolve {
        gate_id: String,
        resolution: String,
    },
    /// `request_id` is empty here; `commands::run` fills it in before sending.
    WorkerStart {
        start: TeamWorkerStartInput,
    },
    WorkerList,
    WorkerShow {
        worker_id: String,
    },
    WorkerRead {
        worker_id: String,
    },
    WorkerFollowUp {
        worker_id: String,
        message: String,
    },
    WorkerSend {
        to: String,
        message: String,
    },
    WorkerStop {
        worker_id: String,
    },
    WorkerAbandon {
        worker_id: String,
    },
    WorkerVerify {
        worker_id: String,
    },
    WorkerApprove {
        worker_id: String,
        prompt_id: String,
        reason: String,
    },
    WorkerDeny {
        worker_id: String,
        prompt_id: String,
        reason: String,
    },
    WorkerReply {
        question_id: String,
        body: String,
    },
    Done {
        outcome: TeamDispatchOutcome,
        summary: String,
    },
    Ask {
        question: String,
        options: Vec<String>,
    },
}

pub const USAGE: &str = "usage:
  gokoc bot status
  gokoc bot item add --title <text> [--description <text>] [--done-means <text>]
  gokoc bot item list [--all] [--json]
  gokoc bot item show <n> [--json]
  gokoc bot item set <n> --status <status> [--comment <text>]
  gokoc bot item comment <n> --text <text>
  gokoc bot memory list
  gokoc bot memory forget --fact <text>
  gokoc bot list [--json]
  gokoc bot send --to <name> --type <status|question|handoff> --text <text> [--json]
  gokoc team task create --title <text> (--spec <text> | --spec-file <path>) [--depends-on T1,T2]
  gokoc team task list
  gokoc team task show <id>
  gokoc team task update <id> (--block --reason <text> | --clear)
  gokoc team worker start (--member <name> | --agent <id> [--model <m>] [--effort <e>]) (--task <id> | --spec <text> | --spec-file <path>) [--from <worker>] [--retry-of <worker>]
  gokoc team worker list
  gokoc team worker show <worker>
  gokoc team worker read <worker>
  gokoc team worker follow-up <worker> (--message <text> | --message-file <path>)
  gokoc team worker send --to <worker|@all|@agent> (--message <text> | --message-file <path>)
  gokoc team worker stop <worker>
  gokoc team worker abandon <worker>
  gokoc team worker verify <worker>
  gokoc team worker approve <worker> --prompt <id> [--reason <text>]
  gokoc team worker deny <worker> --prompt <id> --reason <text>
  gokoc team worker reply <question-id> (--body <text> | --body-file <path>)
  gokoc team gate create --task <id> --question <text> [--options a,b]
  gokoc team gate resolve <gate-id> --resolution <text>
  gokoc team done --outcome succeeded|failed (--summary <text> | --summary-file <path>)
  gokoc team ask --question <text> [--options a,b]";

pub fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["bot", "status"] => Ok(Command::Status),
        ["bot", "list", rest @ ..] => {
            let mut json = false;
            for arg in rest {
                match *arg {
                    "--json" => json = true,
                    other => return Err(format!("unknown argument '{other}'")),
                }
            }
            Ok(Command::BotList { json })
        }
        ["bot", "send", rest @ ..] => {
            let mut to = None;
            let mut purpose = None;
            let mut text = None;
            let mut json = false;
            let mut index = 0;
            while index < rest.len() {
                let flag = rest[index];
                match flag {
                    "--json" => {
                        json = true;
                        index += 1;
                    }
                    "--to" | "--type" | "--text" => {
                        let value = rest
                            .get(index + 1)
                            .ok_or_else(|| format!("{flag} needs a value"))?
                            .to_string();
                        match flag {
                            "--to" => to = Some(value),
                            "--type" => purpose = Some(value),
                            _ => text = Some(value),
                        }
                        index += 2;
                    }
                    other => return Err(format!("unknown argument '{other}'")),
                }
            }
            let to = to.ok_or("--to is required")?;
            let purpose = purpose.ok_or("--type is required")?;
            let purpose = BotRequestPurpose::parse(&purpose)
                .ok_or_else(|| format!("invalid --type '{purpose}'"))?;
            Ok(Command::Send {
                to,
                purpose,
                text: text.ok_or("--text is required")?,
                json,
            })
        }
        ["bot", "memory", "list"] => Ok(Command::MemoryList),
        ["bot", "memory", "forget", rest @ ..] => {
            let fact = value(rest, "--fact")?.ok_or("--fact is required")?;
            Ok(Command::MemoryForget { fact })
        }
        ["bot", "item", "list", rest @ ..] => {
            let mut all = false;
            let mut json = false;
            for arg in rest {
                match *arg {
                    "--all" => all = true,
                    "--json" => json = true,
                    other => return Err(format!("unknown argument '{other}'")),
                }
            }
            Ok(Command::ItemList { all, json })
        }
        ["bot", "item", "show", rest @ ..] => {
            let (number, rest) = number(rest)?;
            let mut json = false;
            for arg in rest {
                match *arg {
                    "--json" => json = true,
                    other => return Err(format!("unknown argument '{other}'")),
                }
            }
            Ok(Command::ItemShow { number, json })
        }
        ["bot", "item", "add", rest @ ..] => {
            let mut title = None;
            let mut description = None;
            let mut done_means = None;
            let mut index = 0;
            while index < rest.len() {
                let flag = rest[index];
                match flag {
                    "--title" | "--description" | "--done-means" => {
                        let value = rest
                            .get(index + 1)
                            .ok_or_else(|| format!("{flag} needs a value"))?
                            .to_string();
                        match flag {
                            "--title" => title = Some(value),
                            "--description" => description = Some(value),
                            _ => done_means = Some(value),
                        }
                        index += 2;
                    }
                    other => return Err(format!("unknown argument '{other}'")),
                }
            }
            Ok(Command::ItemAdd {
                title: title.ok_or("--title is required")?,
                description,
                done_means,
            })
        }
        ["bot", "item", "set", rest @ ..] => {
            let (number, rest) = number(rest)?;
            let status = value(rest, "--status")?.ok_or("--status is required")?;
            let status =
                ItemStatus::parse(&status).ok_or_else(|| format!("invalid --status '{status}'"))?;
            let comment = value(rest, "--comment")?;
            Ok(Command::ItemSet {
                number,
                status,
                comment,
            })
        }
        ["bot", "item", "comment", rest @ ..] => {
            let (number, rest) = number(rest)?;
            let text = value(rest, "--text")?.ok_or("--text is required")?;
            Ok(Command::ItemComment { number, text })
        }
        ["team", rest @ ..] => team(rest).map(Command::Team),
        [] => Err("no command".into()),
        _ => Err("unknown command".into()),
    }
}

/// The leading item number and the flags after it.
fn number<'a>(args: &'a [&'a str]) -> Result<(i64, &'a [&'a str]), String> {
    let (first, rest) = args.split_first().ok_or("an item number is required")?;
    let number = first
        .parse::<i64>()
        .map_err(|_| format!("invalid item number '{first}'"))?;
    Ok((number, rest))
}

/// The value of `--flag`, scanning every pair.
fn value(args: &[&str], flag: &str) -> Result<Option<String>, String> {
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == flag {
            return args
                .get(index + 1)
                .map(|value| Some((*value).to_owned()))
                .ok_or_else(|| format!("{flag} needs a value"));
        }
        if arg.starts_with("--") {
            index += 2;
        } else {
            return Err(format!("unknown argument '{arg}'"));
        }
    }
    Ok(None)
}

/// The `gokoc team` commands: each arm lists its own valued flags and switches.
fn team(args: &[&str]) -> Result<TeamCommand, String> {
    match args {
        ["task", "create", rest @ ..] => {
            let flags = Flags::parse(
                rest,
                &["--title", "--spec", "--spec-file", "--depends-on"],
                &[],
            )?;
            Ok(TeamCommand::TaskCreate {
                title: flags.get("--title").ok_or("--title is required")?,
                spec: text_or_file(&flags, "--spec", "--spec-file")?
                    .ok_or("--spec or --spec-file is required")?,
                depends_on: list_flag(&flags, "--depends-on")?,
            })
        }
        ["task", "list", rest @ ..] => {
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::TaskList)
        }
        ["task", "show", rest @ ..] => {
            let (task_id, rest) = word(rest, "a task id")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::TaskShow { task_id })
        }
        ["task", "update", rest @ ..] => {
            let (task_id, rest) = word(rest, "a task id")?;
            let flags = Flags::parse(rest, &["--reason"], &["--block", "--clear"])?;
            let block_reason = if flags.has("--clear") {
                if flags.has("--block") {
                    return Err("--block and --clear are mutually exclusive".into());
                }
                if flags.get("--reason").is_some() {
                    return Err("--reason needs --block".into());
                }
                None
            } else if flags.has("--block") {
                Some(flags.get("--reason").ok_or("--block needs --reason")?)
            } else {
                return Err("--block or --clear is required".into());
            };
            Ok(TeamCommand::TaskUpdate {
                task_id,
                block_reason,
            })
        }
        ["worker", "start", rest @ ..] => {
            let flags = Flags::parse(
                rest,
                &[
                    "--member",
                    "--agent",
                    "--model",
                    "--effort",
                    "--task",
                    "--spec",
                    "--spec-file",
                    "--from",
                    "--retry-of",
                ],
                &[],
            )?;
            let member = flags.get("--member");
            let agent = flags.get("--agent");
            match (&member, &agent) {
                (Some(_), Some(_)) => {
                    return Err("--member and --agent are mutually exclusive".into())
                }
                (None, None) => return Err("--member or --agent is required".into()),
                _ => {}
            }
            let task = flags.get("--task");
            let spec = text_or_file(&flags, "--spec", "--spec-file")?;
            match (&task, &spec) {
                (Some(_), Some(_)) => {
                    return Err("--task cannot be combined with --spec or --spec-file".into())
                }
                (None, None) => return Err("--task, --spec or --spec-file is required".into()),
                _ => {}
            }
            Ok(TeamCommand::WorkerStart {
                start: TeamWorkerStartInput {
                    request_id: String::new(),
                    member,
                    agent,
                    model: flags.get("--model"),
                    effort: flags.get("--effort"),
                    task,
                    spec,
                    from: flags.get("--from"),
                    retry_of: flags.get("--retry-of"),
                },
            })
        }
        ["worker", "list", rest @ ..] => {
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerList)
        }
        ["worker", "show", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerShow { worker_id })
        }
        ["worker", "read", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerRead { worker_id })
        }
        ["worker", "follow-up", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            let flags = Flags::parse(rest, &["--message", "--message-file"], &[])?;
            Ok(TeamCommand::WorkerFollowUp {
                worker_id,
                message: text_or_file(&flags, "--message", "--message-file")?
                    .ok_or("--message or --message-file is required")?,
            })
        }
        ["worker", "send", rest @ ..] => {
            let flags = Flags::parse(rest, &["--to", "--message", "--message-file"], &[])?;
            Ok(TeamCommand::WorkerSend {
                to: flags.get("--to").ok_or("--to is required")?,
                message: text_or_file(&flags, "--message", "--message-file")?
                    .ok_or("--message or --message-file is required")?,
            })
        }
        ["worker", "stop", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerStop { worker_id })
        }
        ["worker", "abandon", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerAbandon { worker_id })
        }
        ["worker", "verify", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            Flags::parse(rest, &[], &[])?;
            Ok(TeamCommand::WorkerVerify { worker_id })
        }
        ["worker", "approve", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            let flags = Flags::parse(rest, &["--prompt", "--reason"], &[])?;
            Ok(TeamCommand::WorkerApprove {
                worker_id,
                prompt_id: flags.get("--prompt").ok_or("--prompt is required")?,
                reason: flags.get("--reason").unwrap_or_default(),
            })
        }
        ["worker", "deny", rest @ ..] => {
            let (worker_id, rest) = word(rest, "a worker id or label")?;
            let flags = Flags::parse(rest, &["--prompt", "--reason"], &[])?;
            Ok(TeamCommand::WorkerDeny {
                worker_id,
                prompt_id: flags.get("--prompt").ok_or("--prompt is required")?,
                reason: flags.get("--reason").ok_or("--reason is required")?,
            })
        }
        ["worker", "reply", rest @ ..] => {
            let (question_id, rest) = word(rest, "a question id")?;
            let flags = Flags::parse(rest, &["--body", "--body-file"], &[])?;
            Ok(TeamCommand::WorkerReply {
                question_id,
                body: text_or_file(&flags, "--body", "--body-file")?
                    .ok_or("--body or --body-file is required")?,
            })
        }
        ["gate", "create", rest @ ..] => {
            let flags = Flags::parse(rest, &["--task", "--question", "--options"], &[])?;
            Ok(TeamCommand::GateCreate {
                task_id: flags.get("--task").ok_or("--task is required")?,
                question: flags.get("--question").ok_or("--question is required")?,
                options: list_flag(&flags, "--options")?,
            })
        }
        ["gate", "resolve", rest @ ..] => {
            let (gate_id, rest) = word(rest, "a gate id")?;
            let flags = Flags::parse(rest, &["--resolution"], &[])?;
            Ok(TeamCommand::GateResolve {
                gate_id,
                resolution: flags
                    .get("--resolution")
                    .ok_or("--resolution is required")?,
            })
        }
        ["done", rest @ ..] => {
            let flags = Flags::parse(rest, &["--outcome", "--summary", "--summary-file"], &[])?;
            let outcome = match flags
                .get("--outcome")
                .ok_or("--outcome is required")?
                .as_str()
            {
                "succeeded" => TeamDispatchOutcome::Succeeded,
                "failed" => TeamDispatchOutcome::Failed,
                other => return Err(format!("invalid --outcome '{other}'")),
            };
            Ok(TeamCommand::Done {
                outcome,
                summary: text_or_file(&flags, "--summary", "--summary-file")?
                    .ok_or("--summary or --summary-file is required")?,
            })
        }
        ["ask", rest @ ..] => {
            let flags = Flags::parse(rest, &["--question", "--options"], &[])?;
            Ok(TeamCommand::Ask {
                question: flags.get("--question").ok_or("--question is required")?,
                options: list_flag(&flags, "--options")?,
            })
        }
        _ => Err("unknown team command".into()),
    }
}

/// `--flag value` pairs and bare switches after a command's words. Any other token is an error.
struct Flags<'a> {
    values: Vec<(&'a str, &'a str)>,
    switches: Vec<&'a str>,
}

impl<'a> Flags<'a> {
    fn parse(args: &[&'a str], valued: &[&str], switches: &[&str]) -> Result<Self, String> {
        let mut flags = Flags {
            values: Vec::new(),
            switches: Vec::new(),
        };
        let mut index = 0;
        while index < args.len() {
            let flag = args[index];
            if valued.contains(&flag) {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("{flag} needs a value"))?;
                flags.values.push((flag, *value));
                index += 2;
            } else if switches.contains(&flag) {
                flags.switches.push(flag);
                index += 1;
            } else {
                return Err(format!("unknown argument '{flag}'"));
            }
        }
        Ok(flags)
    }

    /// The last value given for `flag`, as `Command` fields take them.
    fn get(&self, flag: &str) -> Option<String> {
        self.values
            .iter()
            .rev()
            .find(|(name, _)| *name == flag)
            .map(|(_, value)| (*value).to_owned())
    }

    fn has(&self, flag: &str) -> bool {
        self.switches.contains(&flag)
    }
}

/// The leading positional word (an id) and the flags after it.
fn word<'a>(args: &'a [&'a str], what: &str) -> Result<(String, &'a [&'a str]), String> {
    match args.split_first() {
        Some((first, rest)) if !first.starts_with("--") => Ok(((*first).to_owned(), rest)),
        _ => Err(format!("{what} is required")),
    }
}

/// `--text` or `--text-file`, at most one of them. `None` when neither is given.
fn text_or_file(flags: &Flags, text: &str, file: &str) -> Result<Option<String>, String> {
    match (flags.get(text), flags.get(file)) {
        (Some(_), Some(_)) => Err(format!("{text} and {file} are mutually exclusive")),
        (Some(value), None) => Ok(Some(value)),
        (None, Some(path)) => read_text_file(file, &path).map(Some),
        (None, None) => Ok(None),
    }
}

/// Reads a UTF-8 file of at most `TEXT_FILE_LIMIT` bytes. Nothing is sent before this runs.
fn read_text_file(flag: &str, path: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(TEXT_FILE_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("cannot read {flag} '{path}': {error}"))?;
    if bytes.len() as u64 > TEXT_FILE_LIMIT {
        return Err(format!("{flag} '{path}' is larger than 16 KiB"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{flag} '{path}' is not UTF-8 text"))
}

/// A comma-separated `--flag a,b` list; empty when the flag is absent.
fn list_flag(flags: &Flags, flag: &str) -> Result<Vec<String>, String> {
    let Some(value) = flags.get(flag) else {
        return Ok(Vec::new());
    };
    let items: Vec<String> = value.split(',').map(str::to_owned).collect();
    if items.iter().any(String::is_empty) {
        return Err(format!("{flag} has an empty entry"));
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::{parse, Command, TeamCommand};
    use protocol::bot::{BotRequestPurpose, ItemStatus};
    use protocol::team::TeamDispatchOutcome;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_command_parses() {
        assert_eq!(parse(&args("bot status")).unwrap(), Command::Status);
        assert_eq!(
            parse(&args("bot memory list")).unwrap(),
            Command::MemoryList
        );
        assert_eq!(
            parse(&args("bot memory forget --fact old")).unwrap(),
            Command::MemoryForget { fact: "old".into() }
        );
        assert_eq!(
            parse(&args("bot item list --all --json")).unwrap(),
            Command::ItemList {
                all: true,
                json: true
            }
        );
        assert_eq!(
            parse(&args("bot item show 3 --json")).unwrap(),
            Command::ItemShow {
                number: 3,
                json: true
            }
        );
        assert_eq!(
            parse(&args(
                "bot item add --title Fix --description now --done-means green"
            ))
            .unwrap(),
            Command::ItemAdd {
                title: "Fix".into(),
                description: Some("now".into()),
                done_means: Some("green".into()),
            }
        );
        assert_eq!(
            parse(&args("bot item set 2 --status needs_you --comment help")).unwrap(),
            Command::ItemSet {
                number: 2,
                status: ItemStatus::NeedsYou,
                comment: Some("help".into()),
            }
        );
        assert_eq!(
            parse(&args("bot item comment 2 --text thanks")).unwrap(),
            Command::ItemComment {
                number: 2,
                text: "thanks".into(),
            }
        );
        assert_eq!(
            parse(&args("bot list")).unwrap(),
            Command::BotList { json: false }
        );
        assert_eq!(
            parse(&args("bot list --json")).unwrap(),
            Command::BotList { json: true }
        );
        assert_eq!(
            parse(&args("bot send --to PM --type handoff --text Fix --json")).unwrap(),
            Command::Send {
                to: "PM".into(),
                purpose: BotRequestPurpose::Handoff,
                text: "Fix".into(),
                json: true,
            }
        );
        assert_eq!(
            parse(&args("bot send --json --text Fix --type status --to PM")).unwrap(),
            Command::Send {
                to: "PM".into(),
                purpose: BotRequestPurpose::Status,
                text: "Fix".into(),
                json: true,
            }
        );
    }

    #[test]
    fn usage_errors_name_the_missing_or_bad_argument() {
        assert!(parse(&args("")).unwrap_err().contains("no command"));
        assert!(parse(&args("bot")).is_err());
        assert!(parse(&args("bot item show")).is_err());
        assert!(parse(&args("bot item show x")).is_err());
        assert!(parse(&args("bot item add"))
            .unwrap_err()
            .contains("--title"));
        assert!(parse(&args("bot item add --title")).is_err());
        assert!(parse(&args("bot item set 1"))
            .unwrap_err()
            .contains("--status"));
        assert!(parse(&args("bot item set 1 --status nope"))
            .unwrap_err()
            .contains("invalid --status"));
        assert!(parse(&args("bot item comment 1")).is_err());
        assert!(parse(&args("bot item list --wat")).is_err());
        assert!(parse(&args("bot memory forget")).is_err());
        assert!(parse(&args("bot list --wat")).is_err());
        assert!(parse(&args("bot send --type status --text hi"))
            .unwrap_err()
            .contains("--to is required"));
        assert!(parse(&args("bot send --to PM --text hi"))
            .unwrap_err()
            .contains("--type is required"));
        assert!(parse(&args("bot send --to PM --type status"))
            .unwrap_err()
            .contains("--text is required"));
        assert!(parse(&args("bot send --to PM --type maybe --text hi"))
            .unwrap_err()
            .contains("invalid --type 'maybe'"));
        assert!(parse(&args("bot send --to"))
            .unwrap_err()
            .contains("--to needs a value"));
        assert!(parse(&args("bot send --to PM --type"))
            .unwrap_err()
            .contains("--type needs a value"));
        assert!(parse(&args("bot send --to PM --type status --text"))
            .unwrap_err()
            .contains("--text needs a value"));
        assert!(parse(&args("bot send --to PM --type status --text hi --wat")).is_err());
    }

    fn team(text: &str) -> Result<TeamCommand, String> {
        match parse(&args(&format!("team {text}")))? {
            Command::Team(command) => Ok(command),
            other => panic!("not a team command: {other:?}"),
        }
    }

    /// A file in the temp dir with the given bytes; the caller removes it.
    fn temp_file(name: &str, bytes: &[u8]) -> String {
        let path = std::env::temp_dir().join(format!("gokoc-test-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn team_commands_parse() {
        assert_eq!(
            team("task create --title Parser --spec Write --depends-on t1,t2").unwrap(),
            TeamCommand::TaskCreate {
                title: "Parser".into(),
                spec: "Write".into(),
                depends_on: vec!["t1".into(), "t2".into()],
            }
        );
        assert_eq!(team("task list").unwrap(), TeamCommand::TaskList);
        assert_eq!(
            team("task show t1").unwrap(),
            TeamCommand::TaskShow {
                task_id: "t1".into()
            }
        );
        assert_eq!(
            team("task update t1 --block --reason waiting").unwrap(),
            TeamCommand::TaskUpdate {
                task_id: "t1".into(),
                block_reason: Some("waiting".into()),
            }
        );
        assert_eq!(
            team("task update t1 --clear").unwrap(),
            TeamCommand::TaskUpdate {
                task_id: "t1".into(),
                block_reason: None,
            }
        );
        assert_eq!(
            team("gate create --task t1 --question Ship --options yes,no").unwrap(),
            TeamCommand::GateCreate {
                task_id: "t1".into(),
                question: "Ship".into(),
                options: vec!["yes".into(), "no".into()],
            }
        );
        assert_eq!(
            team("gate resolve g1 --resolution yes").unwrap(),
            TeamCommand::GateResolve {
                gate_id: "g1".into(),
                resolution: "yes".into(),
            }
        );
        assert_eq!(
            team("worker reply q1 --body cache").unwrap(),
            TeamCommand::WorkerReply {
                question_id: "q1".into(),
                body: "cache".into(),
            }
        );
        assert_eq!(team("worker list").unwrap(), TeamCommand::WorkerList);
        assert_eq!(
            team("worker show W1").unwrap(),
            TeamCommand::WorkerShow {
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team("worker read W1").unwrap(),
            TeamCommand::WorkerRead {
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team("worker follow-up W1 --message check").unwrap(),
            TeamCommand::WorkerFollowUp {
                worker_id: "W1".into(),
                message: "check".into(),
            }
        );
        assert_eq!(
            team("worker send --to @all --message status").unwrap(),
            TeamCommand::WorkerSend {
                to: "@all".into(),
                message: "status".into(),
            }
        );
        assert!(team("worker show").is_err());
        assert!(team("worker read W1 extra").is_err());
        assert!(team("worker follow-up W1").is_err());
        assert!(team("worker send --message hi").is_err());
        assert_eq!(
            team("worker stop W1").unwrap(),
            TeamCommand::WorkerStop {
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team("worker abandon W1").unwrap(),
            TeamCommand::WorkerAbandon {
                worker_id: "W1".into(),
            }
        );
        assert!(team("worker stop").is_err());
        assert!(team("worker abandon W1 extra").is_err());
        assert_eq!(
            team("worker verify W1").unwrap(),
            TeamCommand::WorkerVerify {
                worker_id: "W1".into(),
            }
        );
        assert_eq!(
            team("worker approve W1 --prompt p1 --reason ok").unwrap(),
            TeamCommand::WorkerApprove {
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: "ok".into(),
            }
        );
        assert_eq!(
            team("worker deny W1 --prompt p1 --reason no").unwrap(),
            TeamCommand::WorkerDeny {
                worker_id: "W1".into(),
                prompt_id: "p1".into(),
                reason: "no".into(),
            }
        );
        assert!(team("worker verify").is_err());
        assert!(team("worker approve W1").is_err());
        assert!(team("worker deny W1 --prompt p1").is_err());
        assert_eq!(
            team("done --outcome failed --summary broke").unwrap(),
            TeamCommand::Done {
                outcome: TeamDispatchOutcome::Failed,
                summary: "broke".into(),
            }
        );
        assert_eq!(
            team("ask --question Which --options main,dev").unwrap(),
            TeamCommand::Ask {
                question: "Which".into(),
                options: vec!["main".into(), "dev".into()],
            }
        );
    }

    #[test]
    fn team_worker_start_parses_member_or_agent_and_task_or_spec() {
        let start = |command: TeamCommand| match command {
            TeamCommand::WorkerStart { start } => start,
            other => panic!("not a worker start: {other:?}"),
        };
        let agent = start(
            team("worker start --agent claude --model fast --effort high --task t1 --from w0 --retry-of w9")
                .unwrap(),
        );
        assert_eq!(agent.request_id, "");
        assert_eq!(agent.member, None);
        assert_eq!(agent.agent.as_deref(), Some("claude"));
        assert_eq!(agent.model.as_deref(), Some("fast"));
        assert_eq!(agent.effort.as_deref(), Some("high"));
        assert_eq!(agent.task.as_deref(), Some("t1"));
        assert_eq!(agent.spec, None);
        assert_eq!(agent.from.as_deref(), Some("w0"));
        assert_eq!(agent.retry_of.as_deref(), Some("w9"));

        let member = start(team("worker start --member Coder --spec Doit").unwrap());
        assert_eq!(member.member.as_deref(), Some("Coder"));
        assert_eq!(member.agent, None);
        assert_eq!(member.spec.as_deref(), Some("Doit"));
    }

    #[test]
    fn team_spec_file_is_read_into_the_command() {
        let path = temp_file("spec.txt", b"from a file");
        let command = team(&format!("task create --title T --spec-file {path}"));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            command.unwrap(),
            TeamCommand::TaskCreate {
                title: "T".into(),
                spec: "from a file".into(),
                depends_on: Vec::new(),
            }
        );
    }

    #[test]
    fn team_file_over_the_limit_or_unreadable_is_refused() {
        let big = temp_file("big.txt", &vec![b'a'; 16 * 1024 + 1]);
        let exact = temp_file("exact.txt", &vec![b'a'; 16 * 1024]);
        let big_error = team(&format!("done --outcome succeeded --summary-file {big}"));
        let exact_ok = team(&format!("done --outcome succeeded --summary-file {exact}"));
        std::fs::remove_file(&big).unwrap();
        std::fs::remove_file(&exact).unwrap();
        assert!(big_error.unwrap_err().contains("16 KiB"));
        assert!(exact_ok.is_ok());

        let binary = temp_file("binary.txt", &[0xff, 0xfe]);
        let not_utf8 = team(&format!("done --outcome failed --summary-file {binary}"));
        std::fs::remove_file(&binary).unwrap();
        assert!(not_utf8.unwrap_err().contains("is not UTF-8 text"));

        let missing = team("worker reply q1 --body-file /nonexistent/gokoc-missing.txt");
        assert!(missing.unwrap_err().contains("cannot read --body-file"));
    }

    #[test]
    fn team_usage_errors_name_the_missing_or_bad_argument() {
        assert!(team("").unwrap_err().contains("unknown team command"));
        assert!(team("nope").is_err());
        assert!(team("task create --spec x")
            .unwrap_err()
            .contains("--title is required"));
        assert!(team("task create --title T")
            .unwrap_err()
            .contains("--spec or --spec-file is required"));
        assert!(team("task create --title T --spec x --spec-file y")
            .unwrap_err()
            .contains("mutually exclusive"));
        assert!(team("task create --title T --spec x --depends-on t1,,t2")
            .unwrap_err()
            .contains("--depends-on has an empty entry"));
        assert!(team("task create --title T --spec x --depends-on")
            .unwrap_err()
            .contains("--depends-on needs a value"));
        assert!(team("task create --title T --spec x --wat").is_err());
        assert!(team("task list --wat").is_err());
        assert!(team("task show")
            .unwrap_err()
            .contains("a task id is required"));
        assert!(team("task show --clear").is_err());
        assert!(team("task show t1 extra").is_err());
        assert!(team("task update t1")
            .unwrap_err()
            .contains("--block or --clear"));
        assert!(team("task update t1 --block")
            .unwrap_err()
            .contains("--block needs --reason"));
        assert!(team("task update t1 --block --clear").is_err());
        assert!(team("task update t1 --clear --reason x").is_err());
        assert!(team("gate create --question Q")
            .unwrap_err()
            .contains("--task is required"));
        assert!(team("gate create --task t1")
            .unwrap_err()
            .contains("--question is required"));
        assert!(team("gate create --task t1 --question Q --options a,")
            .unwrap_err()
            .contains("--options has an empty entry"));
        assert!(team("gate resolve g1")
            .unwrap_err()
            .contains("--resolution is required"));
        assert!(team("gate resolve").is_err());
        assert!(team("worker start --task t1")
            .unwrap_err()
            .contains("--member or --agent is required"));
        assert!(team("worker start --member A --agent B --task t1")
            .unwrap_err()
            .contains("mutually exclusive"));
        assert!(team("worker start --member A")
            .unwrap_err()
            .contains("--task, --spec or --spec-file is required"));
        assert!(team("worker start --member A --task t1 --spec x")
            .unwrap_err()
            .contains("cannot be combined"));
        assert!(
            team("worker start --member A --task t1 --permission-mode auto")
                .unwrap_err()
                .contains("unknown argument '--permission-mode'")
        );
        assert!(team("worker reply q1")
            .unwrap_err()
            .contains("--body or --body-file is required"));
        assert!(team("done --summary x")
            .unwrap_err()
            .contains("--outcome is required"));
        assert!(team("done --outcome maybe --summary x")
            .unwrap_err()
            .contains("invalid --outcome 'maybe'"));
        assert!(team("done --outcome succeeded")
            .unwrap_err()
            .contains("--summary or --summary-file is required"));
        assert!(team("ask --options a,b")
            .unwrap_err()
            .contains("--question is required"));
    }
}
