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

#[tokio::test]
async fn project_run_rejects_unregistered_projects_before_execution() {
    let home = TempDir::new("bot-run-missing");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let bot = create_bot_with(&mut owner, "Worker", "python3 fake").await;
    let reply = owner
        .request(json!({
            "type": "bot.project_run.start", "bot_id": bot["id"],
            "request_id": "749127d8-a6e9-440f-a68a-a30d4304f700",
            "project_id": "missing", "base_ref": "refs/heads/main",
            "brief": "Fix checkout", "done_means": "The regression passes"
        }))
        .await;
    assert_eq!(reply["error"]["code"], "not_found", "{reply}");
    assert!(!home.path().join("bot-worktrees").exists());
    let listed = owner
        .request(json!({"type": "bot.project_run.list", "bot_id": bot["id"]}))
        .await;
    assert_eq!(listed["result"]["runs"], json!([]));
}

fn project_repo(home: &TempDir, name: &str) -> app_core::projects::ProjectView {
    use std::{fs, process::Command};
    let root = home.path().join(name);
    fs::create_dir(&root).unwrap();
    fs::write(root.join("checkout.txt"), "72\n").unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["add", "checkout.txt"],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-m",
            "Initial",
        ],
    ] {
        let out = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let registry = app_core::store::Store::open(home.path()).unwrap();
    app_core::projects::add_project(
        &registry,
        root.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap()
}

async fn await_project_run(owner: &mut Client, bot: &Value, run: &Value, status: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let detail = owner
            .request(json!({
                "type": "bot.project_run.open", "bot_id": bot["id"], "run_id": run["id"],
            }))
            .await;
        if detail["result"]["run"]["status"] == status {
            return detail["result"].clone();
        }
        assert!(Instant::now() < deadline, "expected {status}, got {detail}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn project_run_uses_a_pinned_checkout_once_and_preserves_it_after_restart() {
    use std::fs;
    let home = TempDir::new("bot-run-edit");
    let a = project_repo(&home, "a");
    let b = project_repo(&home, "b");
    let root = Path::new(&a.project.root);
    use std::os::unix::fs::PermissionsExt;
    let hook = root.join(".git/hooks/post-checkout");
    fs::write(&hook, "#!/bin/sh\nprintf 'hook ran' > hook-ran\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let log = home.path().join("worker.log");
    let bot = create_bot_with(
        &mut owner,
        "Worker",
        &fake_agent("project_edit", &log, None),
    )
    .await;
    let input = json!({
        "type": "bot.project_run.start", "bot_id": bot["id"],
        "request_id": "205ca835-ce1e-4b41-ba40-d53dd2c5e827",
        "project_id": a.project.id, "base_ref": "refs/heads/main",
        "brief": "Fix checkout", "done_means": "Correct total is 74"
    });
    let reply = owner.request(input.clone()).await;
    assert!(reply.get("result").is_some(), "{reply}");
    let run = &reply["result"];
    let result = await_project_run(&mut owner, &bot, run, "ready_for_review").await;
    let checkout = Path::new(run["path"].as_str().unwrap());
    let base = app_core::worktrees::git(root, &["rev-parse", "refs/heads/main"]).unwrap();
    assert_eq!(run["base_sha"], String::from_utf8_lossy(&base).trim());
    assert_eq!(
        app_core::worktrees::git(checkout, &["rev-parse", "HEAD"]).unwrap(),
        base
    );
    assert_eq!(
        fs::read_to_string(checkout.join("checkout.txt")).unwrap(),
        "74\n"
    );
    for root in [root, Path::new(&b.project.root)] {
        assert_eq!(
            fs::read_to_string(root.join("checkout.txt")).unwrap(),
            "72\n"
        );
    }
    assert!(!checkout.join("hook-ran").exists());
    assert!(!checkout.join("AGENTS.md").exists());
    assert!(result["chat"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["body"]["text"] == "Fix checkout\n\nDone means: Correct total is 74"));
    let replay = owner.request(input.clone()).await;
    assert_eq!(replay["result"]["id"], run["id"]);
    let mut changed = input;
    changed["brief"] = json!("A different task");
    assert_eq!(
        owner.request(changed).await["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        log_events(&log)
            .iter()
            .filter(|e| e["event"] == "prompt")
            .count(),
        1
    );
    assert!(log_events(&log)
        .iter()
        .any(|e| e["event"] == "env" && e["GOKO_BOT_CAPABILITY"].is_null()));
    let follow_up = owner.request(json!({"type":"bot.chat.send","bot_id":bot["id"],"chat_id":run["chat_id"],"text":"Again"})).await;
    assert_eq!(follow_up["error"]["code"], "invalid_argument");
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let reopened = await_project_run(&mut owner, &bot, run, "ready_for_review").await;
    assert_eq!(reopened["chat"]["messages"], result["chat"]["messages"]);
    assert_eq!(
        fs::read_to_string(checkout.join("checkout.txt")).unwrap(),
        "74\n"
    );
}

#[tokio::test]
async fn project_run_serializes_starts_and_distinguishes_stop_from_a_crash() {
    let home = TempDir::new("bot-run-stop");
    let project = project_repo(&home, "target");
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let log = home.path().join("worker.log");
    let bot = create_bot_with(
        &mut owner,
        "Worker",
        &fake_agent("project_permission", &log, None),
    )
    .await;
    let mut input = json!({
        "type": "bot.project_run.start", "bot_id": bot["id"],
        "request_id": "9629f97d-9a0b-4fff-8888-3d9d1f52baf4",
        "project_id": project.project.id, "base_ref": "refs/heads/main",
        "brief": "Fix checkout", "done_means": "Correct total is 74"
    });
    let changed = owner
        .request(json!({
            "type": "bot.update", "bot_id": bot["id"], "paused": true,
        }))
        .await;
    assert!(changed.get("result").is_some(), "{changed}");
    assert_eq!(
        owner.request(input.clone()).await["error"]["code"],
        "invalid_argument"
    );
    let _ = owner
        .request(json!({"type": "bot.update", "bot_id": bot["id"], "paused": false}))
        .await;
    let first = owner.request(input.clone()).await["result"].clone();
    await_project_run(&mut owner, &bot, &first, "running").await;
    input["request_id"] = json!("9fcdf0bf-7e5a-4b74-89de-b6a3a5b0034e");
    let blocked = owner.request(input.clone()).await;
    assert_eq!(blocked["error"]["code"], "invalid_argument", "{blocked}");
    let deletion = owner
        .request(json!({"type":"bot.delete","bot_id":bot["id"],"delete_home":true}))
        .await;
    assert_eq!(deletion["error"]["code"], "invalid_argument");
    let cancelled = owner
        .request(json!({"type":"bot.chat.cancel","bot_id":bot["id"],"chat_id":first["chat_id"]}))
        .await;
    assert!(cancelled.get("result").is_some(), "{cancelled}");
    await_project_run(&mut owner, &bot, &first, "cancelled").await;
    let second = owner.request(input.clone()).await["result"].clone();
    await_project_run(&mut owner, &bot, &second, "running").await;
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let restored = await_project_run(&mut owner, &bot, &second, "interrupted").await;
    assert_eq!(restored["chat"]["turn"], Value::Null);
    assert_eq!(
        owner.request(input).await["result"]["status"],
        "interrupted"
    );
    let checkout = Path::new(second["path"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(checkout.join("checkout.txt")).unwrap(),
        "74\n"
    );
    assert_eq!(
        log_events(&log)
            .iter()
            .filter(|e| e["event"] == "prompt")
            .count(),
        2
    );
}

#[tokio::test]
async fn project_run_launch_failure_keeps_the_checkout_without_falling_back() {
    let home = TempDir::new("bot-run-launch");
    let project = project_repo(&home, "target");
    let paths = Paths::at(home.path()).unwrap();
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let bot = create_bot_with(
        &mut owner,
        "Worker",
        "goko-test-executable-that-does-not-exist",
    )
    .await;
    let reply = owner
        .request(json!({
            "type": "bot.project_run.start", "bot_id": bot["id"],
            "request_id": "3bf42b31-c487-4e1f-a23d-5933606ae050",
            "project_id": project.project.id, "base_ref": "refs/heads/main",
            "brief": "Fix checkout", "done_means": "Correct total is 74"
        }))
        .await;
    assert!(reply.get("result").is_some(), "{reply}");
    let run = &reply["result"];
    let detail = await_project_run(&mut owner, &bot, run, "failed").await;
    assert!(detail["run"]["error"].is_string(), "{detail}");
    assert!(Path::new(run["path"].as_str().unwrap())
        .join("checkout.txt")
        .is_file());
}

#[tokio::test]
async fn project_run_restart_during_startup_does_not_send_the_prompt() {
    let home = TempDir::new("bot-run-startup");
    let project = project_repo(&home, "target");
    let paths = Paths::at(home.path()).unwrap();
    let daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let log = home.path().join("worker.log");
    let bot = create_bot_with(&mut owner, "Worker", &fake_agent("hang_new", &log, None)).await;
    let input = json!({
        "type": "bot.project_run.start", "bot_id": bot["id"],
        "request_id": "12e10466-8791-42ca-985f-3d9ba8e42b3b",
        "project_id": project.project.id, "base_ref": "refs/heads/main",
        "brief": "Fix checkout", "done_means": "Correct total is 74"
    });
    let reply = owner.request(input.clone()).await;
    assert!(reply.get("result").is_some(), "{reply}");
    let run = &reply["result"];
    let deadline = Instant::now() + Duration::from_secs(10);
    while !log_events(&log).iter().any(|e| e["event"] == "session_new") {
        assert!(
            Instant::now() < deadline,
            "worker never started its ACP session"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    await_project_run(&mut owner, &bot, run, "preparing").await;
    drop(daemon);
    let _daemon = Daemon::start(&home);
    let mut owner = common::connect(&paths).await;
    let restored = await_project_run(&mut owner, &bot, run, "interrupted").await;
    assert!(restored["chat"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["role"] == "user"));
    assert!(Path::new(run["path"].as_str().unwrap()).is_dir());
    assert_eq!(
        owner.request(input).await["result"]["status"],
        "interrupted"
    );
    assert!(!log_events(&log).iter().any(|e| e["event"] == "prompt"));
}

#[tokio::test]
async fn project_run_capability_cannot_admit_or_list_runs() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let token = server.bots.as_ref().unwrap().issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "test-turn",
    );
    let mut caller = capability_client(&server.paths.socket(), &token).await;
    for request in [
        json!({
            "type": "bot.project_run.start", "bot_id": bot["id"],
            "request_id": "12e10466-8791-42ca-985f-3d9ba8e42b3b",
            "project_id": "unused", "base_ref": "refs/heads/main",
            "brief": "Fix checkout", "done_means": "Correct total is 74"
        }),
        json!({"type": "bot.project_run.list", "bot_id": bot["id"]}),
    ] {
        let reply = caller.request(request).await;
        assert_eq!(reply["error"]["code"], "invalid_argument");
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("capability"));
    }
}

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
    create_bot_as(client, name, "fake", "python3 fake").await
}

async fn create_bot_with(client: &mut Client, name: &str, command: &str) -> Value {
    create_bot_as(client, name, "codex", command).await
}

async fn create_bot_as(client: &mut Client, name: &str, agent_id: &str, command: &str) -> Value {
    let reply = client
        .request(json!({
            "type": "bot.create",
            "name": name,
            "purpose": "Watch the repo",
            "agent": {"id": agent_id, "label": "Fake", "command": command},
            "extra_args": [],
            "permission_mode": "ask",
        }))
        .await;
    assert!(reply.get("result").is_some(), "create failed: {reply}");
    reply["result"].clone()
}

/// A fake-agent command; `gate` makes the prompt wait for that file.
fn fake_agent(case: &str, log: &Path, gate: Option<&Path>) -> String {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let gate = gate
        .map(|gate| format!(" FAKE_ACP_GATE={}", gate.display()))
        .unwrap_or_default();
    format!(
        "FAKE_ACP_CASE={case} FAKE_ACP_LOG={}{gate} python3 {}",
        log.display(),
        fixture.display()
    )
}

fn log_events(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The capability the fake agent logged when its turn's agent started.
async fn wait_capability(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(token) = log_events(path)
            .into_iter()
            .find(|entry| entry["event"] == "env")
            .and_then(|entry| entry["GOKO_BOT_CAPABILITY"].as_str().map(str::to_owned))
        {
            return token;
        }
        assert!(
            Instant::now() < deadline,
            "the agent never logged its capability"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn history(client: &mut Client, bot: &Value) -> Vec<Value> {
    let reply = client
        .request(json!({
            "type": "bot.chat.history",
            "bot_id": bot["id"],
            "chat_id": bot["chat_id"],
        }))
        .await;
    assert!(reply.get("result").is_some(), "history failed: {reply}");
    reply["result"]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn marked(messages: &[Value], kind: &str) -> Vec<Value> {
    messages
        .iter()
        .filter(|message| message["body"]["bot_request"]["kind"] == kind)
        .cloned()
        .collect()
}

async fn wait_marked(client: &mut Client, bot: &Value, kind: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(message) = marked(&history(client, bot).await, kind).into_iter().next() {
            return message;
        }
        assert!(
            Instant::now() < deadline,
            "the {kind} message should arrive"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The hidden context message carrying `needle`.
async fn wait_context(client: &mut Client, bot: &Value, needle: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(message) = history(client, bot).await.into_iter().find(|message| {
            message["kind"] == "context"
                && message["body"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(needle))
        }) {
            return message;
        }
        assert!(
            Instant::now() < deadline,
            "the {needle} context should arrive"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Wait until the chat's last turn message is done.
async fn wait_turn_done(client: &mut Client, bot: &Value) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let done = history(client, bot)
            .await
            .iter()
            .rev()
            .find(|message| message["kind"] == "turn")
            .is_some_and(|message| message["body"]["status"] == "done");
        if done {
            return;
        }
        assert!(Instant::now() < deadline, "the turn should end done");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Handshake with `token` until it names `turn_id`, then return that client.
async fn wait_status_turn(socket: &Path, token: &str, turn_id: &str) -> Client {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let mut client = Client::connect(socket).await;
        client.hello(PROTOCOL_VERSION, token).await;
        let reply = client.recv().await.expect("a handshake reply");
        if reply.get("daemon_version").is_some() {
            let status = client.request(json!({"type": "bot.cli.status"})).await;
            if status["result"]["turn_id"] == turn_id {
                return client;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the capability should follow the turn {turn_id}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn turn_count(messages: &[Value]) -> usize {
    messages
        .iter()
        .filter(|message| message["kind"] == "turn")
        .count()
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
async fn agent_options_through_gokod() {
    let home = TempDir::new("bot-agent-options");
    let paths = Paths::at(home.path()).unwrap();
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py");
    let reply = client
        .request(json!({
            "type": "bot.agent.options",
            "agent": {"id": "claude", "label": "Claude",
                "command": format!("FAKE_ACP_CASE=config python3 '{}'", fixture.display())},
        }))
        .await;
    assert_eq!(reply["result"]["models"][1]["value"], "fast");
    assert_eq!(reply["result"]["current_effort"], "low");
    assert_eq!(
        reply["result"]["permission_modes"],
        json!(["ask", "read-only"])
    );
    assert_eq!(
        client.request(json!({"type": "system.shutdown"})).await["result"],
        json!({})
    );
    assert!(daemon.exited_within(Duration::from_secs(5)).await.is_some());
}

#[tokio::test]
async fn a_capability_cannot_ask_for_agent_options() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let token = server.bots.as_ref().unwrap().issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "turn-options",
    );
    let mut caller = capability_client(&server.paths.socket(), &token).await;
    let reply = caller
        .request(json!({
            "type": "bot.agent.options",
            "agent": {"id": "claude", "label": "Claude", "command": ""},
        }))
        .await;
    assert_eq!(reply["error"]["code"], "invalid_argument");
    assert!(reply["error"]["message"]
        .as_str()
        .unwrap()
        .contains("capability"));
}

#[tokio::test]
async fn a_home_chat_capability_cannot_read_or_mutate_teams() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let token = server.bots.as_ref().unwrap().issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "turn-teams",
    );
    let mut caller = capability_client(&server.paths.socket(), &token).await;
    for request in [
        json!({ "type": "bot.team_run.list" }),
        json!({ "type": "bot.team_preset.list" }),
        json!({ "type": "bot.team_preset.act", "action": { "kind": "preview_import", "text": "" } }),
        json!({ "type": "bot.team_run.act", "request_id": "unused", "run_id": "unused", "revision": 1, "action": { "kind": "continue" } }),
    ] {
        let reply = caller.request(request).await;
        assert_eq!(reply["error"]["code"], "invalid_argument");
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("capability"));
    }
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
async fn a_held_capability_connection_is_refused_once_the_capability_is_revoked() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let bots = server.bots.as_ref().unwrap();
    let token = bots.issue_capability(
        bot["id"].as_str().unwrap(),
        bot["chat_id"].as_str().unwrap(),
        "turn-3",
    );
    let mut held = capability_client(&server.paths.socket(), &token).await;
    let before = held.request(json!({"type": "bot.cli.status"})).await;
    assert!(before.get("result").is_some(), "{before}");
    bots.revoke_capability(&token);
    let after = held.request(json!({"type": "bot.cli.status"})).await;
    assert_eq!(after["error"]["code"], "auth_failed");
}

#[tokio::test]
async fn a_reply_too_large_for_a_frame_is_an_error_and_the_connection_survives() {
    let server = TestServer::start_with_bots();
    let mut owner = server.authenticated().await;
    let bot = create_bot(&mut owner, "Scout").await;
    let bot_id = bot["id"].as_str().unwrap();
    for number in 0..4 {
        let added = owner
            .request(json!({
                "type": "bot.item.add",
                "bot_id": bot_id,
                "title": format!("item {number}"),
                "description": "x".repeat(300 * 1024),
            }))
            .await;
        assert!(
            added.get("result").is_some(),
            "{}",
            added.to_string().chars().take(200).collect::<String>()
        );
    }
    let list = owner
        .request(json!({"type": "bot.item.list", "bot_id": bot_id}))
        .await;
    assert_eq!(list["error"]["code"], "frame_too_large");
    let health = owner.request(json!({"type": "system.health"})).await;
    assert_eq!(health["result"]["status"], "ok");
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
            "agent": {"id": "codex", "label": "Fake", "command": command},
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
            "agent": {"id": "codex", "label": "Fake", "command": command},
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

#[tokio::test]
async fn a_bot_turn_hands_off_and_receives_the_answer() {
    let home = TempDir::new("bots-handoff");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    let coder_log = home.path().join("coder.log");
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;
    let coder = create_bot_with(&mut client, "Coder 1", &fake_agent("ok", &coder_log, None)).await;

    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "do it",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    let token = wait_capability(&pm_log).await;
    let mut caller = capability_client(&paths.socket(), &token).await;

    let reply = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "coder 1",
            "purpose": "handoff",
            "text": "Fix it",
        }))
        .await;
    assert_eq!(reply["result"]["status"], "running", "send failed: {reply}");
    assert_eq!(reply["result"]["to"], "Coder 1");
    assert_eq!(reply["result"]["purpose"], "handoff");

    let answer = wait_marked(&mut client, &pm, "answer").await;
    assert_eq!(answer["body"]["text"], "feat: demo");
    assert_eq!(answer["role"], "user");
    assert_eq!(answer["body"]["bot_request"]["to"], "Coder 1");
    let coder_messages = history(&mut client, &coder).await;
    let requests = marked(&coder_messages, "request");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["body"]["text"], "Fix it");
    assert_eq!(requests[0]["body"]["bot_request"]["from"], "PM");

    let roster = caller.request(json!({"type": "bot.cli.list"})).await;
    let bots = roster["result"]["bots"].as_array().expect("a roster");
    let names: Vec<_> = bots.iter().map(|bot| bot["name"].clone()).collect();
    assert_eq!(names, vec![json!("PM"), json!("Coder 1")]);
    assert!(bots.iter().all(|bot| bot.get("home_path").is_none()));

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}

#[tokio::test]
async fn the_owner_cannot_send_bot_requests() {
    let server = TestServer::start_with_bots();
    let mut client = server.authenticated().await;
    let sent = client
        .request(json!({
            "type": "bot.request.send",
            "to": "Scout",
            "purpose": "question",
            "text": "hello",
        }))
        .await;
    assert_eq!(sent["error"]["code"], "invalid_argument");
    assert!(sent["error"]["message"]
        .as_str()
        .unwrap()
        .contains("bot turn"));

    let roster = client.request(json!({"type": "bot.cli.list"})).await;
    assert_eq!(roster["error"]["code"], "invalid_argument");
    assert!(roster["error"]["message"]
        .as_str()
        .unwrap()
        .contains("bot.cli.list"));
}

#[tokio::test]
async fn bot_request_refusals_are_domain_errors() {
    let home = TempDir::new("bots-request-refusals");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    let coder_log = home.path().join("coder.log");
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;
    let coder = create_bot_with(&mut client, "Coder 1", &fake_agent("ok", &coder_log, None)).await;

    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "do it",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    let token = wait_capability(&pm_log).await;
    let mut caller = capability_client(&paths.socket(), &token).await;

    let itself = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "pm",
            "purpose": "question",
            "text": "hello",
        }))
        .await;
    assert_eq!(itself["error"]["code"], "invalid_argument");
    assert!(itself["error"]["message"]
        .as_str()
        .unwrap()
        .contains("itself"));

    let unknown = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "Nobody",
            "purpose": "question",
            "text": "hello",
        }))
        .await;
    assert_eq!(unknown["error"]["code"], "not_found");
    assert!(unknown["error"]["message"]
        .as_str()
        .unwrap()
        .contains("the bots are: PM, Coder 1"));

    let paused = client
        .request(json!({
            "type": "bot.update",
            "bot_id": coder["id"],
            "paused": true,
        }))
        .await;
    assert_eq!(paused["result"]["paused"], true);
    let refused = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "coder 1",
            "purpose": "question",
            "text": "hello",
        }))
        .await;
    assert_eq!(refused["error"]["code"], "invalid_argument");
    assert_eq!(refused["error"]["message"], "Coder 1 is paused");

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}

#[tokio::test]
async fn deleting_the_target_answers_the_sender() {
    let home = TempDir::new("bots-request-delete");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    let coder_log = home.path().join("coder.log");
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;
    let coder = create_bot_with(
        &mut client,
        "Coder 1",
        &fake_agent("hang_prompt", &coder_log, None),
    )
    .await;

    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "do it",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    let token = wait_capability(&pm_log).await;
    let mut caller = capability_client(&paths.socket(), &token).await;
    let reply = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "Coder 1",
            "purpose": "question",
            "text": "Are you there?",
        }))
        .await;
    assert_eq!(reply["result"]["status"], "running", "send failed: {reply}");

    let deleted = client
        .request(json!({"type": "bot.delete", "bot_id": coder["id"], "delete_home": true}))
        .await;
    assert!(deleted.get("result").is_some(), "delete failed: {deleted}");

    let error = wait_marked(&mut client, &pm, "error").await;
    assert_eq!(error["body"]["text"], "the bot was deleted");
    assert_eq!(marked(&history(&mut client, &pm).await, "error").len(), 1);

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}

#[tokio::test]
async fn a_full_handoff_round_trip_through_gokod() {
    let home = TempDir::new("bots-round-trip");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    let coder_log = home.path().join("coder.log");
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;
    let coder = create_bot_with(&mut client, "Coder 1", &fake_agent("ok", &coder_log, None)).await;

    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "do it",
        }))
        .await;
    assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    let token = wait_capability(&pm_log).await;
    let mut caller = capability_client(&paths.socket(), &token).await;

    let reply = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "Coder 1",
            "purpose": "handoff",
            "text": "Fix it",
        }))
        .await;
    assert_eq!(reply["result"]["status"], "running", "send failed: {reply}");

    // The target's request turn: one request message and the hidden block.
    let request = wait_marked(&mut client, &coder, "request").await;
    assert_eq!(request["role"], "user");
    assert_eq!(request["body"]["text"], "Fix it");
    let coder_messages = history(&mut client, &coder).await;
    assert_eq!(marked(&coder_messages, "request").len(), 1);
    let block = wait_context(&mut client, &coder, "<bot-request>").await;
    assert!(block["body"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("Fix it")));

    // The sender's chat: the sent line, then the answer, which queues behind
    // the still-running first turn.
    let line = wait_marked(&mut client, &pm, "sent").await;
    assert_eq!(line["role"], "system");
    assert_eq!(line["body"]["text"], "PM asked Coder 1 (handoff)");
    let answer = wait_marked(&mut client, &pm, "answer").await;
    assert_eq!(answer["role"], "user");
    assert_eq!(answer["body"]["text"], "feat: demo");
    assert_eq!(marked(&history(&mut client, &pm).await, "answer").len(), 1);

    // Opening the gate ends the first turn and runs the queued answer turn.
    std::fs::write(&pm_gate, b"").unwrap();
    let answer_block = wait_context(&mut client, &pm, "<bot-request-answer>").await;
    assert!(answer_block["body"]["text"]
        .as_str()
        .is_some_and(|text| text.contains("Fix it")));
    assert_eq!(marked(&history(&mut client, &pm).await, "answer").len(), 1);
    wait_turn_done(&mut client, &pm).await;

    // A later turn of the same session: the token is re-armed, and a status
    // needs no turn in the target.
    std::fs::remove_file(&pm_gate).unwrap();
    let sent = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "again",
        }))
        .await;
    let second = sent["result"]["turn_id"]
        .as_str()
        .expect("a turn id")
        .to_owned();
    assert_eq!(wait_capability(&pm_log).await, token);
    let mut caller = wait_status_turn(&paths.socket(), &token, &second).await;
    let turns = turn_count(&history(&mut client, &coder).await);
    let reply = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "Coder 1",
            "purpose": "status",
            "text": "CI is green",
        }))
        .await;
    assert_eq!(
        reply["result"]["status"], "delivered",
        "send failed: {reply}"
    );
    let status = wait_marked(&mut client, &coder, "status").await;
    assert_eq!(status["role"], "user");
    assert_eq!(status["body"]["text"], "CI is green");
    assert_eq!(turn_count(&history(&mut client, &coder).await), turns);

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}

#[tokio::test]
async fn a_capability_works_in_a_later_turn_of_the_session() {
    let home = TempDir::new("bots-capability-turn");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    std::fs::write(&pm_gate, b"").unwrap();
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;

    let first = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "one",
        }))
        .await;
    assert!(
        first["result"]["turn_id"].is_string(),
        "send failed: {first}"
    );
    let token = wait_capability(&pm_log).await;
    wait_turn_done(&mut client, &pm).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;

    std::fs::remove_file(&pm_gate).unwrap();
    let second = client
        .request(json!({
            "type": "bot.chat.send",
            "bot_id": pm["id"],
            "chat_id": pm["chat_id"],
            "text": "two",
        }))
        .await;
    let turn_id = second["result"]["turn_id"]
        .as_str()
        .expect("a turn id")
        .to_owned();
    let mut caller = wait_status_turn(&paths.socket(), &token, &turn_id).await;
    let status = caller.request(json!({"type": "bot.cli.status"})).await;
    assert_eq!(status["result"]["turn_id"], turn_id);
    assert_eq!(status["result"]["bot"]["id"], pm["id"]);
    let envs = log_events(&pm_log)
        .iter()
        .filter(|entry| entry["event"] == "env")
        .count();
    assert_eq!(envs, 1, "the second turn should reuse the agent process");

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}

#[tokio::test]
async fn a_restart_resumes_a_queued_request() {
    let home = TempDir::new("bots-request-restart");
    let paths = Paths::at(home.path()).unwrap();
    let pm_log = home.path().join("pm.log");
    let pm_gate = home.path().join("pm.gate");
    let coder_log = home.path().join("coder.log");
    let coder_gate = home.path().join("coder.gate");
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let pm = create_bot_with(
        &mut client,
        "PM",
        &fake_agent("gate", &pm_log, Some(&pm_gate)),
    )
    .await;
    let coder = create_bot_with(
        &mut client,
        "Coder 1",
        &fake_agent("gate", &coder_log, Some(&coder_gate)),
    )
    .await;

    for bot in [&pm, &coder] {
        let sent = client
            .request(json!({
                "type": "bot.chat.send",
                "bot_id": bot["id"],
                "chat_id": bot["chat_id"],
                "text": "work",
            }))
            .await;
        assert!(sent["result"]["turn_id"].is_string(), "send failed: {sent}");
    }
    let token = wait_capability(&pm_log).await;
    let mut caller = capability_client(&paths.socket(), &token).await;
    let reply = caller
        .request(json!({
            "type": "bot.request.send",
            "to": "Coder 1",
            "purpose": "question",
            "text": "Are you there?",
        }))
        .await;
    assert_eq!(reply["result"]["status"], "queued", "send failed: {reply}");

    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());

    // The queued request starts on the next daemon and its answer arrives.
    std::fs::write(&coder_gate, b"").unwrap();
    let mut daemon = Daemon::start(&home);
    let mut client = common::connect(&paths).await;
    let answer = wait_marked(&mut client, &pm, "answer").await;
    assert_eq!(answer["body"]["text"], "feat: demo");

    std::fs::write(&pm_gate, b"").unwrap();
    let reply = client.request(json!({"type": "system.shutdown"})).await;
    assert_eq!(reply["result"], json!({}));
    assert!(daemon
        .exited_within(Duration::from_secs(10))
        .await
        .is_some());
}
