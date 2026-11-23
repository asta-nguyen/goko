#![cfg(unix)]

//! The bot service through the real daemon: create, turn, history, items, memory.

mod common;

use bots::service::BotService;
use common::{TempDir, TestServer};
use protocol::bot::{BotChat, BotHistory, BotInfo, BotItem, BotTurnStatus};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_bot_round_trip_through_the_daemon() {
    let home = TempDir::new("bots-ipc");
    let root = home.path().to_path_buf();
    let service = BotService::open(&root, root.join("gokoc")).expect("open the bot service");
    let server = TestServer::start_with_bots(home, Arc::new(service));
    let mut client = server.authenticated().await;

    let response = client.request(json!({ "type": "bot.list" })).await;
    assert_eq!(response["result"]["bots"], json!([]));

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let log = root.join("agent.log");
    let command = format!(
        "FAKE_ACP_CASE=ok FAKE_ACP_LOG={} python3 {}",
        log.display(),
        fixture.display()
    );
    let response = client
        .request(json!({
            "type": "bot.create",
            "name": "Scout",
            "purpose": "watch",
            "agent": { "id": "fake", "label": "Fake", "command": command },
            "extra_args": [],
            "permission_mode": "ask",
        }))
        .await;
    let bot: BotInfo = serde_json::from_value(response["result"].clone()).expect("BotInfo");
    assert_eq!(bot.name, "Scout");

    let response = client
        .request(json!({ "type": "bot.chat.open", "bot_id": bot.id }))
        .await;
    let chat: BotChat = serde_json::from_value(response["result"].clone()).expect("BotChat");
    assert!(chat.messages.is_empty());

    let response = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": bot.id,
            "chat_id": chat.chat.id,
            "text": "hello",
        }))
        .await;
    assert!(response["result"]["turn_id"].is_string());

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut done = false;
    while Instant::now() < deadline {
        let response = client
            .request(json!({ "type": "bot.chat.open", "bot_id": bot.id }))
            .await;
        let current: BotChat = serde_json::from_value(response["result"].clone()).expect("BotChat");
        if current
            .turn
            .as_ref()
            .is_some_and(|turn| turn.status == BotTurnStatus::Done)
        {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(done, "the turn should finish");

    let response = client
        .request(json!({
            "type": "bot.chat.history",
            "bot_id": bot.id,
            "chat_id": chat.chat.id,
        }))
        .await;
    let history: BotHistory =
        serde_json::from_value(response["result"].clone()).expect("BotHistory");
    assert!(history
        .messages
        .iter()
        .any(|message| message.body["text"] == "feat: demo"));

    let response = client
        .request(json!({ "type": "bot.item.add", "bot_id": bot.id, "title": "ship" }))
        .await;
    let item: BotItem = serde_json::from_value(response["result"].clone()).expect("BotItem");
    assert_eq!(item.number, 1);
    let response = client
        .request(json!({ "type": "bot.item.list", "bot_id": bot.id }))
        .await;
    assert_eq!(response["result"]["items"].as_array().unwrap().len(), 1);

    let response = client
        .request(json!({ "type": "bot.memory.list", "bot_id": bot.id }))
        .await;
    assert!(response["result"]["text"]
        .as_str()
        .unwrap()
        .contains("# Memory"));
}
