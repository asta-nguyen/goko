//! Team worker IPC: scoped capability tokens for a team lead and a worker,
//! their isolation from each other and from Home, and worker start validation.

#![cfg(unix)]

mod common;

use bots::capability::CallerScope;
use common::{Client, TempDir, TestServer};
use protocol::PROTOCOL_VERSION;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-core/tests/fixtures/fake_acp_agent.py")
}

// A canonical message UUID unique within one test.
fn message_id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

async fn result(client: &mut Client, value: Value) -> Value {
    let reply = client.request(value).await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"].clone()
}

async fn bot(client: &mut Client, home: &TempDir, name: &str) -> Value {
    let command = format!(
        "FAKE_ACP_CASE=hang_prompt FAKE_ACP_LOG='{}' python3 '{}'",
        home.path().join(format!("{name}.log")).display(),
        fixture().display()
    );
    result(
        client,
        json!({
            "type":"bot.create", "name":name, "purpose":"","permission_mode":"accept-edits",
            "extra_args":[], "agent":{"id":"devin","label":"Devin","command":command}
        }),
    )
    .await
}

async fn team_with_lead(client: &mut Client, home: &TempDir) -> (Value, Value) {
    let lead = bot(client, home, "pm").await;
    let lead_id = lead["id"].as_str().unwrap();
    let member = json!({"bot_id": lead_id, "name":"unused", "role":"lead"});
    let empty = || json!({"bot_id":"", "name":"", "guidance":""});
    let team = result(
        client,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "name":"Workers",
                "roles": {
                    "pm": {"bot_id": lead_id, "name":"unused", "guidance":""},
                    "dev": empty(),
                    "qa": empty(),
                },
                "members": [member],
            }
        }),
    )
    .await;
    (team, lead)
}

async fn new_thread(client: &mut Client, team_id: &str, n: u32) -> String {
    let reply = client
        .request(json!({
            "type":"bot.team_thread.post", "team_id":team_id, "thread_id":null,
            "message_id":message_id(n), "text":"Ship it"
        }))
        .await;
    assert!(reply.get("result").is_some(), "{reply}");
    reply["result"]["thread"]["id"].as_str().unwrap().to_owned()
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

fn refused(reply: &Value) -> bool {
    reply["error"]["code"] == "invalid_argument"
        && reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("cannot send this request")
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// A registered project checkout with one commit on `main`.
fn repo(home: &TempDir) -> (String, PathBuf) {
    repo_named(home, "project")
}

fn repo_named(home: &TempDir, name: &str) -> (String, PathBuf) {
    let root = home.path().join(name);
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("checkout.txt"), "72\n").unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["add", "checkout.txt"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-m",
            "Base",
        ],
    );
    let registry = app_core::store::Store::open(home.path()).unwrap();
    let view = app_core::projects::add_project(
        &registry,
        root.to_str().unwrap(),
        app_core::store::DEFAULT_WORKSPACE_ID,
    )
    .unwrap();
    (view.project.id, root)
}

async fn hanging_bot(client: &mut Client, home: &Path, name: &str, case: &str) -> Value {
    let command = format!(
        "FAKE_ACP_CASE={case} FAKE_ACP_TEAM_CLI='{}' FAKE_ACP_LOG='{}' python3 '{}'",
        common::gokoc().display(),
        home.join(format!("{name}.log")).display(),
        fixture().display()
    );
    result(
        client,
        json!({
            "type":"bot.create", "name":name, "purpose":"","permission_mode":"full-access",
            "extra_args":[], "agent":{"id":"devin","label":"Devin","command":command}
        }),
    )
    .await
}

/// A hanging worker bot named `Dev` and a lead, on a team that runs workers.
async fn team_with_member(client: &mut Client, home: &Path) -> (Value, Value, Value) {
    team_with_member_case(client, home, "hang_prompt").await
}

async fn team_with_member_case(
    client: &mut Client,
    home: &Path,
    case: &str,
) -> (Value, Value, Value) {
    let lead = hanging_bot(client, home, "Lead", "team_chat").await;
    let dev = hanging_bot(client, home, "Dev", case).await;
    let snap = |bot: &Value| json!({"bot_id": bot["id"], "name": bot["name"], "guidance":""});
    let team = result(
        client,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "name":"Workers",
                "roles": {"pm": snap(&lead), "dev": {"bot_id":"","name":"","guidance":""},
                          "qa": {"bot_id":"","name":"","guidance":""}},
                "members": [snap(&lead), snap(&dev)],
                "lead_runs_workers": true,
            }
        }),
    )
    .await;
    (team, lead, dev)
}

async fn set_target(client: &mut Client, team_id: &str, thread_id: &str, project: &str) {
    let reply = client
        .request(json!({
            "type":"bot.team_thread.set_target", "team_id":team_id, "thread_id":thread_id,
            "project_id":project, "base_ref":"refs/heads/main",
            "checks":[{"program":"python3","args":["-c","print(1)"]}], "trust":true
        }))
        .await;
    assert!(reply.get("result").is_some(), "{reply}");
}

async fn worker_status(client: &mut Client, thread_id: &str, worker_id: &str) -> String {
    let detail = result(
        client,
        json!({"type":"bot.team_thread.open","id":900,"thread_id":thread_id}),
    )
    .await;
    detail["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["id"] == worker_id)
        .map(|worker| worker["status"].as_str().unwrap_or_default().to_owned())
        .unwrap_or_default()
}

async fn wait_for_worker(client: &mut Client, thread_id: &str, worker_id: &str, expected: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if worker_status(client, thread_id, worker_id).await == expected {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("worker never became {expected}"));
}

#[tokio::test]
async fn a_lead_token_reaches_its_own_thread_tasks_and_gates() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-lead");
    let mut owner = server.authenticated().await;
    let (team, lead) = team_with_lead(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &token).await;

    let task = result(
        &mut lead_client,
        json!({"type":"bot.team_task.create","id":2,"title":"Fix","spec":"Patch it","depends_on":[]}),
    )
    .await;
    let task_id = task["id"].as_str().unwrap().to_owned();
    let listed = result(
        &mut lead_client,
        json!({"type":"bot.team_task.list","id":3}),
    )
    .await;
    assert!(listed.to_string().contains(&task_id), "{listed}");
    let shown = result(
        &mut lead_client,
        json!({"type":"bot.team_task.show","id":4,"task_id":task_id}),
    )
    .await;
    assert_eq!(shown["title"], "Fix");
    let blocked = result(
        &mut lead_client,
        json!({"type":"bot.team_task.update","id":5,"task_id":task_id,"block_reason":"waiting"}),
    )
    .await;
    assert_eq!(blocked["block_reason"], "waiting");

    let gate = result(
        &mut lead_client,
        json!({"type":"bot.team_gate.create","id":6,"task_id":task_id,"question":"Ship?","options":["yes","no"]}),
    )
    .await;
    let gate_id = gate["id"].as_str().unwrap().to_owned();
    let resolved = lead_client
        .request(
            json!({"type":"bot.team_gate.resolve","id":7,"gate_id":gate_id,"resolution":"yes"}),
        )
        .await;
    assert!(resolved.get("result").is_some(), "{resolved}");

    let workers = result(
        &mut lead_client,
        json!({"type":"bot.team_worker.list","id":8}),
    )
    .await;
    assert!(workers.as_array().is_some_and(Vec::is_empty), "{workers}");
    for (id, kind) in [(9, "show"), (10, "read")] {
        let missing = lead_client
            .request(json!({
                "type":format!("bot.team_worker.{kind}"), "id":id, "worker_id":"W1"
            }))
            .await;
        assert_eq!(missing["error"]["code"], "not_found", "{missing}");
    }
    let send = lead_client
        .request(json!({
            "type":"bot.team_worker.send","id":11,"to":"@all",
            "message":"Status?","request_id":"send-1"
        }))
        .await;
    assert_eq!(send["error"]["code"], "invalid_argument", "{send}");
    assert!(!refused(&send), "{send}");
    let follow_up = lead_client
        .request(json!({
            "type":"bot.team_worker.follow_up","id":12,"worker_id":"W1",
            "message":"Continue","request_id":"follow-1"
        }))
        .await;
    assert_eq!(
        follow_up["error"]["code"], "invalid_argument",
        "{follow_up}"
    );
    assert!(!refused(&follow_up), "{follow_up}");

    bots.revoke_capability(&token);
}

#[tokio::test]
async fn a_lead_token_cannot_reach_another_threads_tasks() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-isolation");
    let mut owner = server.authenticated().await;
    let (team, lead) = team_with_lead(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let first = new_thread(&mut owner, team_id, 1).await;
    let second = new_thread(&mut owner, team_id, 2).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_id = lead["id"].as_str().unwrap();
    let chat_id = lead["chat_id"].as_str().unwrap();

    let first_token = bots.issue_scoped_capability(
        lead_id,
        chat_id,
        "turn-1",
        CallerScope::TeamLead { thread_id: first },
    );
    let mut first_client = capability_client(&server.paths.socket(), &first_token).await;
    let task = result(
        &mut first_client,
        json!({"type":"bot.team_task.create","id":2,"title":"Only first","spec":"x","depends_on":[]}),
    )
    .await;
    let task_id = task["id"].as_str().unwrap().to_owned();

    let second_token = bots.issue_scoped_capability(
        lead_id,
        chat_id,
        "turn-2",
        CallerScope::TeamLead { thread_id: second },
    );
    let mut second_client = capability_client(&server.paths.socket(), &second_token).await;
    let listed = result(
        &mut second_client,
        json!({"type":"bot.team_task.list","id":3}),
    )
    .await;
    assert!(!listed.to_string().contains(&task_id), "{listed}");
    let shown = second_client
        .request(json!({"type":"bot.team_task.show","id":4,"task_id":task_id}))
        .await;
    assert!(shown.get("error").is_some(), "{shown}");
}

#[tokio::test]
async fn a_worker_token_reaches_only_dispatch_requests() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-worker");
    let mut owner = server.authenticated().await;
    let (team, lead) = team_with_lead(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::Worker {
            thread_id,
            worker_id: "worker-missing".into(),
            dispatch_id: "dispatch-missing".into(),
        },
    );
    let mut worker = capability_client(&server.paths.socket(), &token).await;

    let task = worker
        .request(
            json!({"type":"bot.team_task.create","id":2,"title":"x","spec":"y","depends_on":[]}),
        )
        .await;
    assert!(refused(&task), "{task}");
    let list = worker
        .request(json!({"type":"bot.team_task.list","id":3}))
        .await;
    assert!(refused(&list), "{list}");
    let start = worker
        .request(json!({"type":"bot.team_worker.start","id":4,"request_id":"r1","member":"x","task":"t"}))
        .await;
    assert!(refused(&start), "{start}");
    let read = worker
        .request(json!({"type":"bot.team_worker.read","id":6,"worker_id":"W1"}))
        .await;
    assert!(refused(&read), "{read}");
    let send = worker
        .request(json!({"type":"bot.team_worker.send","id":7,"to":"@all","message":"hello","request_id":"s1"}))
        .await;
    assert!(refused(&send), "{send}");
    let follow_up = worker
        .request(json!({"type":"bot.team_worker.follow_up","id":8,"worker_id":"W1","message":"hello","request_id":"f1"}))
        .await;
    assert!(refused(&follow_up), "{follow_up}");

    // A dispatch request reaches the handler; the dispatch is unknown, so it fails there.
    let done = worker
        .request(
            json!({"type":"bot.team_dispatch.done","id":5,"outcome":"succeeded","summary":"ok"}),
        )
        .await;
    assert!(done.get("error").is_some(), "{done}");
    assert!(!refused(&done), "{done}");
    bots.revoke_capability(&token);
}

#[tokio::test]
async fn home_and_lead_tokens_are_refused_out_of_scope_requests() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-refusals");
    let mut owner = server.authenticated().await;
    let (team, lead) = team_with_lead(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_id = lead["id"].as_str().unwrap();
    let chat_id = lead["chat_id"].as_str().unwrap();

    let home_token = bots.issue_capability(lead_id, chat_id, "turn-1");
    let mut home_client = capability_client(&server.paths.socket(), &home_token).await;
    let tasks = home_client
        .request(json!({"type":"bot.team_task.list","id":2}))
        .await;
    assert!(refused(&tasks), "{tasks}");
    let workers = home_client
        .request(json!({"type":"bot.team_worker.list","id":7}))
        .await;
    assert!(refused(&workers), "{workers}");
    let send = home_client
        .request(json!({"type":"bot.team_worker.send","id":9,"to":"@all","message":"hi","request_id":"s1"}))
        .await;
    assert!(refused(&send), "{send}");
    let owner_read = owner
        .request(json!({"type":"bot.team_worker.read","id":8,"worker_id":"W1"}))
        .await;
    assert_eq!(
        owner_read["error"]["code"], "invalid_argument",
        "{owner_read}"
    );
    let dispatch = home_client
        .request(json!({"type":"bot.team_dispatch.ask","id":3,"question":"?","options":[]}))
        .await;
    assert!(refused(&dispatch), "{dispatch}");

    let lead_token = bots.issue_scoped_capability(
        lead_id,
        chat_id,
        "turn-2",
        CallerScope::TeamLead { thread_id },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;
    let status = lead_client.request(json!({"type":"bot.cli.status"})).await;
    assert!(refused(&status), "{status}");
    let done = lead_client
        .request(
            json!({"type":"bot.team_dispatch.done","id":4,"outcome":"succeeded","summary":"ok"}),
        )
        .await;
    assert!(refused(&done), "{done}");
    let admin = lead_client.request(json!({"type":"bot.list"})).await;
    assert_eq!(admin["error"]["code"], "invalid_argument", "{admin}");

    bots.revoke_capability(&home_token);
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn worker_start_validates_its_arguments_before_any_launch() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-validate");
    let mut owner = server.authenticated().await;
    let (team, lead) = team_with_lead(&mut owner, &home).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead { thread_id },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &token).await;

    let cases = [
        (
            json!({"type":"bot.team_worker.start","id":2,"request_id":" ","member":"a","task":"t"}),
            "request_id is required",
        ),
        (
            json!({"type":"bot.team_worker.start","id":3,"request_id":"r","task":"t"}),
            "give exactly one of member or agent",
        ),
        (
            json!({"type":"bot.team_worker.start","id":4,"request_id":"r","member":"a","agent":"b","task":"t"}),
            "give exactly one of member or agent",
        ),
        (
            json!({"type":"bot.team_worker.start","id":5,"request_id":"r","member":"a","model":"m","task":"t"}),
            "model and effort need agent",
        ),
        (
            json!({"type":"bot.team_worker.start","id":6,"request_id":"r","member":"a"}),
            "give exactly one of task or spec",
        ),
        (
            json!({"type":"bot.team_worker.start","id":7,"request_id":"r","member":"a","task":"t","spec":"s"}),
            "give exactly one of task or spec",
        ),
    ];
    for (request, message) in cases {
        let reply = lead_client.request(request.clone()).await;
        assert_eq!(
            reply["error"]["code"], "invalid_argument",
            "{request}: {reply}"
        );
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains(message),
            "{request}: {reply}"
        );
    }
    bots.revoke_capability(&token);
}

#[tokio::test]
async fn the_owner_stops_clears_and_opens_a_worker_while_the_lead_cannot() {
    let home = TempDir::new("workers-owner-stop");
    let (project, root) = repo(&home);
    let (other, _other_root) = repo_named(&home, "project-b");
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) = team_with_member(&mut owner, &home_path).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;

    let started = result(
        &mut lead_client,
        json!({"type":"bot.team_worker.start","id":2,"request_id":"r1",
               "member":"Dev","spec":"Wait forever"}),
    )
    .await;
    let worker_id = started["worker"]["id"].as_str().unwrap().to_owned();
    assert_eq!(started["worker"]["label"], "W1");
    assert_eq!(started["worker"]["status"], "running");
    assert_eq!(
        worker_status(&mut owner, &thread_id, &worker_id).await,
        "running"
    );

    // Once a worker ran, the thread stays in its project.
    let moved = owner
        .request(json!({
            "type":"bot.team_thread.set_target", "team_id":team_id, "thread_id":thread_id,
            "project_id":other, "base_ref":"refs/heads/main", "checks":[], "trust":false
        }))
        .await;
    assert_eq!(moved["error"]["code"], "invalid_argument", "{moved}");
    assert!(
        moved["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("already ran workers"),
        "{moved}"
    );

    // The owner opens the card: transcript and diff are available, and the base
    // checkout is untouched.
    let open = result(
        &mut owner,
        json!({"type":"bot.team_worker.open","id":3,"thread_id":thread_id,
               "worker_id":worker_id,"diff":true}),
    )
    .await;
    assert_eq!(open["worker"]["id"], worker_id);
    assert!(open["diff"].is_string(), "{open}");
    assert!(open["checks"].as_array().unwrap().is_empty(), "{open}");
    assert_eq!(git(&root, &["status", "--porcelain"]), "");

    // A lead capability cannot reach the owner-only card requests.
    let lead_open = lead_client
        .request(
            json!({"type":"bot.team_worker.open","id":4,"thread_id":thread_id,
                        "worker_id":worker_id,"diff":false}),
        )
        .await;
    assert!(refused(&lead_open), "{lead_open}");
    let lead_act = lead_client
        .request(
            json!({"type":"bot.team_worker.act","id":5,"thread_id":thread_id,
                        "worker_id":worker_id,"action":{"kind":"stop"}}),
        )
        .await;
    assert!(refused(&lead_act), "{lead_act}");

    // The lead stops the worker; the stop is observed and settles Stopped.
    let stopping = result(
        &mut lead_client,
        json!({"type":"bot.team_worker.stop","id":6,"worker_id":worker_id}),
    )
    .await;
    assert_eq!(stopping["status"], "stopping");
    wait_for_worker(&mut owner, &thread_id, &worker_id, "stopped").await;
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":7,"thread_id":thread_id}),
    )
    .await;
    let worker = detail["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["id"] == worker_id)
        .unwrap()
        .clone();
    assert_eq!(worker["status"], "stopped");
    let dispatch = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker_id"] == worker_id)
        .unwrap();
    assert_eq!(dispatch["status"], "ended");
    assert_eq!(dispatch["outcome"], "stopped");

    // Clear hides it from the tray; abandon needs an interrupted worker.
    let cleared = result(
        &mut owner,
        json!({"type":"bot.team_worker.act","id":8,"thread_id":thread_id,
               "worker_id":worker_id,"action":{"kind":"clear"}}),
    )
    .await;
    assert_eq!(cleared["cleared"], true);
    let abandon = owner
        .request(
            json!({"type":"bot.team_worker.act","id":9,"thread_id":thread_id,
                        "worker_id":worker_id,"action":{"kind":"abandon"}}),
        )
        .await;
    assert_eq!(abandon["error"]["code"], "invalid_argument", "{abandon}");

    // The owner resolves a gate from its card; the lead's own resolve stays.
    let task = result(
        &mut lead_client,
        json!({"type":"bot.team_task.create","id":10,"title":"Ship","spec":"x","depends_on":[]}),
    )
    .await;
    let gate = result(
        &mut lead_client,
        json!({"type":"bot.team_gate.create","id":11,"task_id":task["id"],
               "question":"Ship?","options":["yes","no"]}),
    )
    .await;
    let resolved = result(
        &mut owner,
        json!({"type":"bot.team_gate.resolve","id":12,"thread_id":thread_id,
               "gate_id":gate["id"],"resolution":"yes"}),
    )
    .await;
    assert_eq!(resolved["resolution"], "yes");
    let missing_thread = owner
        .request(json!({"type":"bot.team_gate.resolve","id":13,
                        "gate_id":gate["id"],"resolution":"no"}))
        .await;
    assert_eq!(
        missing_thread["error"]["code"], "invalid_argument",
        "{missing_thread}"
    );

    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn a_home_capability_and_the_owner_cannot_stop_a_worker() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-stop-scope");
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) = team_with_member(&mut owner, home.path()).await;
    let team_id = team["id"].as_str().unwrap();
    new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
    );
    let mut home_client = capability_client(&server.paths.socket(), &token).await;
    let reply = home_client
        .request(json!({"type":"bot.team_worker.stop","id":2,"worker_id":"W1"}))
        .await;
    assert!(refused(&reply), "{reply}");
    let owner_reply = owner
        .request(json!({"type":"bot.team_worker.stop","id":3,"worker_id":"W1"}))
        .await;
    assert_eq!(
        owner_reply["error"]["code"], "invalid_argument",
        "{owner_reply}"
    );
    bots.revoke_capability(&token);
}

async fn permission_bot(client: &mut Client, home: &Path, name: &str) -> Value {
    let command = format!(
        "FAKE_ACP_CASE=perm_repeat FAKE_ACP_LOG='{}' python3 '{}'",
        home.join(format!("{name}.log")).display(),
        fixture().display()
    );
    result(
        client,
        json!({
            "type":"bot.create", "name":name, "purpose":"","permission_mode":"accept-edits",
            "extra_args":[], "agent":{"id":"devin","label":"Devin","command":command}
        }),
    )
    .await
}

async fn team_with_permissions(
    client: &mut Client,
    home: &Path,
    answers: bool,
) -> (Value, Value, Value, Value) {
    let lead = hanging_bot(client, home, "Lead", "team_chat").await;
    let dev = permission_bot(client, home, "Dev").await;
    let dev2 = permission_bot(client, home, "Dev2").await;
    let snap = |bot: &Value| json!({"bot_id": bot["id"], "name": bot["name"], "guidance":""});
    let team = result(
        client,
        json!({
            "type": "bot.team_preset.act",
            "action": {
                "kind":"save", "name":"Workers",
                "roles": {"pm": snap(&lead), "dev": {"bot_id":"","name":"","guidance":""},
                          "qa": {"bot_id":"","name":"","guidance":""}},
                "members": [snap(&lead), snap(&dev), snap(&dev2)],
                "lead_runs_workers": true,
                "lead_answers_prompts": answers,
            }
        }),
    )
    .await;
    (team, lead, dev, dev2)
}

async fn worker_detail(client: &mut Client, thread_id: &str, worker_id: &str) -> Value {
    let detail = result(
        client,
        json!({"type":"bot.team_thread.open","id":950,"thread_id":thread_id}),
    )
    .await;
    detail["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["id"] == worker_id)
        .cloned()
        .unwrap_or(Value::Null)
}

async fn worker_messages(client: &mut Client, thread_id: &str, worker_id: &str) -> Vec<Value> {
    let open = result(
        client,
        json!({"type":"bot.team_worker.open","id":951,"thread_id":thread_id,
               "worker_id":worker_id,"diff":false}),
    )
    .await;
    open["history"]["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Waits for the worker's first pending permission card and returns its id and chat.
async fn wait_for_prompt(
    client: &mut Client,
    thread_id: &str,
    worker_id: &str,
) -> (String, String) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            for message in worker_messages(client, thread_id, worker_id).await {
                if message["kind"] == "permission" && message["body"]["state"] == "pending" {
                    let prompt = message["body"]["request_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let chat = worker_detail(client, thread_id, worker_id).await["chat_id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    return (prompt, chat);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the worker never asked for permission")
}

async fn wait_for_message_state(
    client: &mut Client,
    thread_id: &str,
    worker_id: &str,
    state: &str,
) -> bool {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let messages = worker_messages(client, thread_id, worker_id).await;
            if messages
                .iter()
                .any(|message| message["body"]["state"] == state)
            {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or(false)
}

async fn start_worker(lead: &mut Client, id: u64, request: &str, spec: &str) -> Value {
    result(
        lead,
        json!({"type":"bot.team_worker.start","id":id,"request_id":request,
               "member":"Dev","spec":spec}),
    )
    .await
}

#[tokio::test]
async fn lead_approve_and_deny_need_the_switch_and_the_first_answer_wins() {
    let home = TempDir::new("workers-permissions");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, _dev, _dev2) = team_with_permissions(&mut owner, &home_path, true).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;

    let first = start_worker(&mut lead_client, 2, "r1", "Edit the checkout").await;
    let worker = first["worker"]["id"].as_str().unwrap().to_owned();
    let (prompt, _chat) = wait_for_prompt(&mut owner, &thread_id, &worker).await;
    let approved = lead_client
        .request(
            json!({"type":"bot.team_worker.approve","id":3,"worker_id":worker,
                        "prompt_id":prompt}),
        )
        .await;
    assert!(approved.get("result").is_some(), "{approved}");
    let again = lead_client
        .request(
            json!({"type":"bot.team_worker.approve","id":4,"worker_id":worker,
                        "prompt_id":prompt}),
        )
        .await;
    assert!(again.get("error").is_some(), "{again}");
    // The approved turn ends without a report, so the worker gets one reminder
    // turn; this fixture asks for permission again there.
    let reminded = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let pending: Vec<String> = worker_messages(&mut owner, &thread_id, &worker)
                .await
                .into_iter()
                .filter(|message| {
                    message["kind"] == "permission" && message["body"]["state"] == "pending"
                })
                .map(|message| message["body"]["request_id"].as_str().unwrap().to_owned())
                .collect();
            if pending.len() == 2 {
                return pending[1].clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the reminder turn asked for permission");
    let approved = lead_client
        .request(
            json!({"type":"bot.team_worker.approve","id":40,"worker_id":worker,
                        "prompt_id":reminded}),
        )
        .await;
    assert!(approved.get("result").is_some(), "{approved}");
    wait_for_worker(&mut owner, &thread_id, &worker, "failed").await;

    let second = start_worker(&mut lead_client, 5, "r2", "Edit it again").await;
    let worker2 = second["worker"]["id"].as_str().unwrap().to_owned();
    let (prompt2, _chat) = wait_for_prompt(&mut owner, &thread_id, &worker2).await;
    let denied = lead_client
        .request(
            json!({"type":"bot.team_worker.deny","id":6,"worker_id":worker2,
                        "prompt_id":prompt2,"reason":"use the plan"}),
        )
        .await;
    assert!(denied.get("result").is_some(), "{denied}");
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":7,"thread_id":thread_id}),
    )
    .await;
    let posts = detail["posts"].as_array().unwrap();
    assert!(
        posts.iter().any(|post| post["text"]
            .as_str()
            .unwrap_or_default()
            .contains("The lead denied a permission request")),
        "{detail}"
    );
    assert!(
        posts.iter().any(|post| post["text"]
            .as_str()
            .unwrap_or_default()
            .contains("use the plan")),
        "{detail}"
    );
    // With the switch off the lead may not answer.
    let saved = result(
        &mut owner,
        json!({
            "type":"bot.team_preset.act",
            "action": {
                "kind":"save","preset_id":team_id,"revision":team["revision"],
                "name":team["name"],"roles":team["roles"],"members":team["members"],
                "lead_runs_workers":true,"lead_answers_prompts":false
            }
        }),
    )
    .await;
    assert!(saved.get("error").is_none(), "{saved}");
    let third = result(
        &mut lead_client,
        json!({"type":"bot.team_worker.start","id":8,"request_id":"r3",
               "member":"Dev2","spec":"Edit once more"}),
    )
    .await;
    let worker3 = third["worker"]["id"].as_str().unwrap().to_owned();
    let (prompt3, _chat) = wait_for_prompt(&mut owner, &thread_id, &worker3).await;
    let refused = lead_client
        .request(
            json!({"type":"bot.team_worker.approve","id":9,"worker_id":worker3,
                        "prompt_id":prompt3}),
        )
        .await;
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("does not answer"),
        "{refused}"
    );
    for worker in [&worker, &worker2, &worker3] {
        let _ = lead_client
            .request(json!({"type":"bot.team_worker.stop","id":10,"worker_id":worker}))
            .await;
    }
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn allow_for_this_worker_auto_allows_the_next_identical_request() {
    let home = TempDir::new("workers-allow-for");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, dev, _dev2) = team_with_permissions(&mut owner, &home_path, false).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;

    let started = start_worker(&mut lead_client, 2, "r1", "Edit the checkout").await;
    let worker = started["worker"]["id"].as_str().unwrap().to_owned();
    let (prompt, chat) = wait_for_prompt(&mut owner, &thread_id, &worker).await;
    let answered = owner
        .request(json!({"type":"bot.permission.answer","id":3,
                        "bot_id":dev["id"],"chat_id":chat,"request_id":prompt,
                        "option_id":"allow","for_worker":true}))
        .await;
    assert!(answered.get("result").is_some(), "{answered}");
    wait_for_worker(&mut owner, &thread_id, &worker, "failed").await;

    let follow = lead_client
        .request(
            json!({"type":"bot.team_worker.follow_up","id":4,"worker_id":worker,
                        "message":"Do it again","request_id":"f1"}),
        )
        .await;
    assert!(follow.get("result").is_some(), "{follow}");
    assert!(
        wait_for_message_state(&mut owner, &thread_id, &worker, "auto_allowed").await,
        "the identical request was not auto-allowed"
    );
    let mut states = std::collections::HashMap::new();
    for message in worker_messages(&mut owner, &thread_id, &worker).await {
        if message["kind"] == "permission" {
            if let Some(request) = message["body"]["request_id"].as_str() {
                states.insert(
                    request.to_owned(),
                    message["body"]["state"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                );
            }
        }
    }
    let pending = states.values().filter(|state| *state == "pending").count();
    assert_eq!(pending, 0, "an auto-allowed request must not show a card");
    let _ = lead_client
        .request(json!({"type":"bot.team_worker.stop","id":5,"worker_id":worker}))
        .await;
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn a_lead_start_and_a_worker_done_settle_over_the_wire() {
    let home = TempDir::new("workers-done");
    let (project, root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, dev) = team_with_member_case(
        &mut owner,
        &home_path,
        "team_worker_done FAKE_ACP_USED=5000",
    )
    .await;
    // Dev's Home chat rules, as its Home chat writes them.
    let dev_home = dev["home_path"].as_str().unwrap().to_owned();
    std::fs::write(Path::new(&dev_home).join("CLAUDE.md"), "Home chat rules").unwrap();
    std::fs::write(Path::new(&dev_home).join("AGENTS.md"), "Home chat rules").unwrap();
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;

    let started = start_worker(&mut lead_client, 2, "r1", "Commit a file").await;
    let worker_id = started["worker"]["id"].as_str().unwrap().to_owned();
    assert_eq!(started["worker"]["status"], "running");
    assert_eq!(started["dispatch"]["status"], "running");
    wait_for_worker(&mut owner, &thread_id, &worker_id, "done").await;

    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":3,"thread_id":thread_id}),
    )
    .await;
    let worker = detail["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|worker| worker["id"] == worker_id)
        .unwrap();
    assert_eq!(worker["status"], "done");
    // The card shows how full the worker's context got.
    assert_eq!(worker["context"], json!({"used": 5000, "size": 200000}));
    let dispatch = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker_id"] == worker_id)
        .unwrap();
    assert_eq!(dispatch["status"], "succeeded");
    assert_eq!(dispatch["outcome"], "succeeded");
    let facts: serde_json::Value =
        serde_json::from_str(dispatch["facts"].as_str().unwrap()).unwrap();
    let head = facts["head"].as_str().unwrap();
    assert_eq!(head.len(), 40);
    assert_eq!(facts["clean"], true);
    assert_eq!(detail["tasks"][0]["status"], "completed");
    assert!(
        detail["posts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|post| post["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Worker succeeded")),
        "{detail}"
    );
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    let log = std::fs::read_to_string(home_path.join("Dev.log")).unwrap();
    assert!(log.contains("\"code\": 0"), "{log}");
    // The worker runs in its worktree and loads none of Dev's Home chat rules.
    let session = log
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|entry| entry["event"] == "session_new")
        .expect("the worker opened a session");
    assert_eq!(session["cwd"], worker["path"], "{session}");
    assert!(
        session["instruction_files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .all(|path| !path.starts_with(&dev_home)),
        "{session}"
    );
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn a_worker_asks_and_a_reply_is_delivered_over_the_wire() {
    let home = TempDir::new("workers-ask");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) =
        team_with_member_case(&mut owner, &home_path, "team_worker_ask_once").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;

    let started = start_worker(&mut lead_client, 2, "r1", "Ask first").await;
    let worker_id = started["worker"]["id"].as_str().unwrap().to_owned();
    wait_for_worker(&mut owner, &thread_id, &worker_id, "waiting_for_lead").await;
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":3,"thread_id":thread_id}),
    )
    .await;
    let question_id = detail["posts"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|post| {
            let text = post["text"].as_str().unwrap_or_default();
            let start = text.find("Worker asks [")? + "Worker asks [".len();
            let end = text[start..].find(']')? + start;
            Some(text[start..end].to_owned())
        })
        .expect("the question id is posted");
    let dispatch = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker_id"] == worker_id)
        .unwrap();
    assert_eq!(dispatch["status"], "waiting_for_lead");

    let replied = lead_client
        .request(json!({"type":"bot.team_worker.reply","id":4,
                        "question_id":question_id,"body":"main"}))
        .await;
    assert!(replied.get("result").is_some(), "{replied}");
    wait_for_worker(&mut owner, &thread_id, &worker_id, "done").await;
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":5,"thread_id":thread_id}),
    )
    .await;
    let dispatch = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker_id"] == worker_id)
        .unwrap();
    assert_eq!(dispatch["status"], "succeeded");
    assert_eq!(dispatch["summary"], "Answered");
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn a_worker_that_ends_without_reporting_fails_its_dispatch() {
    let home = TempDir::new("workers-silent");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) =
        team_with_member_case(&mut owner, &home_path, "team_worker_silent").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;
    let started = start_worker(&mut lead_client, 2, "r1", "Do not report").await;
    let worker_id = started["worker"]["id"].as_str().unwrap().to_owned();
    wait_for_worker(&mut owner, &thread_id, &worker_id, "failed").await;
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":3,"thread_id":thread_id}),
    )
    .await;
    let dispatch = detail["dispatches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|dispatch| dispatch["worker_id"] == worker_id)
        .unwrap();
    assert_eq!(dispatch["status"], "ended");
    assert_eq!(dispatch["outcome"], "ended without reporting");
    assert_eq!(detail["tasks"][0]["status"], "ready");
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn lead_runs_workers_off_refuses_and_creates_nothing() {
    let home = TempDir::new("workers-off");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) =
        team_with_member_case(&mut owner, &home_path, "team_worker_silent").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let off = result(
        &mut owner,
        json!({
            "type":"bot.team_preset.act",
            "action": {
                "kind":"save","preset_id":team_id,"revision":team["revision"],
                "name":team["name"],"roles":team["roles"],"members":team["members"],
                "lead_runs_workers":false
            }
        }),
    )
    .await;
    assert_eq!(off["lead_runs_workers"], false, "{off}");
    let bots = server.bots.as_ref().expect("the bot service is open");
    let lead_token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::TeamLead {
            thread_id: thread_id.clone(),
        },
    );
    let mut lead_client = capability_client(&server.paths.socket(), &lead_token).await;
    let refused = lead_client
        .request(
            json!({"type":"bot.team_worker.start","id":2,"request_id":"r1",
                        "member":"Dev","spec":"Nope"}),
        )
        .await;
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("does not run workers"),
        "{refused}"
    );
    let detail = result(
        &mut owner,
        json!({"type":"bot.team_thread.open","id":3,"thread_id":thread_id}),
    )
    .await;
    assert!(detail["workers"].as_array().unwrap().is_empty(), "{detail}");
    assert!(!home_path.join("bot-team-worktrees").exists());
    bots.revoke_capability(&lead_token);
}

#[tokio::test]
async fn a_rearmed_worker_token_keeps_its_scope() {
    let server = TestServer::start_with_bots();
    let home = TempDir::new("workers-rearm");
    let mut owner = server.authenticated().await;
    let (team, lead, _dev) = team_with_member(&mut owner, home.path()).await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    let bots = server.bots.as_ref().expect("the bot service is open");
    let token = bots.issue_scoped_capability(
        lead["id"].as_str().unwrap(),
        lead["chat_id"].as_str().unwrap(),
        "turn-1",
        CallerScope::Worker {
            thread_id,
            worker_id: "worker-missing".into(),
            dispatch_id: "dispatch-missing".into(),
        },
    );
    bots.expire_capability_after(&token, std::time::Duration::from_millis(20));
    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    assert!(
        bots.authenticate(&token).is_none(),
        "the token must be expired"
    );
    assert!(bots.rearm_capability(&token, "turn-2"));
    let mut worker = capability_client(&server.paths.socket(), &token).await;
    let done = worker
        .request(
            json!({"type":"bot.team_dispatch.done","id":2,"outcome":"succeeded","summary":"ok"}),
        )
        .await;
    assert!(
        !refused(&done),
        "a re-armed worker token lost its scope: {done}"
    );
    let task = worker
        .request(json!({"type":"bot.team_task.list","id":3}))
        .await;
    assert!(refused(&task), "the worker scope must stay narrow: {task}");
    bots.revoke_capability(&token);
}

#[tokio::test]
async fn a_non_lead_member_turn_gets_no_capability() {
    let home = TempDir::new("workers-member");
    let (project, _root) = repo(&home);
    let home_path = home.path().to_path_buf();
    let server = TestServer::start_with_bots_in(home);
    let mut owner = server.authenticated().await;
    let (team, _lead, _dev) = team_with_member_case(&mut owner, &home_path, "team_chat").await;
    let team_id = team["id"].as_str().unwrap();
    let thread_id = new_thread(&mut owner, team_id, 1).await;
    set_target(&mut owner, team_id, &thread_id, &project).await;
    let reply = owner
        .request(json!({
            "type":"bot.team_thread.post","id":2,"team_id":team_id,
            "thread_id":thread_id,
            "message_id":"00000000-0000-4000-8000-000000000002",
            "text":"@Dev check it"
        }))
        .await;
    assert!(reply.get("result").is_some(), "{reply}");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let log = std::fs::read_to_string(home_path.join("Dev.log")).unwrap_or_default();
            if log.contains("\"event\": \"env\"") {
                assert!(
                    !log.contains("\"GOKO_BOT_CAPABILITY\": \""),
                    "a non-lead member got a capability: {log}"
                );
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the member never ran");
}
