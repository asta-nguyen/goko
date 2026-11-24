//! Bot IPC: the owner's admin requests, the bot capability's scoped requests,
//! the opt-in event stream, and daemon shutdown with a live turn.

#![cfg(unix)]

mod common;

use common::{Client, Daemon, TempDir, TestServer};
use daemon::paths::Paths;
use protocol::PROTOCOL_VERSION;
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

async fn capability_client(socket: &Path, token: &str) -> Client {
    let mut client = Client::connect(socket).await;
    client.hello(PROTOCOL_VERSION, token).await;
    let reply = client.recv().await.expect("handshake reply");
    assert!(
        reply.get("daemon_version").is_some(),
        "expected HelloOk, got {reply}"
    );
    client
}

async fn handshake(socket: &Path, token: &str) -> Value {
    let mut client = Client::connect(socket).await;
    client.hello(PROTOCOL_VERSION, token).await;
    client.recv().await.expect("a handshake reply")
}

async fn create_bot(client: &mut Client, name: &str) -> Value {
    let reply = client
        .request(json!({
            "type": "bot.create",
            "name": name,
            "purpose": "Watch the repo",
            "agent": {"id": "fake", "label": "Fake", "command": "python3 fake"},
            "extra_args": [],
            "permission_mode": "ask",
        }))
        .await;
    assert!(reply.get("result").is_some(), "create failed: {reply}");
    reply["result"].clone()
}

#[tokio::test]
async fn a_fresh_home_lists_no_bots() {
    let server = TestServer::start_with_bots();
    let mut client = server.authenticated().await;
    let reply = client.request(json!({"type": "bot.list"})).await;
    assert_eq!(reply["result"]["bots"], json!([]));
}

#[tokio::test]
async fn a_corrupt_bot_db_leaves_health_working() {
    let home = TempDir::new("bots-corrupt");
    let paths = Paths::at(home.path()).unwrap();
    std::fs::create_dir_all(paths.bot_db()).unwrap();
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;

    let health = client.request(json!({"type": "system.health"})).await;
    assert_eq!(health["result"]["status"], "ok");
    let list = client.request(json!({"type": "bot.list"})).await;
    assert_eq!(list["error"]["code"], "internal");
    assert!(list["error"]["hint"]
        .as_str()
        .unwrap()
        .contains("daemon.log"));

    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon.exited_within(Duration::from_secs(5)).await.is_some());
}

#[tokio::test]
async fn bot_events_go_only_to_connections_that_opted_in() {
    let server = TestServer::start_with_bots();
    let mut quiet = server.authenticated().await;
    let mut listener = server.authenticated().await;
    assert!(quiet
        .request(json!({"type": "events.subscribe"}))
        .await
        .get("result")
        .is_some());
    assert!(listener
        .request(json!({"type": "events.subscribe", "features": ["bots"]}))
        .await
        .get("result")
        .is_some());

    let bot = create_bot(&mut listener, "Scout").await;
    assert!(bot["id"].is_string());
    let event = listener.recv().await.expect("a bot event");
    assert_eq!(event["type"], "bot.updated");
    assert_eq!(event["bot"]["name"], "Scout");
    assert!(
        quiet
            .next_within(Duration::from_millis(300))
            .await
            .is_none(),
        "a connection without the bots feature receives no bot events"
    );
}

#[tokio::test]
async fn a_capability_is_scoped_to_its_bot_and_its_requests() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let first = create_bot(&mut owner, "Scout").await;
    let second = create_bot(&mut owner, "Other").await;
    let first_id = first["id"].as_str().unwrap();
    let chat_id = first["chat_id"].as_str().unwrap();
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_capability(first_id, chat_id, "turn-1");

    let mut bot = capability_client(&server.paths.socket(), &token).await;
    let list = bot
        .request(json!({"type": "bot.item.list", "bot_id": first_id}))
        .await;
    assert_eq!(list["result"]["items"], json!([]));
    // `gokoc` leaves the id empty; the daemon resolves it from the capability.
    let resolved = bot
        .request(json!({"type": "bot.item.list", "bot_id": ""}))
        .await;
    assert_eq!(resolved["result"]["items"], json!([]));
    let status = bot.request(json!({"type": "bot.cli.status"})).await;
    assert_eq!(status["result"]["bot"]["id"], first_id);
    assert_eq!(status["result"]["chat_id"], chat_id);
    assert_eq!(status["result"]["turn_id"], "turn-1");

    let other = bot
        .request(json!({"type": "bot.item.list", "bot_id": second["id"]}))
        .await;
    assert_eq!(other["error"]["code"], "invalid_argument");
    assert!(other["error"]["message"]
        .as_str()
        .unwrap()
        .contains("another bot"));

    let create = bot
        .request(json!({
            "type": "session.create",
            "argv": ["sh"],
            "cwd": "/tmp",
            "cols": 80,
            "rows": 24,
            "title": "x",
        }))
        .await;
    assert_eq!(create["error"]["code"], "invalid_argument");
    let subscribe = bot.request(json!({"type": "events.subscribe"})).await;
    assert_eq!(subscribe["error"]["code"], "invalid_argument");
    let admin = bot.request(json!({"type": "bot.list"})).await;
    assert_eq!(admin["error"]["code"], "invalid_argument");

    bots.revoke_capability(&token);
    let reply = handshake(&server.paths.socket(), &token).await;
    assert_eq!(reply["error"]["code"], "auth_failed");
}

#[tokio::test]
async fn an_expired_capability_fails_the_handshake() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let bots = server.bots.as_ref().unwrap();
    let token = bots.issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "turn-2",
    );
    bots.expire_capability_after(&token, Duration::from_millis(20));
    tokio::time::sleep(Duration::from_millis(60)).await;
    let reply = handshake(&server.paths.socket(), &token).await;
    assert_eq!(reply["error"]["code"], "auth_failed");
}

#[tokio::test]
async fn the_owner_can_create_update_and_delete_a_bot_over_ipc() {
    let server = TestServer::start_with_bots();
    let mut client = server.authenticated().await;
    let bot = create_bot(&mut client, "Scout").await;
    assert!(Path::new(bot["home_path"].as_str().unwrap()).is_dir());
    let chat = client
        .request(json!({"type": "bot.chat.open", "bot_id": bot["id"]}))
        .await;
    assert_eq!(chat["result"]["chat"]["kind"], "home");
    assert_eq!(chat["result"]["messages"], json!([]));

    let updated = client
        .request(json!({
            "type": "bot.update",
            "bot_id": bot["id"],
            "name": "Scout Two",
            "permission_mode": "read-only",
            "paused": true,
        }))
        .await;
    assert_eq!(updated["result"]["name"], "Scout Two");
    assert_eq!(updated["result"]["permission_mode"], "read-only");
    assert_eq!(updated["result"]["paused"], true);

    let item = client
        .request(json!({
            "type": "bot.item.add",
            "bot_id": bot["id"],
            "title": "Check CI",
            "done_means": "green",
        }))
        .await;
    assert_eq!(item["result"]["number"], 1);
    let number = item["result"]["number"].clone();
    let detail = client
        .request(json!({"type": "bot.item.get", "bot_id": bot["id"], "number": number}))
        .await;
    assert_eq!(detail["result"]["item"]["title"], "Check CI");

    let deleted = client
        .request(json!({"type": "bot.delete", "bot_id": bot["id"], "delete_home": true}))
        .await;
    assert!(deleted.get("result").is_some(), "delete failed: {deleted}");
    assert!(!Path::new(bot["home_path"].as_str().unwrap()).exists());
    let list = client.request(json!({"type": "bot.list"})).await;
    assert_eq!(list["result"]["bots"], json!([]));
}

async fn wait_pid(path: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        assert!(Instant::now() < deadline, "the agent never wrote its pid");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while common::process_exists(pid) {
        assert!(Instant::now() < deadline, "the agent should be dead");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn system_shutdown_stops_an_open_bot_chat() {
    let home = TempDir::new("bots-shutdown");
    let paths = Paths::at(home.path()).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let pidfile = home.path().join("agent.pid");
    let command = format!(
        "FAKE_ACP_CASE=hang_prompt FAKE_ACP_PIDFILE={} python3 {}",
        pidfile.display(),
        fixture.display()
    );
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let created = client
        .request(json!({
            "type": "bot.create",
            "name": "Scout",
            "purpose": "Watch the repo",
            "agent": {"id": "fake", "label": "Fake", "command": command},
            "extra_args": [],
            "permission_mode": "ask",
        }))
        .await;
    let bot = &created["result"];
    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": bot["id"],
            "chat_id": bot["chat_id"],
            "text": "hello",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    let pid = wait_pid(&pidfile).await;

    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(
        daemon
            .exited_within(Duration::from_secs(10))
            .await
            .is_some(),
        "the daemon should exit after system.shutdown"
    );
    wait_gone(pid).await;
}

#[tokio::test]
async fn a_bot_turn_items_and_history_survive_a_restart() {
    let home = TempDir::new("bots-e2e");
    let paths = Paths::at(home.path()).unwrap();
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let log = home.path().join("agent.log");
    let command = format!(
        "FAKE_ACP_CASE=perm_options FAKE_ACP_LOG={} python3 {}",
        log.display(),
        fixture.display()
    );
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let created = client
        .request(json!({
            "type": "bot.create",
            "name": "Scout",
            "purpose": "Watch the repo",
            "agent": {"id": "fake", "label": "Fake", "command": command},
            "extra_args": [],
            "permission_mode": "ask",
        }))
        .await;
    let bot = created["result"].clone();
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let chat_id = bot["chat_id"].as_str().unwrap().to_owned();
    let opened = client
        .request(json!({"type": "bot.chat.open", "bot_id": bot_id}))
        .await;
    assert_eq!(opened["result"]["messages"], json!([]));
    client
        .request(json!({"type": "events.subscribe", "features": ["bots"]}))
        .await;

    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": bot_id,
            "chat_id": chat_id,
            "text": "hello",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");

    // Wait for the permission card, answer it, then wait for the final turn.
    let mut request_id = None;
    let mut saw_delta = false;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline && request_id.is_none() {
        let event = client.recv().await.expect("a bot event");
        match event["type"].as_str() {
            Some("bot.chat.delta") => saw_delta = true,
            Some("bot.permission.request") => {
                request_id = Some(
                    event["request"]["request_id"]
                        .as_str()
                        .expect("a request id")
                        .to_owned(),
                );
            }
            _ => {}
        }
    }
    let request_id = request_id.expect("a permission request");
    let answered = client
        .request(json!({
            "type": "bot.permission.answer",
            "bot_id": bot_id,
            "chat_id": chat_id,
            "request_id": request_id,
            "option_id": "allow",
        }))
        .await;
    assert!(
        answered.get("result").is_some(),
        "answer failed: {answered}"
    );
    let mut finished = None;
    while Instant::now() < deadline && finished.is_none() {
        let event = client.recv().await.expect("a bot event");
        match event["type"].as_str() {
            Some("bot.chat.delta") => saw_delta = true,
            Some("bot.chat.turn") => {
                let status = event["turn"]["status"].as_str().unwrap_or_default();
                if status == "done" {
                    finished = Some(());
                }
            }
            _ => {}
        }
    }
    assert!(finished.is_some(), "the turn should end done");
    assert!(saw_delta, "the assistant text should stream");

    let item = client
        .request(json!({
            "type": "bot.item.add",
            "bot_id": bot_id,
            "title": "Check CI",
            "done_means": "green",
        }))
        .await;
    let number = item["result"]["number"].clone();
    client
        .request(json!({
            "type": "bot.item.comment",
            "bot_id": bot_id,
            "number": number,
            "text": "owner note",
        }))
        .await;

    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());

    // Restart in the same home: the record, home, items, and history remain.
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let list = client.request(json!({"type": "bot.list"})).await;
    assert_eq!(list["result"]["bots"][0]["bot"]["id"], bot_id.as_str());
    let opened = client
        .request(json!({"type": "bot.chat.open", "bot_id": bot_id}))
        .await;
    let messages = opened["result"]["messages"].as_array().unwrap();
    assert!(messages
        .iter()
        .any(|message| { message["kind"] == "text" && message["body"]["text"] == "hello" }));
    assert!(messages.iter().any(|message| {
        message["kind"] == "text"
            && message["role"] == "assistant"
            && message["body"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("feat: demo"))
    }));
    assert!(messages
        .iter()
        .any(|message| { message["kind"] == "turn" && message["body"]["status"] == "done" }));
    let detail = client
        .request(json!({"type": "bot.item.get", "bot_id": bot_id, "number": number}))
        .await;
    assert_eq!(detail["result"]["item"]["title"], "Check CI");
    assert!(detail["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["kind"] == "comment" && event["body"] == "owner note"));
    client.request(json!({"type": "system.shutdown"})).await;
    assert!(daemon.exited_within(Duration::from_secs(5)).await.is_some());
}
