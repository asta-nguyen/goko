//! `gokoc`: the bot-turn CLI for items, memory, and status.

use goko_client::client::Client;
use protocol::bot::{BotCliStatus, BotItem, BotItemDetail, BotItemStatus};
use protocol::message::Request;
use std::path::Path;

#[tokio::main]
async fn main() {
    std::process::exit(run().await);
}

async fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Ok(home), Ok(token)) = (
        std::env::var("GOKO_HOME"),
        std::env::var("GOKO_BOT_CAPABILITY"),
    ) else {
        eprintln!("gokoc: run inside a Goko bot turn");
        return 2;
    };
    let bot_id = std::env::var("GOKO_BOT_ID").unwrap_or_default();
    let mut client = match Client::connect(Path::new(&home), &token).await {
        Ok(client) => client,
        Err(error) => {
            eprintln!("gokoc: {error}");
            return 1;
        }
    };
    let json = args.iter().any(|arg| arg == "--json");
    let result = match args.as_slice() {
        [bot, status] if bot == "bot" && status == "status" => {
            client.call(Request::BotCliStatus { id: 1 }).await
        }
        [bot, item, add] if bot == "bot" && item == "item" && add == "add" => {
            let Some(title) = flag(&args, "--title") else {
                return usage("item add needs --title");
            };
            client
                .call(Request::BotItemAdd {
                    id: 1,
                    bot_id,
                    title,
                    description: flag(&args, "--description"),
                    done_means: flag(&args, "--done-means"),
                })
                .await
        }
        [bot, item, list] if bot == "bot" && item == "item" && list == "list" => {
            client
                .call(Request::BotItemList {
                    id: 1,
                    bot_id,
                    include_closed: Some(args.iter().any(|arg| arg == "--all")),
                })
                .await
        }
        [bot, item, show, number] if bot == "bot" && item == "item" && show == "show" => {
            let Some(number) = number.parse().ok() else {
                return usage("item show needs a number");
            };
            client
                .call(Request::BotItemGet {
                    id: 1,
                    bot_id,
                    number,
                })
                .await
        }
        [bot, item, set, number] if bot == "bot" && item == "item" && set == "set" => {
            let Some(number) = number.parse().ok() else {
                return usage("item set needs a number");
            };
            let Some(status) = flag(&args, "--status").and_then(|value| status(&value)) else {
                return usage("item set needs --status");
            };
            client
                .call(Request::BotItemSet {
                    id: 1,
                    bot_id,
                    number,
                    status: Some(status),
                    comment: flag(&args, "--comment"),
                })
                .await
        }
        [bot, item, comment, number] if bot == "bot" && item == "item" && comment == "comment" => {
            let Some(number) = number.parse().ok() else {
                return usage("item comment needs a number");
            };
            let Some(text) = flag(&args, "--text") else {
                return usage("item comment needs --text");
            };
            client
                .call(Request::BotItemComment {
                    id: 1,
                    bot_id,
                    number,
                    text,
                })
                .await
        }
        [bot, memory, list] if bot == "bot" && memory == "memory" && list == "list" => {
            client.call(Request::BotMemoryList { id: 1, bot_id }).await
        }
        [bot, memory, forget] if bot == "bot" && memory == "memory" && forget == "forget" => {
            let Some(fact) = flag(&args, "--fact") else {
                return usage("memory forget needs --fact");
            };
            client
                .call(Request::BotMemoryForget {
                    id: 1,
                    bot_id,
                    fact,
                })
                .await
        }
        _ => return usage("unknown command"),
    };
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            eprintln!("gokoc: {error}");
            return 1;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&result).unwrap_or_else(|_| result.to_string())
        );
        return 0;
    }
    print_result(&args, &result);
    0
}

fn print_result(args: &[String], result: &serde_json::Value) {
    if args.get(1).map(String::as_str) == Some("status") {
        if let Ok(status) = serde_json::from_value::<BotCliStatus>(result.clone()) {
            println!("bot: {}", status.bot.name);
            println!("chat: {}", status.chat_id);
            println!("turn: {}", status.turn_id);
        }
        return;
    }
    if args.get(2).map(String::as_str) == Some("list")
        && args.get(1).map(String::as_str) == Some("item")
    {
        if let Some(items) = result.get("items").and_then(|items| items.as_array()) {
            for value in items {
                if let Ok(item) = serde_json::from_value::<BotItem>(value.clone()) {
                    println!("{} [{}] {}", item.number, item.status.as_str(), item.title);
                }
            }
        }
        return;
    }
    if args.get(2).map(String::as_str) == Some("show") {
        if let Ok(detail) = serde_json::from_value::<BotItemDetail>(result.clone()) {
            println!(
                "{} [{}] {}",
                detail.item.number,
                detail.item.status.as_str(),
                detail.item.title
            );
            if !detail.item.description.is_empty() {
                println!("{}", detail.item.description);
            }
            if !detail.item.done_means.is_empty() {
                println!("done when: {}", detail.item.done_means);
            }
            for event in detail.events {
                println!("{} {}: {}", event.author, event.kind, event.body);
            }
        }
        return;
    }
    if args.get(2).map(String::as_str) == Some("list")
        && args.get(1).map(String::as_str) == Some("memory")
    {
        if let Some(text) = result.get("text").and_then(|text| text.as_str()) {
            print!("{text}");
        }
        return;
    }
    if args.get(2).map(String::as_str) == Some("forget") {
        if let Some(removed) = result.get("removed").and_then(|text| text.as_str()) {
            println!("forgot: {removed}");
        }
        return;
    }
    if let Ok(item) = serde_json::from_value::<BotItem>(result.clone()) {
        println!("{} [{}] {}", item.number, item.status.as_str(), item.title);
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == name)
        .and_then(|index| args.get(index + 1).cloned())
}

fn status(value: &str) -> Option<BotItemStatus> {
    match value {
        "planned" => Some(BotItemStatus::Planned),
        "in_progress" => Some(BotItemStatus::InProgress),
        "needs_you" => Some(BotItemStatus::NeedsYou),
        "waiting" => Some(BotItemStatus::Waiting),
        "done" => Some(BotItemStatus::Done),
        "cancelled" => Some(BotItemStatus::Cancelled),
        _ => None,
    }
}

fn usage(message: &str) -> i32 {
    eprintln!("gokoc: {message}");
    2
}
