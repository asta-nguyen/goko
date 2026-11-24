//! `gokoc`'s command line: the eight bot-turn commands.

use protocol::bot::{BotRequestPurpose, ItemStatus};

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
  gokoc bot send --to <name> --type <status|question|handoff> --text <text> [--json]";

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

#[cfg(test)]
mod tests {
    use super::{parse, Command};
    use protocol::bot::{BotRequestPurpose, ItemStatus};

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
}
