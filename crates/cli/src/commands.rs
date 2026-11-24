//! `gokoc`'s commands: build one daemon request, print its answer.

use crate::args::Command;
use goko_client::{Client, ClientError};
use protocol::bot::{
    BotCliBot, BotCliRoster, BotCliStatus, BotItem, BotItemDetail, BotMemory, BotMemoryForget,
    BotRequestReceipt,
};
use protocol::message::Request;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;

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
    }
    Ok(())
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
