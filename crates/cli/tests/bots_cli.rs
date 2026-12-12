//! `gokoc` against a fake daemon on a temporary socket.

#![cfg(unix)]

use protocol::frame::{self, Frame, FrameKind};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempHome(PathBuf);

impl TempHome {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("goko-cli-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Reply = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

struct FakeDaemon {
    home: TempHome,
    token: String,
    requests: Arc<Mutex<Vec<Value>>>,
    hellos: Arc<Mutex<Vec<Value>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeDaemon {
    fn start(reply: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        let home = TempHome::new();
        let socket = home.0.join("daemon.sock");
        let (ready_tx, ready_rx) = mpsc::channel();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let hellos = Arc::new(Mutex::new(Vec::new()));
        let token = "a".repeat(64);
        let reply: Reply = Arc::new(reply);
        let thread = std::thread::spawn({
            let requests = Arc::clone(&requests);
            let hellos = Arc::clone(&hellos);
            move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async move {
                    let listener = UnixListener::bind(&socket).unwrap();
                    ready_tx.send(()).unwrap();
                    let Ok((mut stream, _)) = listener.accept().await else {
                        return;
                    };
                    let Some(hello) = read_control(&mut stream).await else {
                        return;
                    };
                    hellos.lock().unwrap().push(hello);
                    write_control(&mut stream, &json!({"daemon_version": "0.2.0"})).await;
                    while let Some(request) = read_control(&mut stream).await {
                        requests.lock().unwrap().push(request.clone());
                        let id = request["id"].as_u64().unwrap();
                        let answer = reply(&request);
                        let message = if answer.get("error").is_some() {
                            json!({"id": id, "error": answer["error"]})
                        } else {
                            json!({"id": id, "result": answer})
                        };
                        write_control(&mut stream, &message).await;
                    }
                });
            }
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the fake daemon binds its socket");
        Self {
            home,
            token,
            requests,
            hellos,
            thread: Some(thread),
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_gokoc"))
            .env("GOKO_HOME", &self.home.0)
            .env("GOKO_BOT_CAPABILITY", &self.token)
            .args(args)
            .output()
            .expect("run gokoc")
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn read_control(stream: &mut UnixStream) -> Option<Value> {
    let mut header = [0_u8; 5];
    stream.read_exact(&mut header).await.ok()?;
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let mut payload = vec![0_u8; length];
    stream.read_exact(&mut payload).await.ok()?;
    serde_json::from_slice(&payload).ok()
}

async fn write_control(stream: &mut UnixStream, message: &Value) {
    let payload = serde_json::to_vec(message).unwrap();
    let bytes = frame::encode(&Frame {
        kind: FrameKind::Control,
        payload,
    })
    .unwrap();
    stream.write_all(&bytes).await.unwrap();
}

fn bot() -> Value {
    json!({
        "id": "b1",
        "name": "Scout",
        "slug": "scout",
        "agent_id": "fake",
        "agent_label": "Fake",
        "extra_args": [],
        "permission_mode": "ask",
        "paused": false,
        "home_path": "/tmp/scout",
        "chat_id": "c1",
        "created_at": 1,
        "updated_at": 2,
    })
}

fn item(number: i64) -> Value {
    json!({
        "id": format!("i{number}"),
        "number": number,
        "title": "Check CI",
        "description": "all green",
        "done_means": "CI passes",
        "status": "needs_you",
        "created_at": 1,
        "updated_at": 2,
    })
}

fn default_reply(request: &Value) -> Value {
    match request["type"].as_str().unwrap_or_default() {
        "bot.cli.status" => json!({"bot": bot(), "chat_id": "c1", "turn_id": "t1"}),
        "bot.item.list" => json!({"items": [item(1), item(2)]}),
        "bot.item.get" => json!({
            "item": item(1),
            "events": [{
                "id": "e1",
                "item_id": "i1",
                "kind": "comment",
                "body": "owner note",
                "author": "owner",
                "created_at": 3,
            }],
        }),
        "bot.item.add" | "bot.item.set" | "bot.item.comment" => item(1),
        "bot.memory.list" => json!({"text": "first fact\n"}),
        "bot.memory.forget" => json!({"removed": "first fact"}),
        "bot.cli.list" => json!({
            "bots": [
                {
                    "name": "PM",
                    "agent_label": "Claude",
                    "paused": false,
                    "turn": "running",
                    "needs_you": 2,
                },
                {
                    "name": "Coder 1",
                    "agent_label": "Codex",
                    "paused": true,
                    "needs_you": 0,
                },
            ],
        }),
        "bot.request.send" => json!({
            "request_id": "r1",
            "to": "Coder 1",
            "purpose": "handoff",
            "status": "queued",
        }),
        other => json!({"error": {"code": "internal", "message": format!("unexpected {other}")}}),
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn status_prints_the_bot_and_its_turn() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "status"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Scout (scout)"));
    assert!(text.contains("agent: Fake"));
    assert!(text.contains("chat: c1"));
    assert!(text.contains("turn: t1"));
    let requests = daemon.requests();
    assert_eq!(requests[0]["type"], "bot.cli.status");
    let hellos = daemon.hellos.lock().unwrap();
    assert_eq!(hellos[0]["token"], daemon.token);
}

#[test]
fn item_add_sends_the_fields_and_prints_the_item() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&[
        "bot",
        "item",
        "add",
        "--title",
        "Check CI",
        "--description",
        "all green",
        "--done-means",
        "CI passes",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "#1 [needs_you] Check CI");
    let requests = daemon.requests();
    assert_eq!(requests[0]["type"], "bot.item.add");
    assert_eq!(requests[0]["title"], "Check CI");
    assert_eq!(requests[0]["description"], "all green");
    assert_eq!(requests[0]["done_means"], "CI passes");
    assert_eq!(requests[0]["bot_id"], "");
}

#[test]
fn item_list_prints_rows_and_json_prints_the_result_object() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "item", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("#1 [needs_you] Check CI"));

    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "item", "list", "--all", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("\"items\""));
    assert!(text.contains("\"number\": 1"));
    let requests = daemon.requests();
    assert_eq!(requests[0]["include_closed"], true);
}

#[test]
fn item_show_prints_the_item_and_its_comments() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "item", "show", "1"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("#1 [needs_you] Check CI"));
    assert!(text.contains("all green"));
    assert!(text.contains("done means: CI passes"));
    assert!(text.contains("comment by owner: owner note"));
    assert_eq!(daemon.requests()[0]["number"], 1);

    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "item", "show", "1", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("\"item\""));
}

#[test]
fn item_set_and_comment_send_their_arguments() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&[
        "bot",
        "item",
        "set",
        "1",
        "--status",
        "done",
        "--comment",
        "closing",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "#1 [needs_you] Check CI");
    let requests = daemon.requests();
    assert_eq!(requests[0]["status"], "done");
    assert_eq!(requests[0]["comment"], "closing");

    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "item", "comment", "2", "--text", "thanks"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = daemon.requests();
    assert_eq!(requests[0]["type"], "bot.item.comment");
    assert_eq!(requests[0]["number"], 2);
    assert_eq!(requests[0]["text"], "thanks");
}

#[test]
fn memory_list_and_forget_print_their_answers() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "memory", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "first fact\n");

    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "memory", "forget", "--fact", "first"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "removed: first fact");
    assert_eq!(daemon.requests()[0]["fact"], "first");
}

#[test]
fn a_missing_environment_exits_2_with_the_bot_turn_message() {
    let output = Command::new(env!("CARGO_BIN_EXE_gokoc"))
        .env_remove("GOKO_HOME")
        .env_remove("GOKO_BOT_CAPABILITY")
        .args(["bot", "status"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("run inside a Goko bot turn"));
}

fn run_bare(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gokoc"))
        .env("GOKO_HOME", "/nonexistent-goko-home")
        .env("GOKO_BOT_CAPABILITY", "a".repeat(64))
        .args(args)
        .output()
        .expect("run gokoc")
}

#[test]
fn bot_list_prints_each_bot_and_json_prints_the_result() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "PM (Claude) [running] needs you: 2");
    assert_eq!(lines[1], "Coder 1 (Codex) paused");
    assert_eq!(daemon.requests()[0]["type"], "bot.cli.list");

    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&["bot", "list", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("\"bots\""));
    assert_eq!(text.matches("\"name\"").count(), 2);
}

#[test]
fn bot_send_sends_the_request_and_prints_the_receipt() {
    let daemon = FakeDaemon::start(default_reply);
    let output = daemon.run(&[
        "bot", "send", "--to", "Coder 1", "--type", "handoff", "--text", "Fix it",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        "request r1 to Coder 1 (handoff) queued"
    );
    let requests = daemon.requests();
    assert_eq!(requests[0]["type"], "bot.request.send");
    assert_eq!(requests[0]["to"], "Coder 1");
    assert_eq!(requests[0]["purpose"], "handoff");
    assert_eq!(requests[0]["text"], "Fix it");
}

#[test]
fn bot_send_refusal_exits_1() {
    let daemon = FakeDaemon::start(|request| {
        if request["type"] == "bot.request.send" {
            json!({"error": {
                "code": "invalid_argument",
                "message": "a bot cannot send a request to itself",
            }})
        } else {
            default_reply(request)
        }
    });
    let output = daemon.run(&[
        "bot", "send", "--to", "PM", "--type", "status", "--text", "hi",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("a bot cannot send a request to itself"));
}

#[test]
fn missing_arguments_and_unknown_commands_exit_2() {
    let output = run_bare(&["bot", "item", "add"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--title"));

    let output = run_bare(&["bot", "send", "--to", "PM", "--type", "status"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--text"));

    let output = run_bare(&[
        "bot", "send", "--to", "PM", "--type", "maybe", "--text", "hi",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("invalid --type 'maybe'"));

    let output = run_bare(&["bot", "wat"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unknown command"));
}

#[test]
fn a_daemon_error_exits_1_with_its_message() {
    let daemon = FakeDaemon::start(|request| {
        if request["type"] == "bot.item.get" {
            json!({"error": {"code": "not_found", "message": "item 9 not found"}})
        } else {
            default_reply(request)
        }
    });
    let output = daemon.run(&["bot", "item", "show", "9"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("item 9 not found"));
}
